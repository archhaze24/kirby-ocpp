# Emulator (`kirby-ocpp`)

`kirby-ocpp` is a terminal charge point (station) for testing a central system (CSMS): drive it by hand in the terminal UI, run it headless in scripts, or let [scenarios](scenarios.md) drive it in CI. It speaks OCPP 1.6J with the Security Whitepaper messages by default, and OCPP 2.0.1 or 2.1 with `--protocol`. This page describes the 1.6 station unless it says otherwise; see [OCPP 2.0.1](#ocpp-201) and [OCPP 2.1](#ocpp-21) for the 2.x station.

Contents:

- Tasks: [Quick start](#quick-start) · [Modes](#modes) · [Connection check](#connection-check) · [Connection errors](#connection-errors) · [Headless mode](#headless-mode-and-exit-codes) · [Run a scenario](#run-a-scenario) · [Suite mode](#suite-mode) · [Fleet mode](#fleet-mode) · [Recording and replay](#recording-and-replay) · [Response rules](#response-rules) · [EV battery model](#ev-battery-model)
- Terminal UI: [First steps](#first-steps) · [Layout and keys](#layout-and-keys) · [Actions by tab](#actions-by-tab) · [OCPP 2.x actions](#terminal-ui-on-ocpp-2x) · [Data browser](#data-browser) · [Log view](#log-view) · [Scenarios tab](#scenarios-tab)
- Reference: [OCPP 2.0.1](#ocpp-201) · [OCPP 2.1](#ocpp-21) · [State persistence](#state-persistence) · [Output levels and color](#output-levels-and-color) · [Configuration file](#configuration-file) · [TLS](#tls) · [Version, completions and validation](#version-completions-and-validation) · [Related pages](#related-pages)

## Quick start

```bash
kirby-ocpp --url ws://localhost:9000/ocpp --id CP-001           # terminal UI (stdout is a terminal)
kirby-ocpp --url ws://localhost:9000/ocpp --no-tui --json       # headless, JSON lines
kirby-ocpp --url ws://localhost:9000/ocpp run --scenario charge-session
```

- `--url` (or `OCPP_URL`) is the only required option. Without it the error shows this example and suggests `kirby-csms --listen 127.0.0.1:9000` as a local peer.
- The station id defaults to `CP-001`; the protocol to `ocpp1.6`.
- `--print-config` prints the effective configuration as JSON and exits (URL credentials are redacted); `--print-config=toml` prints it as a [configuration file](#configuration-file).
- Precedence is flag, then environment variable, then configuration file, then default; boolean values and the full flag table: [configuration.md](configuration.md#precedence-and-booleans). `kirby-ocpp --help` always matches the binary.

The station connects at startup in every mode; `--print-config`, `version`, `completions` and `scenarios` exit before connecting. If the first connect fails, the error is printed and the reconnect loop keeps trying, with a backoff from `--reconnect-initial-ms` to `--reconnect-max-ms`. In headless mode, `run` and `suite`, the process exits 1 once the loop ends for good: with `--no-reconnect`, or when `--reconnect-max-attempts` is used up. See [Connection errors](#connection-errors).

## Modes

| Invocation | Result |
| --- | --- |
| no subcommand, stdout is a terminal, no `--json` or `--no-tui` | [Terminal UI](#first-steps) |
| no subcommand, `--no-tui`, `--json`, or stdout is not a terminal | [Headless](#headless-mode-and-exit-codes): connect, print events until SIGINT/SIGTERM |
| `run --scenario NAME_OR_FILE` | Connect, [run one scenario](#run-a-scenario), print the report, exit with its verdict. Ephemeral: no state file unless `--persist` |
| `suite SOURCE...` | Run several scenarios, each on a fresh station, see [Suite mode](#suite-mode) |
| `replay FILE` | Send the CALLs of a recorded session again, see [Recording and replay](#recording-and-replay) |
| `--record FILE` | Write the session to a recording, with the UI, headless, `run` or `replay` |
| `check` | Test the way to the CSMS step by step, see [Connection check](#connection-check) |
| `state path\|show\|reset` | Locate, show or delete the saved state of a station, see [State persistence](#state-persistence) |
| `scenarios list` / `show NAME` / `validate FILE\|DIR\|NAME...` / `from-recording FILE` | Built-in scenarios, scenario checks and the conversion of a recording into a scenario, no network |
| `version`, `completions SHELL` | Build details and shell completion scripts, no network |
| `--count N` (above 1) | [Fleet](#fleet-mode) of N stations, with any of the above |
| `--api-listen ADDR` | A local HTTP API beside the UI, headless or fleet run: station state, any scenario step, events, see [Emulator HTTP API](emulator-api.md) |
| `--web` | The same API with a [web UI](emulator-api.md#web-ui) on it (`http://127.0.0.1:9200/` unless `--api-listen` says otherwise): connector cards with quick actions, a step runner, the live log and the state |
| `ctl COMMAND` | A client of that API in a running emulator: stations, steps, the log and events from the shell ([command-line client](emulator-api.md#command-line-client)), and `ctl mcp`, a Model Context Protocol server for LLM clients ([MCP server](emulator-api.md#mcp-server)). Must be the first argument; station flags do not apply |

- `--json` is for machines: it never opens the UI.
- If the terminal cannot be set up (no usable TTY), the emulator prints `note: ...; running headless` and continues headless.
- `--log-file PATH` appends every event to a file, also under the UI, where stdout stays free for the screen.

## Connection check

`kirby-ocpp check --url URL` answers "why does my station not connect" without starting a station. It walks the way to the CSMS one step at a time (`url`, `dns`, `tcp`, `tls`, `websocket`, `boot`, `close`), prints a line per step and exits 1 when a step fails. It takes the connection flags of the station; the step list, the judgments and the `--json` shape are in the [configuration reference](configuration.md#kirby-ocpp-subcommands).

```console
$ kirby-ocpp check --url ws://127.0.0.1:9311/ocpp --id CP-001
PASS  url       ws://127.0.0.1:9311/ocpp/CP-001 (scheme ws, port 9311)
PASS  dns       127.0.0.1 is an IP address, no lookup needed
PASS  tcp       connected to 127.0.0.1:9311 in 0 ms
SKIP  tls       not applicable: the URL scheme is ws
PASS  websocket 101 Switching Protocols, subprotocol `ocpp1.6`
PASS  boot      Accepted, heartbeat interval 300 s, server time +0 s from this machine
PASS  close     closed by the station (code 1000)
PASSED  6 passed, 1 skipped
```

A failed step skips the steps that depend on it and adds a hint:

```console
$ kirby-ocpp check --url wss://localhost:9312/ocpp --id CP-001
PASS  url       wss://localhost:9312/ocpp/CP-001 (scheme wss, port 9312)
PASS  dns       localhost -> 127.0.0.1
PASS  tcp       connected to 127.0.0.1:9312 in 0 ms
FAIL  tls       TLS handshake failed: invalid peer certificate: UnknownIssuer; the server presents subject CN=localhost, issuer CN=Test CA, valid until 2026-12-07 (29 days left)
      hint: the certificate is not signed by a trusted CA: pass the CA with --tls-ca <FILE>, or use --tls-skip-verify for local testing
SKIP  websocket skipped: the `tls` step failed
SKIP  boot      skipped: the `tls` step failed
SKIP  close     skipped: the `tls` step failed
FAILED  3 passed, 1 failed, 3 skipped
```

- The check sends one BootNotification, so a CSMS that registers or counts boots sees one.
- A server that drops the socket without answering the close frame, or does not answer it before the overall `--timeout` runs out, gets a `WARN` on the `close` step; the check still passes.
- It neither reads nor writes the station state, and prints the password of a `user:password@` URL as `***`.
- It uses the TLS flags only: the installed CSMS root certificates and the station certificate kept in the state of a real station are not used.

Recipe: [Debug a connection](cookbook.md#debug-a-connection).

## Connection errors

A failed connection prints the error plus one line of advice for its class:

| Error | Hint |
| --- | --- |
| connection refused | check the host and port and that the CSMS is running |
| TLS handshake EOF or garbage against a `wss://` URL | the server may speak plain ws:// |
| unknown certificate authority | use `--tls-ca` or `--tls-skip-verify` |
| HTTP 401 or 403 on the upgrade | check the credentials (`AuthorizationKey`, URL `user:password`) and the security profile |
| HTTP 400 or 404 on the upgrade, or no subprotocol agreed | the status and the offered subprotocol (from `--ws-subprotocol`) are repeated with: check the URL path and `--ws-subprotocol` |
| TLS alert `CertificateRequired` or `BadCertificate` | the server wants a client certificate: check `--tls-cert` and `--tls-key` |
| certificate `NotValidForName` | the certificate does not match the host name: use `--tls-server-name` |

The text reads `error. Hint: ...` on one line, in the stderr message, the `suite` row and the timeout message of `run`. The log events keep the plain error text.

## Headless mode and exit codes

Without a TTY, or with `--no-tui` or `--json`, the emulator connects and prints events until SIGINT or SIGTERM (SIGHUP and a closed console window on Windows count as SIGTERM), then closes the WebSocket cleanly and exits 0.

- **Human lines:** `12:00:01.234 -> [2,"...","Heartbeat",{}]` (`->` sent, `<-` received) and `12:00:01.300 [Info] text`.
- **`--json`:** one JSON object per line with a `type` of `frame`, `log` or `state_changed`. A `frame` carries a `payload` field next to the raw `frame`: the payload of a CALL, CALLRESULT or OCPP 2.1 SEND, `null` for an error. `state_changed` carries `ts`, the time the change reached the output; lines are printed in `ts` order. If the stdout reader is too slow, events are dropped and a `note` line says how many.
- **Sanitizing:** text that comes from the CSMS has its control characters replaced or escaped before it is printed.
- **Reconnect given up** (`--no-reconnect`, or `--reconnect-max-attempts` used up): the process closes cleanly, prints `error: reconnect stopped (REASON); last error: ...` to stderr and exits 1. The give-up is read from the station snapshot field `reconnect_stopped` (the reason text, `null` otherwise; cleared by the next connect), so a lost event stream cannot hide it. A fleet exits 1 when every station has given up. The terminal UI keeps running instead and shows the state itself.

**Exit codes:** 0 success (scenario passed, normal shutdown); 1 a failed or timed-out scenario, a runtime error, a connection lost for good, or a report file that could not be written; 2 a usage or configuration error (including a bad scenario file, an unknown scenario name, `--persist` with `--no-persist`); 130 `run` or `suite` interrupted by SIGINT (SIGTERM ends them with 1). Per command: [configuration.md](configuration.md#exit-codes).

## Run a scenario

`kirby-ocpp run --scenario NAME_OR_FILE` connects, waits for an accepted BootNotification, runs the scenario and prints a PASS/FAIL/SKIP report (a JSON object with `"type": "report"` under `--json`).

- Frame and log lines are printed only with `-v` (see [Output levels and color](#output-levels-and-color)).
- On a 2.x station the run waits after the last step until the queued `TransactionEvent` messages are delivered, within `--timeout`. Events still queued then are named in a `warning:` line and do not change the result.
- A `run` neither reads nor writes a state file, so it is repeatable; `--persist` keeps state like a plain station.
- A connection that cannot be established (or is lost for good) ends the run at once with exit 1 and the same message as in headless mode. With reconnect enabled the run waits until `--timeout`, and the timeout message names the last connection error.

The run options (`--report`, `--junit`, `--timeout`, `--id-tag`), the report shapes and CI use: [scenarios.md](scenarios.md#running-scenarios).

## Suite mode

`kirby-ocpp suite [SOURCE...]` runs several scenarios one after another against the same CSMS, for conformance-style runs and CI. A SOURCE is a scenario file, a directory (every `*.toml` directly inside, sorted by name, not recursive) or a built-in name. `--all-builtins` adds every built-in except `finish-session`, which needs a transaction left by an earlier run that a fresh station never has; name it explicitly to run it anyway.

```bash
kirby-ocpp --url ws://localhost:9000/ocpp suite scenarios/ charge-session --junit junit.xml --report suite.json
```

Human output is one line per scenario, then a summary:

```text
PASS charge-session (1.2 s)
FAIL blocked-tag: step 2 authorize: expected status Blocked, got Accepted
SKIP last-one
suite: 1/3 scenarios passed, FAILED: blocked-tag, SKIPPED: last-one
```

- Every scenario runs on its own new station (same URL, id and station options as `run`), never in parallel unless `--jobs` says so.
- A scenario whose station cannot connect (or gives up reconnecting) fails at once with the connection error.
- Persistence is off (`--state-dir` and `--no-persist` are ignored): no state carries over from one scenario to the next, and nothing is written to disk.
- The suite runs the scenarios of the station's OCPP version (`--protocol`): `--all-builtins` adds the built-ins of that version, and a file written for the other version is a usage error that names the file (exit 2). Reports and JUnit files carry the station's version.
- `--fail-fast` skips the rest after the first failure. `--count` above 1 is a usage error (exit 2).
- On SIGINT (exit 130) and SIGTERM (exit 1) the suite still writes `--report` and `--junit` for the finished scenarios; the interrupted one is an `error` row, the rest are `skipped`.

Options, JSON and JUnit shapes: [scenarios.md](scenarios.md#suite-runs). Exit codes: [configuration.md](configuration.md#kirby-ocpp-suite). CI workflows: [ci.md](ci.md).

## Fleet mode

`--count N` (1 to 1000) runs N independent stations in one process against the same CSMS, for load and multi-station tests. The UI shows them on a TTY; otherwise they run headless. OCPP 2.0.1 and 2.1 fleets use the same layout and keys, with the 2.x station view for the selected station.

```bash
kirby-ocpp --url ws://localhost:9000/ocpp --id 'CP-{n:03}' --count 50 --stagger-ms 100 --no-tui
kirby-ocpp --url ws://localhost:9000/ocpp --id 'CP-{n}' --count 20 run --scenario charge-session
```

- **Ids** come from `--id-template`, or from `--id` when no template is given: `{n}` is the station index, `{n:03}` the index padded to 3 digits, counting from `--first-index` (default 1). With `--count` above 1 the template needs a placeholder (otherwise exit 2). All rules: [Id templates](configuration.md#id-templates).
- **Stations.** Every station is a normal station with its own connection, transactions and state file, named after its id, so state files never collide. `--stagger-ms` waits that long between starting two stations.
- **Output.** Every human line is tagged `[CP-001] ...` and every JSON line has a `"station"` field, on stdout and in `--log-file`. With `--count 1` nothing is tagged.
- **`run --scenario`** runs the scenario on every station at the same time and prints one tagged report per station, then one aggregate line. `--timeout` covers the whole fleet, stagger included. Report files: [scenarios.md](scenarios.md#fleet-runs).
- **`--print-config`** with `--count` above 1 prints `{"fleet": {...}, "config": {...}}`, where `config` is the first station.
- **Exit codes** are those of a single station: [configuration.md](configuration.md#exit-codes).

In the terminal UI:

- A selector row on top shows each station as its id and a connection marker: `●` connected, `◐` connecting or retrying, `○` offline, `*` a transaction is running (`CP-001 ● CP-002 ○ ...`). A legend of the markers in use (`● connected  ○ offline`) follows and drops out when the strip needs the room. `‹` and `›` at the ends mean more stations are out of view.
- The footer hints `< > station` (in a narrow terminal the connector or EVSE hint `[ ]` makes room for it), and the help lists the selector keys.
- Everything else (status, log, actions, browsers, forms, scenarios) works on the selected station only. Each station keeps its own log, dialogs and scenario progress, and events of the other stations are still recorded. The log keeps 500 rows per station for up to 40 stations, then fewer (minimum 50).
- Quit stops the whole fleet. With `--count 1` there is no selector and no extra keys.

| Fleet key | Action |
| --- | --- |
| `<` `>` | Previous / next station (digits stay with the tab numbers) |
| `Alt-1` .. `Alt-9` | Jump to station 1..9 |
| `Alt-c` / `Alt-d` | Connect / disconnect all stations |
| `Alt-l` | Fleet load statistics, see below and [Load statistics](scenarios.md#load-statistics) |

`Alt-l` (or the palette entry `Fleet load statistics`) opens the popup ` Fleet load `, refreshed on every tick while it is open: the totals line and the error counters, then a table with one row per station (the selected station reversed) and one with one row per action. `↑` `↓` `PgUp` `PgDn` `Home` `End` scroll; `Esc`, `q` or `Alt-l` close it. Narrow terminals drop the `Reconn`, `Disc`, `T/O`, `Err` and `p95 ms` columns in that order.

Selector keys work in normal mode only; inside a dialog they are plain input. `Alt` combinations need "Option as Meta" in macOS Terminal.

## Recording and replay

`--record FILE` writes the session to a JSON-lines recording, whichever way the station is driven: the terminal UI, headless mode, `run` or `replay`. A recording can become a scenario or be sent to a CSMS again:

```bash
kirby-ocpp --url ws://localhost:9000/ocpp --id CP-001 --record session.jsonl      # drive the station, quit
kirby-ocpp scenarios from-recording session.jsonl -o session.toml                  # the session as a scenario
kirby-ocpp --url ws://staging:9000/ocpp run --scenario session.toml                # run it elsewhere
kirby-ocpp --url ws://staging:9000/ocpp replay session.jsonl --no-delay           # or send the same CALLs again
```

- It records one station, so `suite`, `check` and a fleet refuse it (exit 2).
- The file is created `0600` on unix. An existing file is never replaced unless `--record-overwrite` is given, and a symlink is never followed or replaced (exit 2).
- With `--record-overwrite` the new recording is written beside the old file and replaces it only when the run ends with something recorded, so a run that fails to start or records nothing keeps the old file.
- Secrets never reach the file: `AuthorizationKey` values and URL passwords are replaced by `***`, with `--show-secrets` too.
- The flags are listed in [configuration.md](configuration.md#output); they are not configuration file keys.

### The recording file

One JSON object per line, each with a `type`:

| `type` | Keys | Meaning |
| --- | --- | --- |
| `header` | `schema` (1), `ocpp_version`, `tool_version`, `role` (`emulator`; the CSMS writes `csms`), `station`, `started_at` | First line |
| `frame` | `seq`, `elapsed_ms`, `session`, `direction`, `msg_id`, `action`, `frame`, optional `station`, optional `protocol` | A frame on the wire, see below |
| `command` | `seq`, `elapsed_ms`, `session`, `command` | A command given to the station by a key press, a scenario step or `replay`: the station's own command object (`{"command": "plug_in", "connector": 1}`). Emulator recordings only |
| `end` | `frames`, `commands`, `elapsed_ms`, `incomplete` | Last line of a finished file; `incomplete` (text) is present only when the recorder lost data. A file without an `end` line was cut off |

`frame` lines:

- `frame` is the OCPP-J array; `direction` is relative to the producer.
- Emulator replies carry the action of the CALL they answer when known.
- CSMS frames include `station` (the CSMS header has an empty station) and `protocol`, the WebSocket subprotocol the session negotiated (`ocpp1.6`). The key is absent when the session negotiated none and in emulator recordings; a file without it is read as OCPP 1.6.
- An emulator frame above 64 KiB has `"frame": null` and `truncated_bytes`; a CSMS recording stops incomplete instead. Invalid text has `"frame": null` and `invalid_bytes`.

Common rules:

- `seq` numbers frames and commands in one sequence, `elapsed_ms` is monotonic time since the recording started, and `session` counts the connections of the run (0 before the first one).
- Readers ignore unknown keys and unknown line types; new keys are only ever added, and a `schema` above 1 is refused.
- A last line that was cut off is ignored and reported; a bad line anywhere else is an error that names its line number.
- The recorder is not the lossy event log: frames go through their own bounded queue to a writer thread. When the queue is full, a write fails or the file reaches 64 MiB, the recording stops there, says why in its `end` line and on stderr, and the command exits 1. Lines already queued when the queue fills are still written, so the file ends with an unbroken prefix of the session.
- A reader refuses lines above 256 KiB and files above what a recorder writes.

### Converting a recording into a scenario

`kirby-ocpp scenarios from-recording FILE [-o PATH]` turns the commands of the session into [scenario](scenarios.md) steps. The frames are used only to see how the CSMS answered an Authorize or a StartTransaction, so a rejection becomes `expect = { status = "..." }`.

| Command in the recording | Step |
| --- | --- |
| `connect` (not the first one, which the run does itself), `reconnect` | `connect`/`reconnect` followed by `wait_for` registration `Accepted` |
| `disconnect` | `disconnect` followed by `wait_for` `disconnected` |
| `boot`, `heartbeat`, `request_certificate` | the same name |
| `plug_in`, `unplug`, `clear_fault` | `plug`, `unplug`, `clear_fault` |
| `set_connector_status`, `fault` | `status`, `fault` |
| `authorize` | `authorize` |
| `start_transaction`, `stop_transaction` | `start_session`, `stop_session` (aliases of `start_tx` and `stop_tx`) |
| `meter_values` | `meter` |
| `data_transfer`, `send_security_event`, `send_raw` | `data_transfer`, `security_event`, `send_raw` |
| `set_response_rule`, `clear_response_rules` | `set_rule`, `clear_rules` |

Recordings of OCPP 2.0.1 and 2.1 stations convert into a scenario with the recording's `ocpp_version` and the 2.x steps (see [OCPP 2.0.1 scenarios](scenarios.md#ocpp-201-scenarios)). `scenarios from-recording` needs no `--protocol`: the recording says which version it is.

| Command in a 2.x recording | Step |
| --- | --- |
| `connect`, `reconnect`, `disconnect`, `boot`, `heartbeat` | as for 1.6 |
| `plug_in`, `unplug` | `plug`, `unplug` with `evse` |
| `plug_loose`, `unplug_station` | Same name, with `evse`. Requires `--detachable-cable`. |
| `set_ev_ready` | `ev_ready` with `evse` and `ready` |
| `park`, `unpark` | `park`, `unpark` with `evse` |
| `present_token` | `present_token` (no expected outcome) |
| `present_master_pass`, `select_master_pass` | Same names. The selection keeps the EVSE number, `0` for all or no EVSE to cancel. |
| `power_off`, `power_on`, `set_transaction_limit` (2.1) | Same names. The limit fields move from `limit` to the step. |
| `authorize` | `authorize`; a rejected token becomes `expect = { status = "..." }` |
| `stop_transaction` | `stop_session` with `evse` and `reason` |
| `advance_meter`, `set_charging_state` | `meter`, `charging_state` |
| `sample_meter` | none when it follows an `advance_meter` of the same EVSE (the `meter` step takes that sample itself), otherwise `meter` with `wh_delta = 0` |
| `fault`, `clear_fault`, `status_notification` | the same name |
| `send_security_event`, `data_transfer`, `send_raw` | `security_event`, `data_transfer`, `send_raw` |
| `set_variable` | `set_variable`; skipped when the value was redacted or the component names a connector |
| `der_alarm`, `open_event_stream`, `close_event_stream` (2.1 recordings) | the same name |

Limits, all reported as warnings and as comments in the file, never guessed:

- Scenario assertions (`expect_call`, `wait_for` and the like) are not commands and do not come back, so converting the recording of a `run` gives its actions without its checks.
- Other commands have no step and are skipped: on 1.6 local list and charging profile edits, status cycling, outcomes of simulated uploads, scripted replies, ...; on 2.x external and transaction limits, priority charging, cancelled CALLs and scripted replies.
- The vendor error code of a fault and the measurands of a meter reading are dropped.
- The CSMS commands of the session (RemoteStartTransaction, Reset, ...) cannot be made to happen by a scenario and are only listed.
- Pauses between steps are not kept, and a recording with no command (frames only) converts to nothing.
- A `${` in recorded text is written escaped, so it stays literal.
- Only emulator recordings convert.

### Replaying a recording

`kirby-ocpp replay FILE` sends the CALLs the emulator originated in the recording to the CSMS again and reports like `run` does, with exit code 1 when a CALL fails. It connects with the configured station (`--id` and the other station flags, not the recorded identity) and waits for the BootNotification before the first CALL, so the recorded BootNotification is not sent again.

- **Order and timing.** The CALLs go out in recorded order with new message ids, with the recorded pauses between them (`--speed FACTOR` scales them, `--no-delay` removes them).
- **Steps.** Each CALL is a `send_raw` step without schema validation, named `<Action> <recorded message id>`. The 10000-step limit of scenario files does not apply (a CALL and its pause are two steps); the recorder's own limits bound a replay.
- **Answers.** A CALL the CSMS answered with a CALLERROR in the recording must get a CALLERROR again; any other CALL needs a CALLRESULT (the status inside is not compared). A StartTransaction the CSMS answered with an error is replayed with the error expected and captures no transaction id.
- **Transaction ids (1.6).** The id the CSMS gave a StartTransaction in the recording is replaced, in the later StopTransaction and MeterValues, by the id of the new StartTransaction answer (also when the CSMS reuses an id). An id that no StartTransaction of the recording gave is sent as recorded, with a warning.
- **Skipped CALLs**, each with a warning: no answer in the recording, too large to be recorded, or holding a redacted value (a masked `AuthorizationKey` or URL password is never sent as a credential).
- **Ephemeral** like `run`: no state file is read or written.
- **OCPP 2.0.1 and 2.1** recordings replay on a station of the same version (`--protocol ocpp2.0.1` or `ocpp2.1`). A mismatch exits 2 before connecting with `the recording is OCPP 2.0.1; this station speaks ocpp1.6 (start it with --protocol ocpp2.0.1)`. The station gives 2.x transaction ids itself, so every recorded transaction id is replaced by a new UUID: the same one for every CALL of that transaction (any `transactionId` key holding a recorded id, at any depth, such as in `NotifyEvent`), and a new one on every replay. `seqNo`, timestamps and the rest of each payload are sent as recorded.
- The recording of a CSMS (`role` `csms`) is refused.

## Response rules

Response rules make the station misbehave on purpose, to test how a CSMS reacts. A rule overrides how one CSMS command is answered.

```bash
kirby-ocpp --url ws://localhost:9000/ocpp --rule Reset=reject --rule GetConfiguration=delay:5000 \
  --rule ChangeConfiguration=error:InternalError*3 --rule RemoteStartTransaction=ignore*1
```

Form: `ACTION=BEHAVIOR[*COUNT]`, action names case-insensitive. Any of the 26 commands the station handles can be targeted: the 19 of OCPP 1.6 and the 7 Security Whitepaper ones (for example `Reset`, `RemoteStartTransaction`, `InstallCertificate`, `GetLog`, `ExtendedTriggerMessage`, `SignedUpdateFirmware`). Response rules are OCPP 1.6 only.

| Behavior | Effect |
| --- | --- |
| `reject` | The action's own rejection: `Rejected`; `NotSupported` for `SendLocalList` and `UnlockConnector`; `Failed` for `DeleteCertificate`; `NotFound` for `GetInstalledCertificateIds`. `GetConfiguration`, `GetLocalListVersion`, `ClearChargingProfile`, `GetDiagnostics` and `UpdateFirmware` have no rejection status, so they get CALLERROR `NotSupported` |
| `delay:MS` | The command is handled normally; only the reply is sent `MS` ms later (0 to 3600000). The station keeps working meanwhile |
| `error:CODE[:TEXT]` | CALLERROR with an OCPP-J error code (for example `NotImplemented`, `NotSupported`, `InternalError`, `ProtocolError`, `SecurityError`, `FormationViolation`, `PropertyConstraintViolation`, `OccurenceConstraintViolation`, `TypeConstraintViolation`, `GenericError`), case-insensitive. `FormatViolation`, `OccurrenceConstraintViolation`, `MessageTypeNotSupported` and `RpcFrameworkError` (codes of later OCPP-J versions) are also accepted and sent as spelled |
| `drop` | Close the WebSocket without replying; the normal reconnect lifecycle follows (disabled by `--no-reconnect`) |
| `ignore` | Never reply, so the CSMS call timeout fires |

- `*COUNT` applies the rule that many times and then removes it (default: unlimited).
- There is one rule per action; setting another replaces it.
- Except for `delay`, the command is not executed (no side effects).
- Rules are runtime only and never persisted. Each application is logged (`response rule: Reset -> reject, 2 more`).

Ways to set rules:

- `--rule` (repeatable) or `KIRBY_OCPP_RULES`. In both, `;` separates several rules, so a rule (an `error:` text, say) must not contain `;`.
- The terminal UI, Station tab: `m` adds one, `Action=off` removes one, `M` clears all.
- Scenario steps `set_rule` and `clear_rules` ([scenarios.md](scenarios.md#actions)).
- `Command::SetResponseRule` / `ClearResponseRules` in the core API.

## EV battery model

By default a charging connector draws the station's power (`--nominal-power-w`, lowered by charging profiles) for as long as the transaction runs, and the SoC reading is decorative. `--ev-battery-wh WH` puts a simulated EV battery behind every connector (every EVSE on 2.x, every station of a fleet):

```sh
kirby-ocpp --url ws://localhost:9000/ocpp --ev-battery-wh 60000 --ev-soc 30 --ev-target-soc 80 --ev-max-power-w 11000
```

- **SoC.** Each transaction starts at `--ev-soc` (default 20%). The SoC grows with the energy delivered since the start of the transaction, `soc + 100 * delivered Wh / battery Wh`, reported as a whole percent (on OCPP 2.1 the energy delivered minus the energy the EV gave back, see [V2X](#v2x)). It is derived from the meter register and the transaction's start value.
- **Power.** The EV accepts up to `--ev-max-power-w` (default `--nominal-power-w`) below 80% SoC, then linearly less, down to a tenth of that at 100%. The connector draws the smaller of what the station offers and what the EV accepts, so the energy curve flattens near full.
- **Target.** At `--ev-target-soc` (default 100%) the EV stops: the power drops to 0 and stays there for the rest of the transaction. OCPP 1.6 sends `StatusNotification` `SuspendedEV`; OCPP 2.0.1 and 2.1 send `TransactionEvent` `Updated` with `chargingState` `SuspendedEV` and `triggerReason` `ChargingStateChanged`. The transaction keeps running until it is stopped as usual (also with `TxStopPoint` `EnergyTransfer`). A charged battery wins over an EVSE-side suspension.
- **Meter values.** `SoC` (location `EV`) is the battery's SoC, `Power.Active.Import` and `Current.Import` follow the drawn power, and `Power.Offered` stays the station's offer. Without a transaction the readings are as without the model.
- **Terminal UI.** The connector details show the SoC while a transaction runs (`plugged in, battery 45%`; on 2.x `EV battery 45%`).
- **Configuration file:** table `[ev]` with `ev_battery_wh`, `ev_soc`, `ev_target_soc`, `ev_max_power_w`, `ev_iso15118`, `ev_control_mode`, `ev_departure_s`, `ev_max_discharge_w` and `ev_min_soc`.

### ISO 15118 charging needs

On OCPP 2.0.1 and 2.1 the EV of the battery model can speak ISO 15118 with the station: `--ev-iso15118 2` (ISO 15118-2) or `--ev-iso15118 20` (ISO 15118-20; on OCPP 2.0.1 it behaves as ISO 15118-2). The station takes part once `ISO15118Ctrlr.Enabled` is `true` (default `false`; set it with `SetVariables` or the `set_variable` step):

```sh
kirby-ocpp --url ws://localhost:9000/ocpp --protocol ocpp2.1 --ev-battery-wh 60000 --ev-soc 30 \
  --ev-target-soc 80 --ev-iso15118 20 --ev-departure-s 7200
```

- **When.** Once the transaction has sent its `idToken` and the EV is connected, the EV hands over its charging needs: `NotifyEVChargingNeeds` goes out after the queued `TransactionEvent`s of the transaction, once per transaction. Needs received while the station is offline go out after the reconnect with the time they were received (`timestamp`, OCPP 2.1).
- **Content.** `maxScheduleTuples` (`SmartChargingCtrlr.PeriodsPerSchedule`), `requestedEnergyTransfer` (`AC_single_phase`, `AC_two_phase` or `AC_three_phase` after `--phases`) and the departure time of `--ev-departure-s`.
  - ISO 15118-2 sends `acChargingParameters`: the energy to the target SoC, 6 A, the EV's current at its most power and `--voltage-v`.
  - ISO 15118-20 on OCPP 2.1 sends `v2xChargingParameters` (energy to the target SoC, to the lowest SoC of `--ev-min-soc` and to full, the most and least charge power and current, `--voltage-v`, the target SoC), `controlMode` (`ScheduledControl`, or `DynamicControl` with `--ev-control-mode dynamic`) and `availableEnergyTransfer`.
- **Bidirectional EV.** `--ev-max-discharge-w W` makes an ISO 15118-20 EV bidirectional: it offers `AC_BPT` in `availableEnergyTransfer` and sends `maxDischargePower` and the V2X energy requests. It requests `AC_BPT` when `V2XChargingCtrlr.Enabled` of the EVSE (OCPP 2.1, default `false`) is `true` and the `Authorize` answer for its token, or a `NotifyAllowedEnergyTransfer` for the transaction (before or after the token; it wins over the `Authorize` answer), listed `AC_BPT` in `allowedEnergyTransfer`. How it discharges: [V2X](#v2x).
- **The answer.** `Accepted` and `Processing` wait for a `TxProfile`. `NoChargingProfile` (OCPP 2.1), and `Rejected` on OCPP 2.0.1 or for an ISO 15118-2 EV, keep the profiles in force. `Rejected` for an ISO 15118-20 EV on OCPP 2.1 ends the transaction with `triggerReason` `AbnormalCondition` and `stoppedReason` `ReqEnergyTransferRejected`. The station snapshot shows the answer per EVSE (`ev_needs_status`).
- **Schedules.** A `TxProfile` for such a transaction may carry up to three charging schedules with distinct ids (one in dynamic control mode); the EV follows the first. After it is accepted the station sends `NotifyEVChargingSchedule`: the composite schedule of the EVSE in the unit and length of that schedule (in dynamic control mode the schedule as the CSMS sent it), with `selectedChargingScheduleId` on OCPP 2.1.
- **New needs.** The step `ev_charging_needs` (also the library command `ev_charging_needs` and key `n` on the Transaction tab of the terminal UI) lets the EV announce a new departure time or target SoC and sends the needs again. It fails while the transaction has not sent its token, since the first needs follow the token. The EV then stops at the new target; a higher target lets an EV that stopped at the old one charge again.
- **EV identity.** With `V2XChargingCtrlr.Enabled`, an ISO 15118-20 transaction on OCPP 2.1 sends the EVCCID with its token (`additionalInfo` of type `EVCCID`). The device model shows the plugged-in EV in `ConnectedEV` of each EVSE: `Available`, `VehicleId` (the EVCCID, derived from the station id and the EVSE), `ProtocolAgreed`, `ProtocolSupportedByEV` and an empty `VehicleCertificate`.
- **State.** The needs state (status, target, departure, allowed energy transfers) is stored with the transaction in the state file.

Details and what is left out: [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#station).

### V2X

On OCPP 2.1 a charging profile may give a period an `operationMode` other than `ChargingOnly` (`V2XChargingCtrlr.SupportedOperationModes` of each EVSE: `ChargingOnly`, `CentralSetpoint`, `CentralFrequency`, `ExternalSetpoint`, `ExternalLimits` and `Idle`). A bidirectional EV gives energy back when a setpoint below 0 asks for it:

```sh
kirby-ocpp --url ws://localhost:9000/ocpp --protocol ocpp2.1 --ev-battery-wh 60000 --ev-soc 60 \
  --ev-target-soc 80 --ev-iso15118 20 --ev-max-discharge-w 7000 --ev-min-soc 30
```

- **Setup.** Set `ISO15118Ctrlr.Enabled` and `V2XChargingCtrlr.Enabled` of the EVSE (`SetVariables` with `evse`), and allow `AC_BPT` in the `Authorize` answer or with `NotifyAllowedEnergyTransfer` once the transaction runs. The EV then asks for `AC_BPT` (after `NotifyAllowedEnergyTransfer` it sends its needs again).
- **Which transactions.** Only a transaction that asked for `AC_BPT` takes `CentralSetpoint`, `CentralFrequency` or `Idle` (`InvalidOperationMode` otherwise); without a transaction `V2XChargingCtrlr.Enabled` decides. Any other transaction charges as `ChargingOnly` under a default profile with these modes.
- **Modes.** The leading period (the `TxProfile` of the transaction, else the default or priority profile in force) decides the mode. `CentralSetpoint`, `CentralFrequency` and `ExternalSetpoint` follow its `setpoint`: above 0 the EV charges at it (as far as it accepts), below 0 it discharges at it. The setpoint is capped at the charging limit of all profiles and, below 0, at the `dischargeLimit` closest to 0 of the profiles in force, the nominal power and `--ev-max-discharge-w`. `Idle` draws nothing; `ChargingOnly` and `ExternalLimits` charge as before.
- **Limits.** Discharging stops at `--ev-min-soc`. An EV without `--ev-max-discharge-w`, a transaction that did not ask for `AC_BPT`, and priority charging never discharge; a negative `ExternalSetpoint` then gives 0 W. An EV that stopped at its target SoC stays stopped.
- **External setpoint.** `ExternalSetpoint` takes its setpoint from the external system: `update_external_limit` with `setpoint` (the `setpoint` field of `u` on the EVSE tab of the terminal UI, the library command and the 2.1 scenario step) updates a `Dynamic` profile with that mode.
- **CSMS updates.** `UpdateDynamicSchedule` and the answer to `PullDynamicScheduleUpdate` may change `setpoint`, `dischargeLimit` and `setpointReactive` of a `Dynamic` profile, so the CSMS can move the setpoint across 0.
- **Mode changes.** A change of mode during a transaction sends `TransactionEvent` `Updated` with `triggerReason` `OperationModeChanged` and `transactionInfo.operationMode`.
- **Meter values.** An export register per EVSE (`Energy.Active.Export.Register`), `Power.Active.Export` and `Current.Export` (in the `SampledDataCtrlr` lists on OCPP 2.1). `V2XChargingCtrlr.TxStartedMeasurands`, `TxUpdatedMeasurands` and `TxEndedMeasurands`, one instance per mode, add measurands while the transaction is in that mode. The SoC follows the energy imported minus the energy exported; the energy limit of a transaction and its local cost count the import only. The `chargingState` stays `Charging` while the EV discharges.
- **Reports.** `GetCompositeSchedule` shows `operationMode`, `setpoint` and `dischargeLimit` per period. `AFRRSignal` is answered `Rejected` (`NoSignalWattCurve`): `LocalFrequency` is not supported.
- **Snapshot and state.** The snapshot shows per EVSE the export register (`export_wh`), the operation mode of the transaction (`operation_mode`) and the power, negative while discharging (`power_w`). The export registers are stored in the state file.

What is left out (`LocalFrequency`, `LocalLoadBalancing`, offline duration, phase values): [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#station).

## Terminal UI

### First steps

The station connects and boots at startup; the header shows the connection state, the registration state and the protocol (`OCPP 1.6`).

1. Press `:` and type an action name (BootNotification, Heartbeat, StartTransaction) to run it, or open the Scenarios tab (`6`).
2. On the Station tab `x` disconnects and `c` connects again (pressing `c` while connected says so).
3. Every frame lands in the log. `?` lists the keys of the current tab first.

### Layout and keys

- **Tabs.** Seven, switched with `1`-`7` or `Tab`/`Shift-Tab`: Station, Connector, Transaction, Data, Logs, Scenarios, Maintenance. OCPP 2.x has the same numbers up to Scenarios (`6`) and no Maintenance tab. A tab bar too narrow for every name (1.6 at 80 columns) shows short names (`Conn`, `Tx`, `Data`, `Logs`, `Scen`, `Maint`) and the active tab in full.
- **Panes.** Four: connectors (or EVSEs), details, actions, log; `Left`/`Right` moves the focus. From 110 columns the log takes the right half of the screen, and the list, the details and the actions stack on the left (the list and the actions take the rows they need, the details the rest). A narrower terminal stacks the list, then the details and actions side by side, then the log. Below 14 rows only the focused pane is visible. Press `Left` or `Right` to switch panes.
- **Size.** At least 24 columns by 8 rows (9 rows for a fleet, which adds the selector row; the CSMS UI needs 24 by 8); a smaller terminal shows `need 24x8, have WxH` until it is resized. Forms and popups use the full width of a narrow terminal, and the header shortens or hides a long station ID to keep the connection state visible.

| Key | Action |
| --- | --- |
| `Up/Down`, `j/k`, `PageUp/PageDown`, `Home/End` | Move in the focused pane; `Home`/`End` jump to the first / last row (log: oldest row / follow the newest). In the details pane they scroll |
| `[` `]` | Previous / next connector |
| `Enter` | Run the selected action / open the selected log row |
| letters | Accelerator of an action of the current tab (shown in the list) |
| `:` or `Ctrl-P` | Command palette (search over all actions), see below |
| `/` | Search where the screen has a search (the log pane on the Logs tab, the data browser); anywhere else it opens the command palette |
| `W` | [Pending commands](#pending-commands) with their elapsed time; `x` or `Delete` cancels the selected one, `Esc` closes |
| `z` | Zoom the focused pane to the whole body; `z` or `Esc` restores the layout. The footer shows `z/Esc back` while zoomed |
| `Esc` | Close a dialog; zoomed, restore the layout; in the main view, clear the log search |
| `?` | [Help](#help) (`Esc` or `?` closes it) |
| `q`, `Ctrl-C` | Quit. Asks first (default No) while a scenario is running, a connector has an active transaction, or the fleet has more than one station; a second `Ctrl-C` while the question is open quits at once. In a form, the data browser or another view, `Ctrl-C` asks the same way and a "no" brings the view back; during another confirmation it quits at once |

Confirmations (quit, clear log, clear list, ...) accept only `y`/`Y`; any other key cancels. The quit question reads `y/q quit, n/Esc stay`.

**Command palette.** Without a query it lists the actions of the current tab first, in task order, then the rest by task (connection, plug, authorization, transaction, messages, faults, scenarios). A row shows an accelerator letter only when it works on the current tab, and the border shows `▲ N more` / `▼ N more` for the rows that do not fit. The empty prompt shows a dim `type to filter`. A query matches word starts, initials and contiguous text; scattered letters that only happen to appear in order do not match (`tariff` does not list `Get variables`).

#### Help

`?` opens a help popup with titled sections. The first, `This tab`, lists the actions and keys of the current tab (the Transaction tab starts with the flow `p plug → a authorize → t start/present → m meter → e stop`); `Everywhere` lists the keys that work on every tab, including `<` `>` in a fleet. `Left`/`Right` switch the section; `Up/Down` or `j/k`, `PageUp/PageDown` and `Home/End` scroll; the bottom row shows `▲ N more` / `▼ N more` for the text that is cut; `Esc` or `?` closes. The text wraps to the terminal width, and the popup fits a 24x8 terminal.

#### Cut-off panes

A pane whose content does not fit says so on its border: `▲ N more` at the top right for rows above, `▼ N more` at the bottom right for rows below. The Actions and Connectors (EVSEs) titles show the selected position as `n/N` while the list is cut, and the details pane scrolls with the arrow keys when it has the focus. At 80x24 the actions and details panes get more rows than the list of connectors, which keeps the selected row and shows the rest as a count; `z` shows one pane in full.

#### Status line and footer

- A finished command is reported in plain words: `Plugged in connector 1`, `Sent meter values (+120 Wh)`, `Fault ConnectorLockFailure on connector 1`. A fault that ends a running transaction says so: `Fault ConnectorLockFailure on connector 1. Transaction 42 ended by the fault`.
- Every status line starts with a capital letter (`Request certificate: Accepted`), except where it starts with an OCPP name such as `idTag`. A status line wider than the terminal takes the hint row below it too, wrapped between words, until it expires.
- The log shows the answer of a CALL on its `RES` row; no separate `<Action> accepted` line repeats it. An OCPP 2.1 SEND message (`NotifyPeriodicEventStream`) gets a `SEND` row with its `id` and the length of its lists (`id=1 data[12]`).
- The footer always ends with the `? help` and `: palette` hints, even in a narrow terminal; other hints are dropped first. The hints list only keys that work in the current pane: the log letters (`y`, `f`, `s`, `p`) are accelerators of the Logs tab, so on other tabs a focused log pane hints `Enter detail` and `5 log keys`.
- While a command that waits for the CSMS is in flight (from a key, the palette or a form), the footer shows `waiting... <action> <elapsed>` until the result arrives, and a `W pending` hint. A notice takes that line while it is shown, and the marker is dropped when the connection goes down.

#### Forms

- **Editing.** The first printable key typed into a prefilled text field replaces the value (a pasted text does too); after an arrow key, `Home`, `End` or `Backspace` the value is edited as usual. A long prefilled value opens at its start. The focus starts on the first required field that is empty.
- **Width.** A form is as wide as its labels need (76 to 120 columns, never wider than the terminal). A label that does not fit keeps the text before its parenthesis, and the parenthesis goes on the row under the field.
- **Multi-select** (the measurands of a 1.6 custom meter value): the options are listed under the field. `Up`/`Down` move in the list (past its ends to the next or previous field), `Space` picks or drops one, and the field shows what is picked.
- **Selectors** take typing: a digit picks the n-th value (`12` in a row picks the value 12), letters jump to the first value that starts with them.
- **Remembered tokens.** The Authorize and Start forms (1.6) and the Authorize and Present token forms (2.x) open with the idTag or idToken used last on that station.
- **Secrets.** The value of an `AuthorizationKey` is drawn as `*` while you type it (paste and editing work as usual).
- **Limits.** A field takes at most 256 KiB (typed or pasted; the rest is dropped and the field says so). DataTransfer limits `vendorId` to 255 characters, `messageId` to 50 and `data` to 64 KiB. Ids and numbers are trimmed; a configuration value and DataTransfer `data` keep their leading and trailing spaces.
- Popups with a JSON answer wrap long values.

#### Pending commands

`W` (or `Show pending calls...` on the Station tab or in the palette) lists the commands that wait for the CSMS, oldest first, with the time since they were sent (`7s`, `1m05s`; the list updates every second).

- `x` cancels the selected row: the UI stops waiting and the command completes with a `cancelled` error. The cancel goes to the station, which forgets the oldest unanswered call of that action; an answer that still arrives is logged as a frame and ignored.
- The CALL itself is already on the wire and cannot be recalled, so the station may keep waiting up to the call timeout before it sends the next call.
- Cancel covers plain calls (`BootNotification`, `Heartbeat`, `StatusNotification`, `DataTransfer`, the diagnostics and firmware status notifications, `Authorize` and raw calls). `StartTransaction`, `StopTransaction` and `MeterValues` are refused (the row says `no cancel`): the CSMS may already have acted on them, and the station state follows its answer.
- The list shows commands sent from the UI; calls the station makes by itself (heartbeats, meter values) appear only in the log.

For the 2.x commands see [Terminal UI on OCPP 2.x](#terminal-ui-on-ocpp-2x).

#### Monochrome

Color is never the only cue. `--color never`, or a non-empty `NO_COLOR` (`--color always` wins over it), draws the UI without color: the connection chips, the active tab and selections are reverse video, errors and warnings are bold, and log lines and notices start with a marker (`i` info, `+` success, `!` warning, `x` error) instead of `●`. Frame rows already carry `CALL`/`RES`/`ERR` and `→`/`←`.

### Actions by tab

| Tab | Actions (accelerator) |
| --- | --- |
| Station | BootNotification `b`, Heartbeat `h`, Reconnect `r`, Disconnect `x`, Connect `c`, add connector `a`, response rule `m`, clear response rules `M`, config keys `K`, local auth list `L`, charging profiles `P`, certificates `Y`, request certificate `C`, security event `S` |
| Connector | plug / unplug `p`, cycle status `s`, set status `t`, StatusNotification `n`, fault / clear fault `f` |
| Transaction | Authorize `a`, StartTransaction `t`, StopTransaction with reason `e`, MeterValues +120 Wh `m`, MeterValues custom `c` |
| Data | DataTransfer `d`, vendor ping `v`, raw CALL `r` |
| Logs | see [Log view](#log-view) |
| Scenarios | see [Scenarios tab](#scenarios-tab) |
| Maintenance | diagnostics outcome `d`, firmware outcome `u`, DiagnosticsStatusNotification `i`, FirmwareStatusNotification `f` |

- Keys `q j k W z ? / : [ ] 1`-`7` are never accelerators.
- The Station pane shows the active response rules, the security profile, the certificate count, queued security events, a pending CSR, and the last log-upload and signed-firmware status with their request ids.
- `c` on the Transaction tab sends meter values with a `Wh delta` and the measurands picked (none picked: `MeterValuesSampledData`). The delta always advances the local meter, but the CSMS sees that energy only when `Energy.Active.Import.Register` is among the measurands; otherwise the status line says the delta was counted on the local meter only.
- Security Whitepaper actions: `C` creates a key pair and a CSR and sends `SignCertificate` (the status line shows the answer, as on 2.x); `S` reports a security event (pick one of the 21 whitepaper event types, optional `techInfo`); `Y` opens the certificate browser.

### Terminal UI on OCPP 2.x

With `--protocol ocpp2.0.1` (or `ocpp2.1`, which shows `OCPP 2.1` where this section says 2.0.1) the same layout shows the 2.x station, in six tabs (`1`-`6`): Station, EVSE, Transaction, Data, Logs, Scenarios. The 2.1 actions are not listed on a 2.0.1 station, and their keys do nothing there.

| Tab | Actions (accelerator) |
| --- | --- |
| Station | BootNotification `b`, Heartbeat `h`, Reconnect `r`, Disconnect `x`, Connect `c`, device model `K`, security event `S`, request certificate `C`, certificate status (OCSP) `O`, EV contract certificate `E`; on 2.1 also DER alarm `A` and power off or restart `P` |
| EVSE | plug / unplug `p`, toggle EV readiness `v`, insert loose plug `g`, remove cable `r`, fault / clear fault `f`, StatusNotification `n`, set external limit `l`, clear external limit `L`; on 2.1 also update external limit `u`, battery in `i`, battery out `o`, battery swap `s` |
| Transaction | Authorize `a`, present token `t` (the token type defaults to `ISO14443`, like the `kirby-csms` forms), select transactions with a master pass `M`, stop transaction with reason `e`, meter +120 Wh `m`, meter custom `c`, charging state `g`, EV charging needs `n`; on 2.1 also transaction limit `i`, priority charging `P`, pay by card `y`, validate VAT number `V`, web payment URL `u` |
| Data | DataTransfer `d` (data is any JSON value), vendor ping `v`, raw CALL `r` (checked against the 2.0.1 schemas); on 2.1 also open event stream `o`, close event stream `O` |
| Logs, Scenarios | as for 1.6; the Scenarios tab lists the 2.0.1 built-ins |

**What the screen shows.**

- **EVSE list:** the connector status as sent (`Available`, `Occupied`, `Reserved`, `Unavailable`, `Faulted`), a plug marker, the first 8 characters of the transaction id and the meter in Wh.
- **EVSE details:** the full transaction id, its charging state (`Charging`, `EVConnected`, `SuspendedEV`, `SuspendedEVSE`, `Idle`) and `idToken`; a line `reserved #ID for TOKEN until HH:MM:SS UTC` while a reservation holds the EVSE; `limit N.N kW` (with `(external)` when an external limit covers the EVSE) while the charging profiles allow less than the nominal power. When there is something to show they add `power` (negative and marked `(discharging)` while the EV gives energy back), `operation mode` (2.1), `export` (the export register, when not 0), `EV needs` (the answer to the last `NotifyEVChargingNeeds`), the `battery` in the slot, its `card payment` (PSP reference and reserved amount), a `web payment` hold and the `QR code URL`.
- On OCPP 2.x the terminal and web UIs keep the final cost on the idle EVSE until the next transaction starts. A local tariff supplies the total including tax. Otherwise the CSMS can supply the total in its reply to `Ended`. A missing price stays blank. Zero is a valid price.
- **EVSE details on 2.1** also show the transaction limits (`max energy`, `max time`, `max cost`, and `limit reached` with the trigger), `cost` with the transaction's `tariff`, `priority charging` while it is on, and the EVSE's `default tariff`. Every cost, `max cost` included, is followed by the currency of the tariff (`1.23 EUR`); without a known currency the number stands alone.
- **Station tab:** the registration, the boot reason, the queued transaction events, the local list (`v<version>, <n> entries`), the number of installed charging profiles and the security events sent since the UI started. When there is something to show it adds `certificates` (installed and pending requests), `security outbox` (events the CSMS has not answered), `DER controls` (stored and the active types), `DER alarm` (the alarm in force), `event streams` (monitors, open streams, buffered values), `card payments` (open sessions and settlements waiting), `receipt` (the last receipt URL), `network` and `battery swap`.
  - `network`: the active slot and the priority, then one line per configured slot with its URL and security profile, never a password; shown only once the CSMS wrote a slot or the priority lists more than one.
  - `battery swap`: on or off, the number of batteries and of charged ones, one line per slot with the serial number, SoC and SoH, and `swap in progress` with the request id, the phase and its timeout.
- **Messages:**
  - A command the station declines shows `<command>: refused: <reason>`.
  - `Accepted` confirms authorization. Check the EVSE status to see whether charging started. With `--detachable-cable`, try `2` then `g` to insert a loose plug. If the lock fails after authorization or payment, press `2` then `r` to remove it.
  - The EVSE list shows `EV wait` when a local token or remote start is waiting for a cable. The details show the token, the remote start ID if present and the time left under `TxCtrlr.EVConnectionTimeOut`. The wait ends when the EV connects, the EVSE faults, the transaction starts or the station drops the authorization.
  - An authorization status that does not explain itself gets a few words: `ConcurrentTx (the token is already in another transaction, or another token holds EVSE 1)`.

**Actions in detail.**

- `t` presents a token at the selected EVSE. Whether that starts a transaction depends on `TxCtrlr.TxStartPoint`, so the token may come before the cable. `m` advances the meter and sends a sample right away.
- To set up a master pass, press `1` then `K`. Press `/` and search for `AuthCtrlr.MasterPassGroupId`. Set it to the group the CSMS returns for that token. On the Transaction tab (`3`), press `M` to enter the token. Choose one transaction or all and press `Enter`. Press `Esc` to cancel. After 60 s or a change to the transactions or group, present the token again.
- On the Station tab (`1`) in OCPP 2.1, press `P` and confirm to simulate a power loss. Press `P` again to restart. The process and control API stay up while the station is off.
- `v` sets whether the EV accepts power. Press it before connecting to simulate a car that refuses the first energy offer. The EVSE reports `SuspendedEV` when it offers power. Press `v` again to accept power. Unplugging resets the EV to ready.
- With `--detachable-cable`, `p` disconnects the EV but leaves the cable in the station socket. The connector stays occupied. Press `r` to remove the cable once unlocked. To simulate a bad connection, press `g` with the socket empty and present a token. The lock fails and the station sends a `NotifyEvent`. Removing the plug clears the fault.
- `b` on the EVSE tab (2.x) drives an EV into the parking bay of the selected EVSE, or out of it when one is parked; the details then show `parking bay: EV parked`. With `TxStartPoint` `ParkingBayOccupancy` parking starts a transaction (`EVDetected`), with `TxStopPoint` `ParkingBayOccupancy` leaving ends it (`EVDeparted`).
- `K` opens the station-level variables of the device model with their count: `/` filters, `Enter` edits a `ReadWrite` variable as `SetVariables` would, with the focus on the value; write-only values show as `(hidden)`. EVSE and connector variables are read with `GetVariables` from the CSMS.
- `C` requests a certificate: pick `ChargingStationCertificate`, `V2GCertificate` (needs `ISO15118Ctrlr.SeccId`) or `combined`; the status line shows the answer to the first `SignCertificate`. `O` sends `GetCertificateStatus` for the V2G chain, and `E` sends `Get15118EVCertificate` (`Install` or `Update`, the EXI request in base64, an optional schema version and, on 2.1, `max chains`); both show the answer in a popup.
- `A` (2.1) reports a grid event for an active DER control: the control types of the active controls, the grid event fault, whether the alarm starts or ends, and an optional extra info. With an alarm in force the form opens on its type and its end. Without an active control the action is dimmed.
- `l` (set external limit) asks for the EVSE (0 is the whole station), the limit and its unit (`A` or `W`), and on 2.1 the kind, `external constraint` or `local generation (added on top)`. `L` (clear external limit) asks for the EVSE. Both notify the CSMS and report the outcome in the log.
- `u` on the EVSE tab (2.1) updates a Dynamic limit of the external system: the EVSE (0 is the whole station), an optional profile id, the limit (0 or more; empty renews the profile), the unit (`the profile's`, `W` or `A`), local generation, and an optional `setpoint` for a profile with `operationMode` `ExternalSetpoint` (in the unit of the profile; below 0 the EV discharges, see [V2X](#v2x)).
- `i` on the Transaction tab (2.1, `Transaction limit...`) sets the station-side limit: energy in kWh, time in seconds, cost; empty fields stay unset. `P` (2.1, `Priority charging`) turns priority charging on or off for the selected EVSE; turning it on needs a `PriorityCharging` profile.
- Battery swap (2.1, [Battery swap](OCPP_2.1_CONFORMANCE.md#battery-swap)): while `BatterySwapCtrlr.Enabled` is off, `i`, `o` and `s` on the EVSE tab are dimmed with that reason; while it is on, `p` is dimmed (the slots take batteries, not cables), and the help of the EVSE tab says so.
  - `i` puts a battery into an empty slot. It lists only the slots that can take one (no battery, no transaction, connector `Available`) and is dimmed when there is none. Fields: the slot (the selected EVSE when it is listed, else the first one), the serial number (opens on `BAT-` and the slot number, or the next number no slot holds), the SoC (opens on 95), an optional SoH (default 100) and capacity (default `--ev-battery-wh`, else 2000 Wh).
  - `o` takes the battery out of one of the listed full slots.
  - `s` runs a driver's swap: an optional idToken with its type (without a swap in progress it opens on the token used last; leave it empty after `RequestBatterySwap`), one returned battery (serial, which opens on the first `BAT-0100` and up that no slot holds, SoC, optional SoH; an empty serial returns none) and whether the driver takes the offered batteries; once batteries are offered the form opens on taking them.
  - The status line words each answer (`Battery swap #3 done: in BAT-0100 (EVSE 2), out BAT-0001 (EVSE 1)`, or the reason of a `Rejected`).
- `n` sends the charging needs of the ISO 15118 EV of the selected EVSE again, with an optional new departure time (seconds from now) and target SoC (1 to 100); see [ISO 15118 charging needs](#iso-15118-charging-needs). It is dimmed without a transaction, while no EV is plugged in (a transaction a token started before the cable), while the EV does not speak ISO 15118 (`--ev-iso15118`) and while `ISO15118Ctrlr.Enabled` is `false`. The status line shows the answer of the CSMS, or that the needs wait for the connection or for the queued events of the transaction.
- `y` (2.1) pays by card at the selected EVSE or at the one the station picks, with an optional PSP reference and the settlement the terminal reports at the end (`Settled`, `Rejected`, `Failed`); the card details are the simulated ones (the scenario step `pay_by_card` sets them). While `PaymentCtrlr.Enabled` is not `true` (the default) the action is dimmed with the way to turn it on: `K`, or `SetVariables` from the CSMS. `V` validates a VAT number for the card payment of the selected EVSE or of any EVSE. `u` on the Transaction tab builds the URL of the dynamic QR code with optional limits and shows it in a popup; `c` or `y` copies the bare URL.
- `o` (2.1) opens a periodic event stream: component and variable (the form opens on `EVSE` `Power` of the selected EVSE), optional EVSE, connector and variable instance, the sampling period, and the send period or values per message. `O` closes one of the listed streams and keeps its monitor (it then reports with `NotifyEvent`) or removes it; when the picked stream has no open stream (its monitor reports with `NotifyEvent`), the form switches to `remove it`, the only choice that works for it.
- `W` lists pending commands, and `x` or `Delete` cancels the selected call, these commands included (the charging needs through `NotifyEVChargingNeeds`). The station handles a cancelled call like one that got no answer: a certificate request keeps its back-off, and an event stream that was opening reports with `NotifyEvent`. `TransactionEvent` cannot be cancelled. Pay by card waits for the CSMS only through its `Authorize` (with `PaymentCtrlr.AuthorizeDirectPayment`), a battery swap only through the `Authorize` of its idToken (its `BatterySwap` events go out after the answer, so a swap without a token cannot be cancelled), and the external limits only through their `NotifyChargingLimit` or `ClearedChargingLimit`; `x` cancels that call.

**Not on 2.x**, so not shown: add connector, cycle or set status (the status follows the plug, fault and availability state), response rules, configuration keys (the device model replaces them), the certificate browser, diagnostics and firmware outcomes. The local authorization list and the charging profiles have no browser in the terminal UI; the Station tab shows their counts.

### Data browser

`K` (config keys), `L` (local authorization list), `P` (charging profiles) and `Y` (certificates) open one popup with four pages.

- Switch pages with `Tab`/`Shift-Tab`, `Left`/`Right`, `h`/`l` or `1`-`4`. `Up/Down`, `j/k`, `PageUp/PageDown`, `g`/`G` move.
- `/` filters the rows fuzzily (`Enter` keeps the filter, `Esc` clears it). `Esc` or `q` clears an active filter first, then closes.
- Forms and confirmations opened from the browser return to it.

Edits are local commands that behave like the CSMS-triggered ones, without a CSMS round trip:

| Page | Keys |
| --- | --- |
| Config keys | `Enter`/`e` edits the selected key (read-only keys are marked `(ro)` and refuse). The value is checked live with the station's own rules, as `ChangeConfiguration` would, and applied with the same side effects (heartbeat and metering timers) and persistence |
| Local auth list | `a` adds, `Enter`/`e` edits (idTag, status, expiry, parent), `d`/`Delete` removes, `c` clears (asks first). Each add, edit or remove is a differential update that bumps the list version by one; clear empties the list and resets the version to 0 |
| Charging profiles | `i` installs a profile from JSON (a template is prefilled; paste your own: a `csChargingProfiles` object plus connector, validated against the `SetChargingProfile` schema and the station's profile rules), `e` edits the selected one (same id replaces it), `Enter` shows its JSON (`c` there copies), `d` deletes it, `c` clears all (asks first) |
| Certificates | Read-only: type, subject, expiry. Install and delete come from the CSMS |

The data behind the pages (`Snapshot::config`, `local_list`, `charging_profiles`) is also available to API users; the local list view holds at most 500 entries (`total` has the real count).

### Log view

`Enter` opens the detail of the selected row in the log pane of every tab; the other keys are accelerators of the Logs tab.

| Key | Action |
| --- | --- |
| `f` | Cycle the filter: all, calls, errors, station, csms (`errors` shows ERROR frames and error-level lines only) |
| `s` or `/` | Search |
| `p` | Pause / follow |
| `G` | Jump to the newest row |
| `Enter` | Detail view with scroll (`c` or `y` copies it) |
| `y` / `Y` | Copy the selected row / the visible rows |
| `e` | Export as JSONL, default `./kirby-ocpp-<id>-<timestamp>.jsonl`. The file is written with mode 0600 (an existing file is tightened first); a symlink path is refused |
| `c` | Clear (asks first) |

- CALL, RESULT and ERROR frames are correlated.
- The buffer keeps the last 2000 entries and at most about 64 MiB (fleet: less per station).
- A frame or line longer than 16 KiB is stored cut, ending in `...[truncated N bytes]`. Copy and the detail view then show the cut text, JSONL export writes it as a string, and search looks at the first 4 KiB only.
- Copying tries external clipboard tools first (a tool still running after 500 ms is killed) and falls back to the terminal's OSC 52 sequence (up to about 55 kB of text).
- The clock in front of the rows follows `--time` ([Output levels and color](#output-levels-and-color)); copy and export always use UTC.

### Scenarios tab

The details pane shows the selected scenario's name and its full description (wrapped to the pane width) until a scenario has run.

- One `Run: <name>` action per built-in scenario: keys `o`, `w`, `s`, `i` for the first four, in the order of `scenarios list`; the others are reached with `Enter` or the command palette.
- `l` loads a scenario file, `x` cancels the running one. Only one scenario runs per station at a time.
- While a [`manual_action`](scenarios.md#manual_action) step waits, the pane shows its prompt as a highlighted `ACTION:` line under the scenario name (what to do at the central system, how long the step waits and for which command) until the step ends.

The scenario format is in [scenarios.md](scenarios.md).

## OCPP 2.0.1

`--protocol ocpp2.0.1` (or `OCPP_PROTOCOL`, or `protocol = "ocpp2.0.1"` at the top of the configuration file) makes the station speak OCPP 2.0.1. The default is `ocpp1.6`; `ocpp2.1` selects [OCPP 2.1](#ocpp-21).

```bash
kirby-ocpp --url ws://localhost:9000/ocpp --protocol ocpp2.0.1 --no-tui
kirby-ocpp --url ws://localhost:9000/ocpp --protocol ocpp2.0.1 check
```

The WebSocket subprotocol offered is `ocpp2.0.1` unless `--ws-subprotocol` says otherwise. An explicit value that differs from the token of `--protocol` is offered as given and prints `note: offering NAME while behaving as PROTOCOL`; the messages and their schemas follow `--protocol`. Headless output, `--json` lines, `--log-file`, `--record` and `check` work as described on this page; a recording of a 2.0.1 session carries `ocpp_version` `2.0.1` in its header. The terminal UI: [Terminal UI on OCPP 2.x](#terminal-ui-on-ocpp-2x).

### Differences from the 1.6 station

- `--vendor` may have 50 characters (`vendorName`); `--connectors` is the number of EVSEs, at most 64.
- The station boots at start, after a reset and after a manual reconnect or connect; an automatic reconnect with an accepted registration does not boot.
- A station id that is longer than 48 characters, contains a colon or has characters outside `identifierString` prints a `note:` and is used as given.
- `replay` and `scenarios from-recording` take 2.0.1 recordings, see [Recording and replay](#recording-and-replay).
- `--count` above 1 runs a [fleet](#fleet-mode) in the terminal UI, headless (with `--no-tui` or `--json`, or without a terminal) and with `run`.
- `run` and `suite` work. A scenario written for the other OCPP version exits 2 with `scenario NAME is for OCPP 1.6; this station speaks ocpp2.0.1` (or the reverse). Built-in names resolve for the station's version, `--connector` is the EVSE and `--id-tag` the `id_token` of a built-in; see [scenarios.md](scenarios.md#running-scenarios).

Flags that exist for 1.6 only exit 2 when they are given (by flag, environment variable or configuration file) with `--protocol ocpp2.0.1`:

| Flag | Why |
| --- | --- |
| `--rule` | Response rules name 1.6 actions |
| `--authorization-key-encoding` | The `AuthorizationKey` is a 1.6 configuration key |
| `--security-profile-fallback` | Part of the 1.6 security profile handling |

These flags map to the 2.0.1 station: `--connectors` (EVSE count), `--connector` (initial EVSE), `--heartbeat` (default `HeartbeatInterval`), `--nominal-power-w`, `--voltage-v` and `--phases` (power model and `SupplyPhases`), `--ws-ping`, `--call-timeout-ms`, the TLS flags, `--additional-root-certificate-check` (`SecurityCtrlr.AdditionalRootCertificateCheck`), the reconnect flags, `--state-dir`, `--no-persist`, `--record` and `--show-secrets`.

### What the 2.0.1 station does

**Device model.** `GetVariables`, `SetVariables` and `GetBaseReport` over the controller components the station implements (`OCPPCommCtrlr`, `TxCtrlr`, `AuthCtrlr`, `AuthCacheCtrlr`, `SampledDataCtrlr`, `AlignedDataCtrlr`, `SecurityCtrlr` and others). `SecurityCtrlr.BasicAuthPassword` is write-only. Set by the CSMS, it makes the station reconnect with the new password right after the answer, keeping its registration (unless the URL carries a password); set locally, it applies at the next connect.

A write to `SecurityCtrlr.BasicAuthPassword` must meet the [password rules](security.md#basic-auth-and-authorizationkey). A rejected write leaves the old password and connection intact.

**Transactions.**

- Transactions start and end at the points set by `TxCtrlr.TxStartPoint` (default `PowerPathClosed`) and `TxCtrlr.TxStopPoint` (default `EVConnected,Authorized`). Transaction ids are UUIDs; `seqNo` counts from 0 per transaction.
- `TransactionEvent`s carry the sampled values of `SampledDataCtrlr` and, with `AlignedDataCtrlr.Interval` above 0, clock-aligned values. Intervals are read when a transaction starts and re-arm the timers of a running one when they change.
- With `AlignedDataCtrlr.Interval` above 0, evseId 0 (the main meter, the sum of the EVSEs) and every EVSE without a transaction send clock-aligned values in `MeterValues` at every multiple of the interval, while registered.
- The `Ended` event carries the `Transaction.Begin` and `Transaction.End` samples of `SampledDataCtrlr.TxEndedMeasurands`. With `SampledDataCtrlr.TxEndedInterval` above 0 it also carries one `Sample.Periodic` value per interval since the start, and with `AlignedDataCtrlr.TxEndedInterval` above 0 one `Sample.Clock` value per clock-aligned interval of `AlignedDataCtrlr.TxEndedMeasurands`, oldest first. At most 120 intermediate values per kind are kept: when the list is full, every second value is dropped and the spacing doubles, so a long transaction stays bounded. Intermediate values are not sent anywhere else and do not survive a restart. Empty `TxEndedMeasurands` put no sampled values into the event.
- The energy register of each EVSE grows while it charges and survives a restart.
- For [signed readings](OCPP_2.0.1_CONFORMANCE.md#signed-meter-readings), set `SampledDataCtrlr.SignReadings` or `AlignedDataCtrlr.SignReadings` to `true`. With the first setting, `TxCtrlr.TxStartPoint` can use `DataSigned` to wait for a signed reading before the transaction starts.
- Transaction events go out in order, one at a time. Events created while the link is down carry `offline: true` and are sent after the reconnect. A failed delivery is retried `OCPPCommCtrlr.MessageAttempts` times, `MessageAttemptInterval` times the attempt number apart. The queue holds 4096 events; when it is full, `Updated` events are dropped first. `GetTransactionStatus` reports the queue.

**Authorization.**

- `Authorize`, an authorization cache (1000 entries, `AuthCacheCtrlr.LifeTime`), `LocalAuthorizeOffline`, `LocalPreAuthorize` and `OfflineTxForUnknownIdEnabled`. Tokens of type `Central` and `NoAuthorization` need no `Authorize`.
- Presenting a token in `AuthCtrlr.MasterPassGroupId` with `t` or `present_token` ends all running transactions with reason `MasterPass`. Use `M` or the two [master pass steps](scenarios.md#ocpp-201-scenarios) to choose which to stop. By default the group is empty.
- The Local Authorization List is kept by `SendLocalList` (full and differential, up to 1000 tokens, at most 1000 entries per message; an update over a limit is answered `Failed`) and `GetLocalListVersion`, and survives a restart. A token on the list takes precedence over the cache.
- Offline, an `Accepted` entry that has not expired starts a transaction when `LocalAuthorizeOffline` is true. Online with `LocalPreAuthorize` true it starts without `Authorize`, while any other entry is sent to the CSMS (or refused locally when `LocalAuthListCtrlr.DisablePostAuthorize` is true).
- `LocalAuthListCtrlr.Enabled` (default true) turns the use of the list off; updates still apply, and `GetLocalListVersion` then reports 0. `Entries`, `ItemsPerMessage`, `BytesPerMessage`, `Available` and `SupportsExpiryDateTime` are read-only.

**Reservations.**

- `--station-profile basic` requires an EVSE on every reservation and accepts schedules in amperes only. It limits `GetVariables` to four items per request and disables `SummaryInventory` and the `Problem` filter on reports. On 2.1 it omits the transaction resumption variables. Use the default `full` profile for those checks.
- `ReserveNow` (one EVSE or any EVSE, with connector type `cType2` for the attached cable or `sType2` for the socket) and `CancelReservation`; a reservation with a known id replaces that one. Reservations survive a restart.
- A held EVSE reports `Reserved` through `StatusNotification` (when as many reservations for any EVSE exist as free EVSEs, every free EVSE does).
- Only the reserving `idToken`, or a token whose `groupIdToken` matches the reserved one, starts there; another token gets the status `NotAtThisLocation`, and a remote start is rejected. The log names the reason: `EVSE 1 is reserved for token A of type Central (presented as ISO14443)` when only the token type differs (`requested as` for a remote start), `is reserved for another token` otherwise.
- The first `TransactionEvent` after the reservation is used carries its `reservationId`. A reservation ends with `ReservationStatusUpdate` `Expired` at its expiry, or `Removed` when its EVSE becomes faulted or unavailable.
- `ReserveNow` answers `Occupied`, `Faulted` or `Unavailable` by the state of the targeted EVSEs, and `Rejected` for an unknown EVSE or connector type, an expiry in the past, or `ReservationCtrlr.Enabled` set to false (default true; the entries stay but hold nothing while it is off). `Available` and `NonEvseSpecific` are read-only.

**Smart charging.**

- `SetChargingProfile`, `ClearChargingProfile`, `GetChargingProfiles` (answered, then reported with `ReportChargingProfiles`) and `GetCompositeSchedule`.
- A profile is checked against the rules of K01 and refused with a `reasonCode` when it breaks one. The profile as it arrived is kept, reported back unchanged and kept in the state file (except a `TxProfile`, which ends with its transaction). A `TxProfile` in `RequestStartTransaction` is installed for the transaction that the request starts.
- The limit in force caps the simulated power: the energy register, `Power.Active.Import` and `Power.Offered` follow it, `A` profiles are converted with the voltage and phases of `--voltage-v` and `--phases`, and a `ChargingStationMaxProfile` is shared by the EVSEs that charge.
- External limits (an energy management system) come from the commands `set_external_limit` and `clear_external_limit` of the station handle, the scenario steps `external_limit` and `clear_external_limit`, and the terminal UI actions `set external limit` and `clear external limit`; the command line has no input for them. They install a `ChargingStationExternalConstraints` profile, cap the limit like a max profile, and send `NotifyChargingLimit` and `ClearedChargingLimit`; the CSMS cannot set or clear them. On OCPP 2.1 the external system may also report local generation (added on top of the limit) and update Dynamic limits (`update_external_limit`); see [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#station).
- `SmartChargingCtrlr` holds `Enabled` (false: the requests get `NotSupported` and no profile limits anything), `ProfileStackLevel` (10), `PeriodsPerSchedule` (24), `RateUnit` (`A,W`), `Entries` (at most 10 profiles), `ExternalControlSignalsEnabled` and `NotifyChargingLimitWithSchedules`.
- Rules, reason codes and the evaluation: [OCPP 2.0.1 conformance](OCPP_2.0.1_CONFORMANCE.md#smart-charging).

**CSMS commands.** `RequestStartTransaction`, `RequestStopTransaction`, `TriggerMessage`, `Reset` (station level; `OnIdle` waits for running transactions), `ChangeAvailability`, `UnlockConnector`, `ClearCache`, `DataTransfer`, `GetTransactionStatus`, `SendLocalList`, `GetLocalListVersion`, `ReserveNow`, `CancelReservation`, `GetReport`, `SetChargingProfile`, `ClearChargingProfile`, `GetChargingProfiles`, `GetCompositeSchedule` and `CostUpdated` (the running cost is kept with the transaction); on 2.1 also `SetDefaultTariff`, `GetTariffs`, `ClearTariffs`, `ChangeTransactionTariff`, `UsePriorityCharging`, `UpdateDynamicSchedule` and `NotifyWebPaymentStarted`. Other defined actions are answered with `NotSupported`.

**Restart and reset.**

- A transaction that was running when the process stopped is ended with `stoppedReason` `PowerLoss` after the next accepted boot; queued events survive a restart. On 2.1 with `TxCtrlr.TxResumptionTimeout` above 0, a transaction is resumed instead when the restart comes within that many seconds of the last state write (a normal exit writes the state).
- The 2.1 steps `power_off` and `power_on` simulate the same interruption without exiting. The emulator keeps the cable connected and measures the interruption from `power_off`. With `--no-persist` it keeps the restart state in memory until the process exits. For each resumed transaction, the emulator sends the startup security event and two `NotifyEvent` calls before `TxResumed`. The two calls report the start and end of the power outage as changes to `ElectricalFeed.Problem`.
- A `Reset` of the station closes the link and boots again: the `BootNotification` carries `RemoteReset`, or `ScheduledReset` when the reset was answered `Scheduled` (`OnIdle` with a transaction running). With `--evse-reset`, a reset that names one EVSE leaves the station connected and the other EVSEs running. Otherwise the station rejects it. On 2.1 a station reboot clears `TxProfile` and any profile staged for a pending remote start. `TxDefaultProfile` survives.

**Network profiles (B09, B10).** `SetNetworkProfile` stores a CSMS URL and security profile in slot 0, 1 or 2 (slot 0 is the command line until the CSMS writes it), and `OCPPCommCtrlr.NetworkConfigurationPriority` lists the slots to try in order. After a reset, a manual connect or a lost link the station starts at the first entry and moves to the next one after `NetworkProfileConnectionAttempts` failed attempts. A connection over another slot than the registered one boots again, so a priority change followed by a `Reset` migrates the station to another CSMS. On 2.1 the profile may carry an identity (Basic Auth user and last URL path segment) and a password, and the `NetworkConfiguration` component exposes the slots as variables. The station id of the state files stays the one of the command line; the snapshot shows the slots under `network`. Details: [OCPP 2.0.1 conformance](OCPP_2.0.1_CONFORMANCE.md#network-profiles).

**Security events.** After the first accepted boot the station sends `SecurityEventNotification` with `StartupOfTheDevice`, and after the boot that follows a reset `ResetOrReboot`; a reconnect without a reboot sends neither. The certificate events (`InvalidChargingStationCertificate`, `DiscardedRenewedClientCertificate`, `InvalidCsmsCertificate`, `FailedToAuthenticateAtCsms`, `InvalidTLSVersion`, `InvalidTLSCipherSuite`) carry a `techInfo`. An event stays in an outbox until the CSMS answered it: one the CSMS could not receive because the link closed is sent again after the reconnect, and the outbox (at most 100 events, the oldest dropped) is kept in the state file across a restart.

**Certificates (blocks A and M).** The station answers `TriggerMessage` for the certificate requests, `CertificateSigned`, `InstallCertificate`, `DeleteCertificate` and `GetInstalledCertificateIds`. It keeps the certificates in the state file and the keys in the secrets file, and lists the certificates in its state (`certificates`, `pending_certificate_requests`, `pending_security_events`). On `wss` a certificate the CSMS signed becomes the client certificate (security profile 3, before `--tls-cert`), and the installed `CSMSRootCertificate`s are trusted next to `--tls-ca`. The scenario steps `request_certificate`, `certificate_status` and `ev_certificate` (terminal UI: `C`, `O`, `E` on the Station tab) and the `wait_for` condition `certificate_installed` drive it ([scenarios.md](scenarios.md#ocpp-201-scenarios)). Details: [OCPP 2.0.1 conformance](OCPP_2.0.1_CONFORMANCE.md#certificates) and [security.md](security.md#ocpp-2x-certificates).

## OCPP 2.1

`--protocol ocpp2.1` (or `OCPP_PROTOCOL`, or `protocol = "ocpp2.1"` at the top of the configuration file) runs the [2.0.1 station](#ocpp-201) on OCPP 2.1: it offers the subprotocol `ocpp2.1`, validates every frame against the 2.1 schemas, and behaves as the 2.0.1 station otherwise. A recording carries `ocpp_version` `2.1` in its header, and `version` lists `OCPP 2.1`.

**New functions:**

- **Local cost calculation (I07-I12),** off by default. With `TariffCostCtrlr.Enabled[Tariff]` and `Enabled[Cost]` set to `true`, the station accepts `SetDefaultTariff`, `GetTariffs`, `ClearTariffs`, `ChangeTransactionTariff` and the driver tariff of an `AuthorizeResponse`, names the tariff of a transaction in `transactionInfo.tariffId`, and reports `costDetails` in the `Ended` event (and in `RunningCost` events with `Enabled[RunningCost]`). Tariffs with conditions are refused. Details: [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#tariffs-and-cost).
- **Transaction limits:** `maxEnergy`, `maxTime` and `maxCost` from a `TransactionEventResponse`, or from the command `set_transaction_limit` of the station handle, are confirmed with a `LimitSet` event. A reached limit suspends charging or ends the transaction; a higher one resumes it. `maxCost` compares with the CSMS's `totalCost`, or with the local cost when the transaction has a tariff. In the terminal UI, `Transaction limit...` (`i`) sets the station-side limit; use `set_transaction_limit` in a scenario or with `kirby-ocpp ctl step`. Details: [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#station).
- **Priority charging (K21, K22) and dynamic charging profiles from the CSMS (K28):** `PriorityCharging` profiles, `UsePriorityCharging` with `NotifyPriorityCharging`, the library command `set_priority_charging`, and `Dynamic` profiles updated by `UpdateDynamicSchedule` or pulled with `PullDynamicScheduleUpdate`. Details: [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#station).
- **DER control (R04, R05):** `SetDERControl`, `GetDERControl` (with `ReportDERControl`) and `ClearDERControl` on a store of up to 24 controls kept in the state file; `NotifyDERStartStop` when a scheduled control starts and ends; and `NotifyDERAlarm` from the library command and scenario step `der_alarm` (terminal UI: `A` on the Station tab). Each EVSE reports `ACDERCtrlr.ModesSupported` (`FreqWatt,FreqDroop,LimitMaxDischarge,Gradients,EnterService`). The controls do not change the power the station draws. The snapshot lists them in `der_controls`, with the alarm in force in `der_alarm`. Details: [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#station).
- **Periodic event streams (N11.FR.03, N12-N15):** the library command and scenario step `open_event_stream` (terminal UI: `o` on the Data tab, `O` closes) creates a hardwired monitor of one device-model variable and opens a stream for it with `OpenPeriodicEventStream`. Its values go out as the SEND message `NotifyPeriodicEventStream`, buffered while the station is offline (1000 per stream at most). `close_event_stream` flushes and closes it (`ClosePeriodicEventStream`); the CSMS can list (`GetPeriodicEventStream`) and adjust (`AdjustPeriodicEventStream`) open streams. Streams are not kept in the state file. The snapshot lists them in `event_streams`. Details: [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#station).
- **Payment (C17-C25),** off by default (`PaymentCtrlr.Enabled`, `WebPaymentsCtrlr.Enabled`): a simulated payment terminal (`pay_by_card`: a `DirectPayment` token with card details, `maxCost` from `AuthorizationAmount`, incremental authorization, `NotifySettlement` at the end of the transaction or when the card is canceled), `validate_vat_number` (`VatNumberValidation`), and the URL of the dynamic QR code with a TOTP (`web_payment_url`). `NotifyWebPaymentStarted` holds an EVSE for local starts until its timeout or a remote start; a remote start with a `DirectPayment` token keeps its card details and takes the limits of the QR code URL. The three are scenario and API steps and terminal UI actions (`y`, `V`, `u` on the Transaction tab); the snapshot shows card payments, web payments, settlements waiting and the last receipt URL. Details: [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#payment).
- **V2X (Q01-Q05, Q07, Q10):** operation modes with setpoints, `Idle`, discharging of a bidirectional EV with an export register, `OperationModeChanged`, `NotifyAllowedEnergyTransfer` and `AFRRSignal` (answered `NoSignalWattCurve`). See [V2X](#v2x).
- **Battery swap (S01-S04),** off by default. `BatterySwapCtrlr.Enabled` is turned on by `set_variable` or the CSMS, and refused while a cable EV is plugged in or a transaction runs. Each EVSE is then a battery slot, `TxStartPoint` and `TxStopPoint` are fixed to `EVConnected`, and `plug`/`unplug` give way to the steps `battery_in` and `battery_out` (the operator stocks a slot) and `battery_swap` (a driver authorizes with `Authorize`, or the CSMS with `RequestBatterySwap`, returns batteries and takes charged ones: `BatterySwap` `BatteryIn`, `BatteryOut`, `BatteryOutTimeout`, `NotifyEvent` `AvailabilityState`); in the terminal UI `i`, `o` and `s` on the EVSE tab. Each battery charges in a transaction of its own (token `BatterySwapCtrlr.IdToken`, SoC meter values, suspended at `MaxSoc`), with its serial number, SoC, SoH and capacity kept in the state file; after a restart each slot with a battery starts a new transaction. The snapshot shows the batteries and the swap in progress. Details: [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#battery-swap).

**Protocol differences:**

- Every command that only 2.1 defines is handled. A CALL of a 2.1 action the station sends itself (for example `NotifySettlement`) is answered with the CALLERROR `NotSupported`; 2.0.1 answers `NotImplemented`, because it does not define the action. A name no version defines is `NotImplemented` in both.
- Values that only 2.1 has get an answer, never a CALLERROR:

  | Request | Answer |
  | --- | --- |
  | `Reset` with `type` `ImmediateAndResume` | `Rejected` with `statusInfo.reasonCode` `UnsupportedParam` while `TxCtrlr.TxResumptionTimeout` is 0 (the default); otherwise the station reboots and resumes its transactions, see [OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#station) |
  | `TriggerMessage` with `requestedMessage` `CustomTrigger` or `SignV2G20Certificate` | `NotImplemented` |

- An `idToken` may carry any `type` of at most 20 characters (2.0.1 allows the eight enumerated kinds) and up to 255 characters (2.0.1: 36). A station started with `--protocol ocpp2.0.1` still refuses both before they leave the station or reach its handlers. The 255-character limit applies to the token forms of the terminal UI, to `id_token` in scenario files and to `--id-tag`; the `type` of a scenario step may be any text.
- The terminal UI offers the 2.0.1 token kinds, plus the stop reason `ReqEnergyTransferRejected`, and shows `OCPP 2.1` where it shows the version.
- The state files are the 2.0.1 ones, with the same format version: the same id started with 2.0.1 and 2.1 shares its state. See [State persistence](#state-persistence).
- `replay` and `scenarios from-recording` take 2.1 recordings as for 2.0.1, and a fleet (`--count` above 1) works as for 2.0.1. `run`, `suite`, `scenarios` and `check` accept `--protocol ocpp2.1`; the built-in scenarios are the 2.0.1 ones run as 2.1 (see [scenarios.md](scenarios.md#running-scenarios)).

## State persistence

The station saves what must survive a restart in one JSON file per station id, and secrets (such as private keys) in a separate secrets file:

| Protocol | State file | Secrets file |
| --- | --- | --- |
| OCPP 1.6 | `<state dir>/<id>.station.json` | `<id>.station.secrets.json` |
| OCPP 2.0.1 and 2.1 | `<state dir>/<id>.station2.json` | `<id>.station2.secrets.json` |

`kirby-ocpp state` shows, locates and deletes these files:

```bash
kirby-ocpp state path --id CP-001                        # the state file of the station
kirby-ocpp state show --id CP-001                        # what it holds
kirby-ocpp state reset --id CP-001 --yes                 # delete it
kirby-ocpp state show --id CP-001 --protocol ocpp2.0.1   # the .station2 file
```

- `state show` summarizes the file; the secrets file is not read, only its presence is reported. `state reset` deletes the state of that station, after a confirmation on a terminal or with `--yes`.
- With `--protocol ocpp2.0.1` or `--protocol ocpp2.1` the three commands work on the `.station2` files; without it, on the OCPP 1.6 files.
- For a 2.x file `state show` also lists, one line each: the local authorization list (`Local list: version N, M entries`); the reservations (EVSE or `any EVSE`, id, expiry, `idToken` with its type, group, connector type, `report lost`); on 2.1 the default tariffs (`all EVSEs` or one EVSE, tariff id, currency, `valid from`); the charging profiles (EVSE, id, stack level, purpose, kind, source, transaction, validity); and, when there are any, the DER controls (id, type, `default` or `scheduled`, priority, time window, `superseded`).
- `--json` adds to `state`: `local_authorization_list` (`version`, `entries`) and the arrays `reservations`, `default_tariffs`, `charging_profiles` and `der_controls`; each item also carries the stored profile, tariff or `request` as received.
- All options, the JSON shapes and the exit codes: [configuration reference](configuration.md#kirby-ocpp-subcommands).

**Directory and file names.**

- The state directory is `--state-dir` (`KIRBY_OCPP_STATE_DIR`), else `~/.kirby-ocpp/stations` (`%USERPROFILE%` on Windows). `--no-persist` disables both loading and saving.
- Special characters in the id are percent-escaped in the file name. An id whose escaped name would exceed 100 bytes is shortened and gets a hash suffix (`...~<16 hex>.station.json`), so the name always fits the filesystem limit; this applies to both file kinds. On Windows, an id that is a reserved device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`, in any case and with any extension) gets the hash suffix too.

**Safety.**

- Files are `0600` on Unix, versioned, and written atomically (temp file plus rename, then the directory is fsynced).
- A file with a newer version than the binary supports is an error and is left alone. On 2.x such a file, or a secrets file that cannot be read, is never overwritten; the station runs without writing it.
- A corrupt file, or one that belongs to another charge point, is moved to `<file>.bak`, and the station starts clean.
- Two cases leave the file untouched and run the station without persistence, with a warning: a file that exists but cannot be read, and a file of a station id that differs from this one only by case (such ids share one file on the case-insensitive file systems of macOS and Windows). `state reset` deletes nothing in that second case.
- Response rules are never saved.

### What the OCPP 1.6 file holds

- the local authorization list and its version, and the authorization cache;
- charging profiles and writable configuration values;
- availability (including a `Scheduled` change waiting for a transaction to end), connector count, and per-connector state (status, meter, reservation, transaction);
- the offline transaction queue and the queue of `MeterValues` samples taken during a running offline transaction (at most 1000, delivered in order after reconnecting);
- a pending security profile switch (the previous profile and a failure count, used by the A05.FR.08 fallback; see [security.md](security.md));
- installed certificates (public data) and queued security events.

### What the OCPP 2.x file holds

The 2.x files have their own format version (5; files of versions 1 to 4 load and are written back as version 5, which an older build refuses). The same id used with 1.6 and 2.x keeps two independent file sets: neither protocol reads, moves aside or deletes the files of the other. 2.0.1 and 2.1 share the 2.x files (same names, same format version), so an id moves between 2.0.1 and 2.1 without losing its state. The file holds:

- availability of the station, each EVSE and each connector, and an `Inoperative` request at any of these levels that waits for a transaction to end;
- device-model values that differ from their defaults (the `BasicAuthPassword` and, on 2.1, the `WebPaymentsCtrlr.SharedSecret` go to the secrets file only);
- the network profiles the CSMS set (URLs without credentials; their passwords go to the secrets file only);
- on 2.1, card payments not settled yet, `NotifySettlement` requests not delivered yet and accepted VAT numbers;
- on 2.1, the batteries in the slots of a battery swap station, a swap whose batteries were offered and not taken, and `BatterySwap` requests the CSMS has not answered yet;
- the authorization cache (expired entries are dropped at start);
- the charging profiles, as received (not the `TxProfile`s);
- the default tariffs of each EVSE (2.1), as received;
- the DER controls (2.1), as received, with whether each is superseded and has started; each is checked again on load, and a bad one is dropped with a warning (periodic event streams are not kept);
- transactions in progress (with their tariff and accumulated cost on 2.1) and the ids of recently stopped ones;
- on 2.1, the transactions an `ImmediateAndResume` reset suspended, with their charging state before the reset, so they resume after the boot even if the process stopped during the reset;
- the energy register of each EVSE, and on OCPP 2.1 its export register (V2X);
- the queue of `TransactionEvent` messages that have not been delivered, and a boot counter.

At start every transaction that was running is ended with the stopped reason `PowerLoss` and the trigger `AbnormalCondition`. The event is queued first and sent after the `BootNotification` is accepted, and its `seqNo` continues from the stored value. Every queued event is flagged `offline`, because the process was down.

## Output levels and color

- **Levels.** `run` and `suite` print the report only. `-v, --verbose` adds the frame and log lines as they happen (what plain headless mode always prints); `-q, --quiet` leaves only errors (stderr) and the final verdict line. `--json` keeps printing events, and `--log-file` always gets the full event log. Exact output per level: [configuration reference](configuration.md#output-levels).
- **Color.** `--color auto|always|never` colors PASS green, FAIL red, and SKIP and warnings yellow in human output (not `--json`). `auto`, the default, colors only on a terminal without a non-empty `NO_COLOR`; `always` and `never` win over `NO_COLOR`. Text from the CSMS is sanitized before it is colored, so it cannot add escape sequences. The terminal UI follows the same switch without a terminal check: `--color never` or `NO_COLOR` draws it [without color](#monochrome).
- **Clock.** `--time utc|local|none` (`KIRBY_OCPP_TIME`, `[output] time`) sets the clock in front of event and frame lines in human output and in the terminal UI log: `utc` (the default, `HH:MM:SS.mmm`), `local` (this machine's time zone) or `none` (no prefix). `--json` keeps its own timestamp fields, and log copy and export keep UTC.

## Configuration file

`--config FILE` (or `KIRBY_OCPP_CONFIG`) reads a TOML file with the same settings as the flags, and `--profile NAME` (or `KIRBY_OCPP_PROFILE`) applies one of its `[profile.NAME]` variants. Flags and environment variables win over the file; the file wins over the defaults.

```toml
[connection]
url = "ws://localhost:9000/ocpp"

[fleet]
count = 5
id_template = "CP-{n:03}"

[profile.staging.connection]
url = "wss://staging.example/ocpp"
```

```bash
kirby-ocpp --config lab.toml --no-tui                      # five stations against the local CSMS
kirby-ocpp --config lab.toml --profile staging --count 1   # one station, staging URL
kirby-ocpp --config lab.toml --print-config=toml           # the merged result, as a file
```

Relative paths in the file resolve against the directory of the file. A password never goes into the file; unknown keys are errors. Format, tables, key names and profiles: [configuration.md](configuration.md#configuration-file).

## TLS

`wss://` uses rustls. Without `--tls-ca` the operating system trust store is used.

| Flag | Use |
| --- | --- |
| `--tls-ca` | A private CA |
| `--tls-cert`, `--tls-key` | Client authentication (mutual TLS) |
| `--tls-server-name` | The URL host differs from the certificate name |
| `--tls-skip-verify` | Only against local self-signed servers |

```bash
kirby-ocpp --url wss://csms.example/ocpp --tls-ca ca.pem --tls-cert cp.pem --tls-key cp.key
```

Frames that carry `AuthorizationKey` are logged with the value replaced by `***` unless you pass `--show-secrets`. Security profiles 1 to 3, Basic Auth, certificate signing and the station's certificate store: [security.md](security.md).

## Version, completions and validation

- `kirby-ocpp --version` prints one line. `kirby-ocpp version` prints the version, git commit, build date, target triple and supported protocols (`OCPP 1.6J, OCPP 2.0.1, OCPP 2.1`); `version --json` prints them as one JSON object (`protocols` holds display names, `protocol_tokens` the subprotocol tokens such as `ocpp1.6`).
- `kirby-ocpp scenarios validate FILE|DIR|NAME...` parses scenarios without connecting and without `--url`: `ok PATH (N steps)` per valid scenario, the load error with the path otherwise, exit 0 or 2. A directory is scanned as `suite` does. A file named twice is checked once, a scenario name used by two files gives a `warning:` line (exit stays 0), and `*.toml` entries that are not regular files (dangling symlinks) are skipped with a `note:` line.

### Shell completions

`kirby-ocpp completions <bash|zsh|fish|powershell|elvish>` prints the script to stdout. Install it once:

```bash
# bash (a user-level completion directory; or source it from ~/.bashrc)
kirby-ocpp completions bash > ~/.local/share/bash-completion/completions/kirby-ocpp
# zsh (any directory in $fpath, before compinit)
kirby-ocpp completions zsh > ~/.zfunc/_kirby-ocpp
# fish
kirby-ocpp completions fish > ~/.config/fish/completions/kirby-ocpp.fish
```

Restart the shell afterwards. PowerShell: add `kirby-ocpp completions powershell | Out-String | Invoke-Expression` to the profile.

## Related pages

- [scenarios.md](scenarios.md): scenario files, `run`, reports, fleet runs.
- [emulator-api.md](emulator-api.md): the local HTTP API (`--api-listen`), the web UI, the command-line client `kirby-ocpp ctl` and the MCP server `kirby-ocpp ctl mcp`.
- [ci.md](ci.md): workflows for GitHub Actions and GitLab CI.
- [configuration.md](configuration.md): every flag and environment variable.
- [security.md](security.md): security profiles, certificates, mutual TLS.
- [architecture.md](architecture.md): crate map, `StationHandle` contract, invariants.
- [OCPP_1.6J_CONFORMANCE.md](OCPP_1.6J_CONFORMANCE.md), [OCPP_2.0.1_CONFORMANCE.md](OCPP_2.0.1_CONFORMANCE.md), [OCPP_2.1_CONFORMANCE.md](OCPP_2.1_CONFORMANCE.md): protocol coverage and deviations.
