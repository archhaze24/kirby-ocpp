# Cookbook

Short recipes for common jobs: each one gives the commands to run, what you see, and a link to the reference. Commands assume both tools are on your `PATH` ([install](../README.md#install)). Most recipes run against a local central system started with `kirby-csms --listen 127.0.0.1:9000` in another terminal; replace the URL to target your own CSMS.

**Contents**

- Start: [First run](#first-run)
- Test a CSMS: [Built-in scenarios](#check-a-csms-with-the-built-in-scenarios) · [Rejected tag](#test-a-rejected-tag) · [Scripted reply](#answer-a-csms-command-with-a-scripted-reply) · [Reconnect](#lost-connection-and-reconnect) · [Record and replay](#record-a-session-turn-it-into-a-scenario-replay-it) · [Fleet](#load-test-with-a-fleet) · [Variables and loops](#variables-captures-and-loops) · [OCPP 2.0.1 and 2.1](#test-a-csms-over-ocpp-201-or-21) · [Parking bay](#start-and-end-transactions-on-the-parking-bay) · [Drive a station from a program](#drive-a-station-from-a-script-or-an-llm-client)
- Test charge point firmware: [Script the central system](#script-the-central-system) · [CSMS configuration file](#keep-a-csms-setup-in-a-configuration-file) · [Export and metrics](#export-traffic-and-scrape-metrics)
- Connections: [Debug a connection](#debug-a-connection) · [TLS and mutual TLS](#tls-and-mutual-tls)
- Setup and state: [Emulator configuration file](#keep-a-test-setup-in-a-configuration-file) · [Station state](#look-at-or-reset-a-stations-state)

## First run

See a charge point talk to a central system on your machine.

```bash
# terminal 1: the central system
kirby-csms --listen 127.0.0.1:9000

# terminal 2: a charge point
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1
```

Both open a terminal UI. The CSMS lists `CP-1` as connected, and the emulator log shows the BootNotification exchange. In either UI `?` shows the keys and `:` opens the action palette. Add `--no-tui` to either command for plain log lines.

More: [Emulator](emulator.md#quick-start), [CSMS](csms.md#quick-start).

## Check a CSMS with the built-in scenarios

Get a pass/fail verdict and a JUnit file for your CSMS without writing a scenario.

```bash
kirby-ocpp --url ws://csms.example.test/ocpp --id CP-1 \
  suite --all-builtins --junit junit.xml --report suite.json
echo $?
```

Each built-in scenario except `finish-session` (it needs a transaction left by an earlier run) runs on a fresh station, one after another. You see one line per scenario and a summary such as `suite: 8/8 scenarios passed`. The exit code is 0 only when every scenario passed, so the command can gate a CI job. `junit.xml` has one `<testsuite>` per scenario, `suite.json` the machine-readable summary. `kirby-ocpp scenarios list` describes the built-ins.

More: [Suite runs](scenarios.md#suite-runs), [Built-in scenarios](scenarios.md#built-in-scenarios), [CI](ci.md).

## Test a rejected tag

Check that a CSMS answers `Blocked` for a blocked tag. `authorize` and `start_tx` steps expect `Accepted` unless `expect` names another status.

```toml
# blocked-tag.toml
name = "blocked-tag"

[vars]
tag = "BADTAG"

[[steps]]
action = "plug"
connector = 1

[[steps]]
action = "authorize"
id_tag = "${tag}"
expect = { status = "Blocked" }
```

```bash
# kirby-csms blocks BADTAG out of the box
kirby-ocpp --url ws://127.0.0.1:9000/ocpp run --scenario blocked-tag.toml

# your CSMS, with a tag it blocks
kirby-ocpp --url ws://csms.example.test/ocpp run --scenario blocked-tag.toml --var tag=MY-BLOCKED-TAG
```

A pass prints a `PASS` line per step and `PASSED`, exit 0. A CSMS that accepts the tag fails the run with exit 1:

```text
scenario blocked-tag
  PASS  1 plug (0 ms)
  FAIL  2 authorize (2 ms): authorize: expected status Blocked, got Accepted
FAILED in 2 ms
```

- To check the StartTransaction answer, add a `start_tx` step with `id_tag` and `expect = { status = "Blocked" }`. `kirby-csms` answers `Blocked` there for `BLOCKSTART`; its other [test tokens](csms.md#test-tokens) cover `Invalid`, `ConcurrentTx` and expired tags.
- To make a running `kirby-csms` (started with `--api-listen` or `--web`) block every tag: `kirby-csms ctl rules set Authorize --payload '{"idTagInfo":{"status":"Blocked"}}'`. `kirby-csms ctl rules clear Authorize` restores the default answer.

More: [Expect](scenarios.md#expect), [Variables](scenarios.md#variables), [Rules and faults](api.md#rules-and-faults).

## Answer a CSMS command with a scripted reply

See how a CSMS reacts when the station refuses a command or fails it with a CALLERROR. A `reply` step arms the answer; the next matching command from the CSMS gets it instead of the station's own handling.

```toml
# refused-reset.toml
name = "refused-reset"

[[steps]]
action = "reply"
call = "Reset"
result = { status = "Rejected" }
must_fire = true                    # fail when the CSMS never sent the Reset

[[steps]]
action = "expect_call"
call = "Reset"
direction = "in"
timeout_ms = 60000                  # time to send a Reset from the CSMS
```

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 run --scenario refused-reset.toml
```

While the scenario waits, send a `Reset` from the CSMS. With a local `kirby-csms --listen 127.0.0.1:9000 --api-listen 127.0.0.1:9100`:

```bash
kirby-csms ctl call CP-1 Reset --payload '{"type":"Soft"}'
# {"ok":true,"outcome":"result","result":{"status":"Rejected"}}
```

The station answers `Rejected` without restarting, and the scenario prints `PASSED`. A `reply` step can also send a CALLERROR (`error`), answer several times (`times`) or answer late (`delay_ms`).

More: [reply](scenarios.md#reply), [Conformance family](scenarios.md#conformance-family) (the same step with a script that sends the commands).

## Lost connection and reconnect

Check what your CSMS does when a station drops, and that the station comes back.

The built-in `reconnect` scenario disconnects, waits until the link is down, connects again, waits for an accepted registration and sends a Heartbeat:

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp run --scenario reconnect
```

To drop the link when the CSMS sends a command, give the station a response rule that closes the WebSocket on the first `Reset`, with a short backoff:

```bash
kirby-csms --listen 127.0.0.1:9000 --api-listen 127.0.0.1:9100 --no-tui &
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --no-tui \
  --rule 'Reset=drop*1' --reconnect-initial-ms 200 --reconnect-max-ms 2000 &
kirby-csms ctl call CP-1 Reset --payload '{"type":"Soft"}'
```

The call fails with `station_not_connected` (the connection closed before a reply). The emulator log shows `response rule: Reset -> drop` and `reconnect attempt 1 in 200ms`, and `kirby-csms ctl stations` lists `CP-1` as connected again.

For the opposite case, add `--no-reconnect` or `--reconnect-max-attempts N`. When the connection is lost for good, a headless station or `run` prints `reconnect stopped (...)` with the last error and exits 1.

More: [Response rules](emulator.md#response-rules), [Connection errors](emulator.md#connection-errors), [Reconnect flags](configuration.md#reconnect).

## Record a session, turn it into a scenario, replay it

Drive a station once, then repeat the session against another CSMS: as a scenario, or as the same CALLs.

```bash
# 1. Record. Drive the station in the terminal UI and quit with q; here `run` drives it instead.
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-001 --record session.jsonl run --scenario charge-session

# 2. Turn the recording into a scenario, check it and run it elsewhere.
kirby-ocpp scenarios from-recording session.jsonl -o session.toml
kirby-ocpp scenarios validate session.toml
kirby-ocpp --url ws://csms.example.test/ocpp --id CP-001 run --scenario session.toml

# 3. Or send the recorded CALLs again, without the pauses.
kirby-ocpp --url ws://csms.example.test/ocpp --id CP-001 replay session.jsonl --no-delay --report replay.json
```

- Step 1 prints `note: recorded 18 frames and 5 commands to session.jsonl` (the numbers vary). The recording never holds an `AuthorizationKey` or a URL password.
- Step 2 writes `session.toml` with `plug`, `authorize`, `start_session` and `meter` steps. What it cannot convert is listed as warnings and comments.
- Step 3 prints one `PASS` line per CALL and `PASSED`, exit 0. The transaction id of the new StartTransaction answer replaces the recorded one in the later StopTransaction and MeterValues, so the replay works against a CSMS that hands out other ids.

More: [Recording and replay](emulator.md#recording-and-replay), [`replay` and `from-recording` flags](configuration.md#kirby-ocpp-subcommands).

## Load test with a fleet

Run many stations against one CSMS.

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id-template 'LOAD-{n:03}' --count 200 \
  --stagger-ms 20 --no-tui --log-file fleet.log
```

`--count` takes 1 to 1000. `{n:03}` is the station index padded to 3 digits (`LOAD-001` to `LOAD-200`); the template needs a placeholder when `--count` is above 1. `--stagger-ms` waits between two station starts, so the CSMS does not get 200 handshakes at once. Every log line is tagged with the station id.

To run a scenario on every station at the same time and get one verdict:

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id 'LOAD-{n:03}' --count 20 --stagger-ms 50 \
  run --scenario charge-session --junit fleet.xml -q
```

You see `fleet: 20/20 stations PASSED`, exit 0; otherwise a line such as `fleet: 19/20 stations passed, FAILED: LOAD-007` and exit 1. `--timeout` covers the whole fleet, stagger included. `run` keeps no state files unless `run --persist` is given; then each station keeps its own state file named after its id.

More: [Fleet mode](emulator.md#fleet-mode), [Fleet runs](scenarios.md#fleet-runs), [Id templates](configuration.md#id-templates).

## Variables, captures and loops

One scenario that repeats steps, reuses a value from an earlier answer and takes a value from the command line.

```toml
# loop-and-capture.toml
name = "loop-and-capture"

[vars]
vendor = "com.example"
tag = "KIRBY-OCPP-TAG"

[[steps]]
action = "data_transfer"
vendor_id = "${vendor}"
message_id = "hello-${station_id}"
capture = { first_status = "/status" }

[[steps]]
action = "repeat"
count = 3
name = "round"

  [[steps.steps]]
  action = "data_transfer"
  vendor_id = "${vendor}"
  message_id = "round-${i}"
  data = "previous status was ${first_status}"

  [[steps.steps]]
  action = "heartbeat"

[[steps]]
action = "authorize"
id_tag = "${tag}-${index}"
```

```bash
kirby-ocpp scenarios validate loop-and-capture.toml
kirby-ocpp --url ws://127.0.0.1:9000/ocpp run --scenario loop-and-capture.toml --var tag=ACME
```

- `validate` needs no connection and prints `ok loop-and-capture.toml (8 steps)`.
- The run reports flat step names: `data_transfer [1]`, `heartbeat [1]`, `data_transfer [2]`, and so on.
- `--var tag=ACME` replaces the `[vars]` value, so the tag becomes `ACME-1`. A `--var` for a name the scenario does not use is a usage error (exit 2).
- In a fleet each station gets its own `${index}` and `${station_id}`.

More: [Variables](scenarios.md#variables), [Loops](scenarios.md#loops).

## Test a CSMS over OCPP 2.0.1 or 2.1

Check that a CSMS accepts a 2.x station, then run the 2.x scenarios. `--protocol ocpp2.1` works in place of `ocpp2.0.1` in every command below.

```bash
kirby-ocpp check --url ws://localhost:9000/ocpp --id CP-1 --protocol ocpp2.0.1
kirby-ocpp --url ws://localhost:9000/ocpp --id CP-1 --protocol ocpp2.0.1 --no-tui

kirby-ocpp --protocol ocpp2.0.1 scenarios list
kirby-ocpp --url ws://localhost:9000/ocpp --protocol ocpp2.0.1 run --scenario charge-session --id-tag MY-TOKEN
kirby-ocpp --url ws://localhost:9000/ocpp --protocol ocpp2.0.1 suite --all-builtins --junit junit.xml --report suite.json
kirby-ocpp --url ws://localhost:9000/ocpp --protocol ocpp2.0.1 suite my-scenarios/ --tag smoke
```

- `check` offers the subprotocol `ocpp2.0.1`, sends a 2.0.1 BootNotification and names `ocpp_version` `2.0.1` in its report. The headless station prints the same event lines as a 1.6 one and exits 0 on SIGINT or SIGTERM.
- A built-in name resolves for the station's version, so `charge-session` is the 2.0.1 scenario here. The reports carry `ocpp_version` `2.0.1` and the JUnit class names read `ocpp2.0.1.NAME`.
- A scenario file of your own starts with `ocpp_version = "2.0.1"`; `run` then takes the protocol from the file. A `suite` that mixes 1.6 and 2.0.1 files exits 2 and names the offending file.
- To keep the choice in a configuration file, put `protocol = "ocpp2.0.1"` at its top; `--print-config=toml --protocol ocpp2.0.1` writes such a file.
- `--rule`, `--authorization-key-encoding` and `--security-profile-fallback` exist for 1.6 only and exit 2 with a 2.x protocol.

More: [Emulator: OCPP 2.0.1](emulator.md#ocpp-201), [OCPP 2.0.1 scenarios](scenarios.md#ocpp-201-scenarios).

## Start and end transactions on the parking bay

`TxCtrlr.TxStartPoint` and `TxCtrlr.TxStopPoint` are device model variables of a 2.x station; they say what starts and what ends a transaction. Each EVSE of the emulator has a simulated parking bay detector, driven by the steps `park` (an EV drives in) and `unpark` (it leaves). Set both variables to `ParkingBayOccupancy` (with the two `set_variable` steps below, or from the CSMS with SetVariables), and the detector alone starts and ends transactions, with no token or cable needed. Save as `parking.toml`:

```toml
name = "parking"
ocpp_version = "2.0.1"

[[steps]]
action = "set_variable"
component = "TxCtrlr"
variable = "TxStartPoint"
value = "ParkingBayOccupancy"

[[steps]]
action = "set_variable"
component = "TxCtrlr"
variable = "TxStopPoint"
value = "ParkingBayOccupancy"

[[steps]]
action = "park"
evse = 1

[[steps]]
action = "expect_call"
call = "TransactionEvent"
direction = "out"
match = { eventType = "Started", triggerReason = "EVDetected" }

[[steps]]
action = "unpark"
evse = 1

[[steps]]
action = "expect_call"
call = "TransactionEvent"
direction = "out"
match = { eventType = "Ended", triggerReason = "EVDeparted" }
```

```bash
kirby-ocpp --url ws://localhost:9000/ocpp --id CP-1 run --scenario parking.toml
```

- `run` prints a `PASS` line per step and `PASSED` at the end, and exits 0; the CSMS sees a `TransactionEvent` `Started` with trigger `EVDetected`, then `Ended` with `EVDeparted`.
- The variables take one value or a comma-separated list (the default stop point is `EVConnected,Authorized`); the first point reached starts the transaction, and each listed stop point ends it.
- In the terminal UI, `b` on the EVSE tab parks the EV at the selected EVSE or drives it out; the API and `kirby-ocpp ctl step` take the same `park` and `unpark` steps.

More: [OCPP 2.0.1 scenarios](scenarios.md#ocpp-201-scenarios), [OCPP 2.0.1 conformance: transactions](OCPP_2.0.1_CONFORMANCE.md#transactions).

## Drive a station from a script or an LLM client

Run single scenario steps on a live station over its HTTP API, from a shell script, another program or an MCP client.

```bash
# terminal 1: a station with the API on
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --api-listen 127.0.0.1:9200

# terminal 2
kirby-ocpp ctl step CP-1 '{"action":"plug","connector":1}'
kirby-ocpp ctl step CP-1 '{"action":"authorize","id_tag":"BADTAG"}'
echo $?
kirby-ocpp ctl steps ocpp1.6
```

Each `step` prints its report as JSON. The plug step answers `"ok":true` and exits 0. The authorize step against `kirby-csms` answers `"ok":false` with the reason `authorize: expected status Accepted, got Blocked` and exits 4: the step ran but did not pass. `ctl steps` lists every step a 1.6 station accepts, with its keys and an example.

For an LLM client, register the MCP server as a stdio server. Its tools list stations, run steps, read the log and wait for events:

```json
{"mcpServers": {"emulator": {"command": "kirby-ocpp", "args": ["ctl", "mcp", "--url", "http://127.0.0.1:9200"]}}}
```

`kirby-csms ctl` and `kirby-csms ctl mcp` do the same for a running central system: send commands, set rules and faults, read the history.

More: [Emulator HTTP API](emulator-api.md), [its MCP server](emulator-api.md#mcp-server), [CSMS command-line client](api.md#command-line-client).

## Script the central system

Drive `kirby-csms` from CI to test charge point firmware, with a script file or over HTTP.

A script waits for a station, sends commands and checks the answers:

```toml
# csms-smoke.toml
name = "csms-smoke"

[[steps]]
action = "wait_station"
station = "CP-1"
booted = true
timeout_ms = 20000

[[steps]]
name = "set heartbeat interval"
action = "call"
station = "CP-1"
call = "ChangeConfiguration"
payload = { key = "HeartbeatInterval", value = "60" }
expect_status = "Accepted"

[[steps]]
name = "the value was stored"
action = "call"
station = "CP-1"
call = "GetConfiguration"
payload = { key = ["HeartbeatInterval"] }
expect_payload = { configurationKey = [{ key = "HeartbeatInterval", value = "60" }] }
```

```bash
kirby-csms --listen 127.0.0.1:9000 --script csms-smoke.toml --junit csms-junit.xml --report csms-report.json --timeout 60 &
# start your firmware (or kirby-ocpp --id CP-1 --no-tui) pointing at ws://127.0.0.1:9000/ocpp
wait $!
echo $?
```

The server prints one `PASS` or `FAIL` line per step and exits when the script ends: 0 when every step passed, 1 otherwise.

For a long-running server, turn on the HTTP API and use `curl`:

```bash
kirby-csms --listen 127.0.0.1:9000 --api-listen 127.0.0.1:9100 --no-tui &

curl -s 127.0.0.1:9100/v1/stations
curl -s -X POST 127.0.0.1:9100/v1/stations/CP-1/calls \
  -d '{"action":"ChangeConfiguration","payload":{"key":"HeartbeatInterval","value":"60"}}'
curl -sN '127.0.0.1:9100/v1/events?station=CP-1'
```

- The first call lists the stations (`id`, `connected`, `connectors`, ...).
- The second answers `{"ok":true,"outcome":"result","result":{"status":"Accepted"}}`.
- The last one streams server-sent events (`connected`, `frame`, `state`, ...) until you stop it.

A non-loopback `--api-listen` address needs a token and TLS ([TLS](api.md#tls)).

More: [CSMS scripts](scenarios.md#csms-scripts), [HTTP API](api.md).

## Keep a CSMS setup in a configuration file

A server with a keyed station, a blocking rule and a fault, in one file. Secrets stay in separate files; the configuration only names them.

```bash
mkdir -p csms/secrets && cd csms
printf 'cp-001-key-0123456789\n' > secrets/cp-001.key && chmod 600 secrets/cp-001.key
cat > csms.toml <<'EOF'
[listener]
listen = "127.0.0.1:9000"

[security]
security_profile = 1

[output]
no_tui = true

[[station]]
id = "CP-001"
auth_key_file = "secrets/cp-001.key"

[[rule]]
action = "Authorize"
behavior = "respond"
payload = '{"idTagInfo":{"status":"Blocked"}}'

[[rule]]
action = "Heartbeat"
behavior = "call_error"
times = 2

[profile.fast.behavior]
heartbeat_interval = 5
EOF
kirby-csms --config csms.toml --profile fast --check-config   # OK: configuration is valid (..., profile fast)
kirby-csms --config csms.toml --profile fast --print-config=toml
kirby-csms --config csms.toml --profile fast
```

- `--check-config` prints one `OK:` line and exits 0 without opening the port.
- `--print-config=toml` prints the merged file, with absolute paths and no secrets.
- The last command serves on `127.0.0.1:9000`. A station that sends the key connects (`kirby-ocpp --url ws://CP-001:cp-001-key-0123456789@127.0.0.1:9000/ocpp --id CP-001`); its first two `Heartbeat` calls get a CALLERROR and every `Authorize` is answered `Blocked`.
- An inline `default_auth_key = "..."` or `api_token = "..."` in the file exits 2 and names the key and its `*_file` alternative.

More: [kirby-csms configuration file](configuration.md#kirby-csms-configuration-file).

## Export traffic and scrape metrics

Keep a CSV of what a station did, read only new frames on each poll, and watch a running `kirby-csms` from Prometheus.

```bash
kirby-csms --listen 127.0.0.1:9000 --api-listen 127.0.0.1:9100 --no-tui &

# Everything the server holds for CP-1 as CSV, or only the BootNotification exchange.
curl -s '127.0.0.1:9100/v1/stations/CP-1/history?format=csv' > cp-1.csv
curl -s '127.0.0.1:9100/v1/stations/CP-1/history?format=ndjson&action=BootNotification'

# Transactions of all stations.
curl -s '127.0.0.1:9100/v1/transactions?state=stopped&format=csv' > transactions.csv

# Read new frames only: keep the cursor between runs.
cursor=$(curl -s '127.0.0.1:9100/v1/stations/CP-1/history?limit=0' | jq -r .next_cursor)
curl -s "127.0.0.1:9100/v1/stations/CP-1/history?since=$cursor"
```

- `next_cursor` is the position to continue from; a poll that finds nothing returns the same cursor. `gap` is `true` when the server dropped frames after the cursor.
- A client that follows `/v1/events` keeps the `id:` of the last event and reconnects with `Last-Event-ID` (a browser `EventSource` does that by itself); on `event: resync` it reads the state again.
- `kirby-csms ctl export history CP-1 --as csv --output history.csv` writes the same CSV without `curl`.

Scrape the metrics with this job in `prometheus.yml` (drop `authorization` when no token is set):

```yaml
scrape_configs:
  - job_name: kirby-csms
    metrics_path: /v1/metrics
    scrape_interval: 15s
    authorization:
      credentials_file: /etc/prometheus/kirby-csms.token
    static_configs:
      - targets: ["127.0.0.1:9100"]
```

Useful first panels: `kirby_csms_stations_connected`, `rate(kirby_csms_calls_received_total[5m])` by `action`, and `kirby_csms_history_frames_dropped_total`.

More: [History, export and metrics](api.md#history-export-and-metrics).

## Debug a connection

Find out why a charge point does not connect to a CSMS, and which side to fix.

```bash
kirby-ocpp check --url wss://csms.example/ocpp --id CP-1
```

The check walks the connection step by step. The first `FAIL` line is the problem, and the `hint:` under it names the flag or setting to change:

| Failing step | Cause and fix |
| --- | --- |
| `dns` | The name does not resolve from this machine |
| `tcp` | Nothing listens on the port (`connection refused`), or a firewall drops the packets (`timed out`) |
| `tls` | `UnknownIssuer`: add the CA with `--tls-ca ca.pem`. `NotValidForName`: set `--tls-server-name`. The line shows the subject, issuer and expiry the server presented, and warns when the certificate expires within 14 days. `--tls-skip-verify` gets past a self-signed test server |
| `websocket` | 401 or 403: the credentials (`user:password@` in the URL, the `AuthorizationKey` as the password) or the registration of the id are wrong. 404: the path is wrong; the id is appended as the last path segment. A server that selects another subprotocol is named in the line: set `--ws-subprotocol` |
| `boot` | `Rejected` (fails) or `Pending` (warns): the CSMS does not accept the station yet; register the id, vendor and model there |

For a script, `--json` prints one object, and the exit code is 0 or 1:

```bash
kirby-ocpp check --url wss://csms.example/ocpp --id CP-1 --json | jq -r '.steps[] | select(.status == "failed") | "\(.name): \(.detail)"'
```

More: [Connection check](emulator.md#connection-check), [`check` flags and JSON](configuration.md#kirby-ocpp-subcommands), [Connection errors](emulator.md#connection-errors).

## TLS and mutual TLS

Connect a station to a CSMS over `wss://`, with a client certificate (security profile 3).

Create a test CA, a server certificate for `localhost` and a client certificate with the common name `CP-1` with the `openssl` commands in [Security](security.md#tls-and-mtls-how-to). Then:

```bash
kirby-csms --listen 127.0.0.1:9000 --security-profile 3 \
  --tls-cert server.pem --tls-key server.key --tls-client-ca ca.pem
kirby-ocpp --url wss://localhost:9000/ocpp --id CP-1 --tls-ca ca.pem \
  --tls-cert cp1.pem --tls-key cp1.key
```

The CSMS prints `connected ... (ocpp1.6, profile 3)`; the certificate's CN must equal the station id. Without `--tls-cert` and `--tls-key` the handshake fails with `received fatal alert: CertificateRequired`. Server-only TLS and Basic Auth (profiles 1 and 2) are on the same page.

More: [Security](security.md), [TLS flags](configuration.md#tls).

## Keep a test setup in a configuration file

Describe the stations of a test setup in one file, with a variant for a single station.

```toml
# lab.toml
[connection]
url = "ws://127.0.0.1:9000/ocpp"

[identity]
id = "LAB-{n:02}"

[fleet]
count = 3
stagger_ms = 50

[output]
no_tui = true

[profile.single.identity]
id = "LAB-01"

[profile.single.fleet]
count = 1
```

```bash
kirby-ocpp --config lab.toml run --scenario charge-session -q                  # fleet: 3/3 stations PASSED
kirby-ocpp --config lab.toml --profile single run --scenario charge-session -q # PASSED in N ms
kirby-ocpp --config lab.toml --count 2 run --scenario charge-session -q        # the flag wins: fleet: 2/2 stations PASSED
kirby-ocpp --config lab.toml --profile single --print-config=toml              # the merged configuration, as a file
```

The last command exits 0 without connecting. Unknown keys, wrong types and a password in the URL exit 2 and name the file and the key; put a URL password in `OCPP_URL` instead.

More: [Configuration file](configuration.md#configuration-file).

## Look at or reset a station's state

See what a station remembers between runs, or start it from scratch.

```bash
kirby-ocpp state path --id CP-1          # where the file is
kirby-ocpp state show --id CP-1          # connectors, transactions, local list, configuration keys
kirby-ocpp state reset --id CP-1 --yes   # delete the state of CP-1 only
```

The secrets file next to the state file is never read or shown; `state show` only says whether it exists.

More: [State persistence](emulator.md#state-persistence), [`state` flags](configuration.md#kirby-ocpp-subcommands).
