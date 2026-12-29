# Configuration reference

Every flag, environment variable, configuration file key and exit code of `kirby-ocpp` and `kirby-csms`, for looking up one setting. The task guides are [Emulator](emulator.md), [CSMS](csms.md) and [Cookbook](cookbook.md). The tables match `--help` of the same version; if they disagree, `--help` is right and this page has a bug (see [Development](development.md#keeping-docs-in-step-with-code)).

**Contents:** [Find a setting](#find-a-setting) · [Precedence and booleans](#precedence-and-booleans) · [kirby-ocpp](#kirby-ocpp) · [kirby-ocpp subcommands](#kirby-ocpp-subcommands) · [Configuration file](#configuration-file) · [Id templates](#id-templates) · [Response rules](#response-rules---rule) · [State directory](#state-directory-and-files) · [kirby-csms](#kirby-csms) · [kirby-csms configuration file](#kirby-csms-configuration-file) · [kirby-csms ctl](#kirby-csms-ctl) · [kirby-ocpp ctl](#kirby-ocpp-ctl) · [Exit codes](#exit-codes)

## Find a setting

| Task | Settings |
| --- | --- |
| Connect the emulator to a CSMS | `--url`, `--id`, `--protocol`: [Connection](#connection), [Identity](#identity) |
| Connect over TLS or mutual TLS | `--tls-ca`, `--tls-cert`, `--tls-key`: [TLS](#tls) |
| Run many stations in one process | `--count`, `--id-template`: [Fleet](#fleet), [Id templates](#id-templates) |
| Simulate an EV battery or ISO 15118 | `--ev-battery-wh` and the other `--ev-*` flags: [EV](#ev) |
| Make the station answer wrongly on purpose | `--rule`: [Response rules](#response-rules---rule) |
| Get JSON output, logs or a recording | `--json`, `--log-file`, `--record`: [Output](#output) |
| Run scenarios in CI | `run`, `suite`, `--report`, `--junit`: [run](#run), [suite](#suite), [Report files](#report-files) |
| Drive a running tool from a script or an LLM client | `--api-listen`, `--web`, `ctl`: [API](#api), [kirby-ocpp ctl](#kirby-ocpp-ctl), [kirby-csms ctl](#kirby-csms-ctl) |
| Keep a setup in a versioned file | `--config`, `--profile`: [Configuration file](#configuration-file), [kirby-csms configuration file](#kirby-csms-configuration-file) |
| Start the CSMS with TLS and Basic Auth | `--tls-cert`, `--security-profile`, `--auth-keys-file`: [Listener and security](#listener-and-security) |
| Run a CSMS script or replay | `--script`, `--replay`: [Script and replay](#script-and-replay) |
| Read an exit code | [Exit codes](#exit-codes) |

## Precedence and booleans

* Order: command-line flag, then environment variable, then [configuration file](#configuration-file) (`--config`), then built-in default. Both binaries use `clap` with `env =`.
* Boolean values (variables, and flags that take `<BOOL>`) accept `true/false/t/f/yes/no/y/n/on/off/1/0`, case-insensitive. Anything else is a usage error (exit 2). An empty variable counts as unset.
* Pure switches (`--no-persist`, `--tls-skip-verify`, `--show-secrets`, `--json`, `--no-tui`, ...) are set by the flag or by a true value in their variable.
* Numeric options reject out-of-range values with exit 2 (ranges below). Text options reject empty values.

## kirby-ocpp

`kirby-ocpp [OPTIONS] [COMMAND]`. Without a subcommand it opens the terminal UI, or runs headless with `--no-tui`, `--json` or no terminal. `--url` (or `OCPP_URL`) is the only required value for a real connection; without it the error shows an example and names `kirby-csms --listen 127.0.0.1:9000` as a local peer.

The sections below follow the help headings of `kirby-ocpp --help`: Connection, Identity, Station, EV, Fleet, Reconnect, TLS, Faults, Output, API and Configuration. Every heading except Configuration is also a table of the [configuration file](#configuration-file).

Station options are accepted before or after a subcommand. `run --help`, `replay --help`, `suite --help` and `check --help` list them; the help of `version`, `completions` and `scenarios` omits them (they are still accepted there and ignored), `version --help` shows only `--json`, and `state --help` shows only `--id`, `--state-dir` and `--json`. The [API](#api) flags go before a subcommand name and no subcommand help lists them.

Flags marked **1.6 only** (`--rule`, `--authorization-key-encoding`, `--security-profile-fallback`) exit 2 with an error that names the flag when the station speaks 2.0.1 or 2.1, also when `run` takes the version from the scenario file.

### Connection

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `-u, --url <URL>` | `OCPP_URL` | none (required) | CSMS WebSocket URL, `ws://` or `wss://`, such as `ws://localhost:9000/ocpp`. The station id is appended as the last path segment unless the URL already ends with it |
| `--bootstrap-basic-auth` | `OCPP_BOOTSTRAP_BASIC_AUTH` | off | Use the URL password as the initial password for a [disposable OCPP 2.x station](security.md#changing-a-test-password). Requires a loopback IP, the station ID as username and persistence off. Use `--no-persist` in station mode, `run` without `--persist` or `suite --jobs 1`. Excludes fleets and `--show-secrets` |
| `--protocol <PROTOCOL>` | `OCPP_PROTOCOL` | `ocpp1.6` | OCPP version the station speaks: `ocpp1.6`, `ocpp2.0.1` or `ocpp2.1`; the spellings of a scenario's `ocpp_version` (`1.6`, `2.0.1`, `2.1`) work too. It sets the default of `--ws-subprotocol`, the limits on this page and which flags apply ([Emulator](emulator.md#ocpp-201)). `ocpp2.1` runs the 2.0.1 station on OCPP 2.1 with the same limits, flags and state files ([Emulator](emulator.md#ocpp-21)). When neither the flag, the variable nor the configuration file sets it, `run` with a scenario file that declares `ocpp_version` speaks that version |
| `--ws-subprotocol <PROTOCOL>` | `OCPP_WS_SUBPROTOCOL` | the token of `--protocol` | WebSocket subprotocol to offer (RFC 6455 token characters only). Another value is offered as given and prints `note: offering NAME while behaving as PROTOCOL` on stderr; the messages still follow `--protocol` |
| `--ws-ping <SECONDS>` | `OCPP_WS_PING_INTERVAL` | `30` | WebSocket ping interval; `0` disables pings |
| `--call-timeout-ms <MILLISECONDS>` | `OCPP_CALL_TIMEOUT_MS` | `30000` | CALL response timeout, 1 to 86400000 |

### Identity

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `-i, --id <ID>` | `OCPP_CHARGE_POINT_ID` | `CP-001` | Station id: non-empty, not `.` or `..`, no control or invisible characters such as newlines, zero-width spaces or bidirectional marks (otherwise exit 2). With `--count` above 1 it is the id template unless `--id-template` is given |
| `--vendor <VENDOR>` | `OCPP_VENDOR` | `archhaze24` | BootNotification vendor: at most 20 characters, 50 with `ocpp2.0.1` and `ocpp2.1` (longer exits 2) |
| `--model <MODEL>` | `OCPP_MODEL` | `kirby-ocpp` | BootNotification model: at most 20 characters (longer exits 2) |
| `--serial <SERIAL>` | `OCPP_SERIAL` | none | BootNotification serial number: at most 25 characters, the schema limit (longer exits 2) |
| `--firmware-version <VERSION>` | `OCPP_FIRMWARE_VERSION` | none | BootNotification firmware version: at most 50 characters, the schema limit (longer exits 2) |

### Station

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `-c, --connector <ID>` | | `1` | Initial connector id, at least 1 |
| `--connectors <COUNT>` | | `1` | Number of connectors, at least 1; raised to `--connector` if smaller. With `ocpp2.0.1` and `ocpp2.1` it is the number of EVSEs, each with one connector, at most 64 |
| `--station-profile <PROFILE>` | `OCPP_STATION_PROFILE` | `full` | OCPP 2.x. Use `basic` to test a station that accepts charging limits in amperes only and requires an EVSE for each reservation. Each `GetVariables` request can read up to four items. This profile omits SummaryInventory, the Problem report criterion, the SignCombinedCertificate trigger and, on 2.1, the extra profile purposes and transaction resumption settings. |
| `--detachable-cable` | `OCPP_DETACHABLE_CABLE` | off | OCPP 2.x only. Give each EVSE a Type 2 socket (`sType2`) with a plug lock. The default is an attached cable (`cType2`). Use `unplug` at the EV and `unplug_station` at the socket. |
| `--evse-reset` | `OCPP_EVSE_RESET` | off | OCPP 2.x only. Set `EVSE.AllowReset` to true so a CSMS can reset one EVSE while the station stays online. |
| `--heartbeat <SECONDS>` | | `30` | Fallback heartbeat interval, at least 1; the interval of the BootNotification answer wins |
| `--nominal-power-w <WATTS>` | | `7200` | Nominal charging power per connector, at least 1; charging profiles can only lower it |
| `--voltage-v <VOLTS>` | | `230` | Voltage per phase, at least 1; used for A to W conversion and the `Voltage` reading |
| `--phases <COUNT>` | | `1` | Number of phases, 1 to 3 |
| `--no-persist` | `KIRBY_OCPP_NO_PERSIST` | off | Do not load or save station state. `run` and `suite` never persist unless `run --persist` is given |
| `--state-dir <PATH>` | `KIRBY_OCPP_STATE_DIR` | `~/.kirby-ocpp/stations` (`%USERPROFILE%` on Windows) | Directory for persisted state, see [State directory](#state-directory-and-files) |

### EV

Every flag here except `--ev-battery-wh` needs `--ev-battery-wh`. Model: [EV battery model](emulator.md#ev-battery-model).

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--ev-battery-wh <WH>` | | off | Simulate an EV battery of this capacity on every connector, at least 1000 |
| `--ev-soc <PERCENT>` | | `20` | SoC at the start of each transaction, 0 to 100 |
| `--ev-target-soc <PERCENT>` | | `100` | SoC at which the EV stops charging, 1 to 100 and above `--ev-soc` (otherwise exit 2) |
| `--ev-max-power-w <WATTS>` | | `--nominal-power-w` | Most power the EV accepts, at least 1 |
| `--ev-iso15118 <VERSION>` | | `none` | ISO 15118 version of the EV on OCPP 2.x: `none`, `2` or `20`. With `2` or `20` the EV sends its charging needs while `ISO15118Ctrlr.Enabled` is `true`, see [ISO 15118 charging needs](emulator.md#iso-15118-charging-needs) |
| `--ev-control-mode <MODE>` | | `scheduled` | ISO 15118-20 control mode the EV asks for (OCPP 2.1): `scheduled` or `dynamic` |
| `--ev-departure-s <SECONDS>` | | none | Seconds from the charging needs to the departure the ISO 15118 EV announces, at least 1 |
| `--ev-max-discharge-w <WATTS>` | | none | Most power the EV can give back, at least 1; makes the ISO 15118-20 EV bidirectional |
| `--ev-min-soc <PERCENT>` | | `0` | Lowest SoC the EV accepts, 0 to 100 and at most `--ev-soc` (otherwise exit 2) |

### Fleet

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--count <COUNT>` | `OCPP_COUNT` | `1` | Number of stations in one process, 1 to 1000; above 1 the id needs a placeholder |
| `--id-template <TEMPLATE>` | `OCPP_ID_TEMPLATE` | the `--id` value | Id template, see [Id templates](#id-templates) |
| `--first-index <INDEX>` | `OCPP_FIRST_INDEX` | `1` | Index of the first station (the value `{n}` gets) |
| `--stagger-ms <MILLISECONDS>` | `OCPP_STAGGER_MS` | `0` | Delay between starting two stations |

### Reconnect

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--reconnect <BOOL>` | `OCPP_RECONNECT` | `true` | Reconnect automatically after an unexpected disconnect; BOOL as in [Precedence and booleans](#precedence-and-booleans) |
| `--no-reconnect` | | | Turn reconnect off; wins over `--reconnect` and `OCPP_RECONNECT` |
| `--reconnect-initial-ms <MILLISECONDS>` | `OCPP_RECONNECT_INITIAL_MS` | `1000` | Initial backoff. Exit 2 when reconnect is on, attempts are unlimited and the smaller of this and `--reconnect-max-ms` is `0` |
| `--reconnect-max-ms <MILLISECONDS>` | `OCPP_RECONNECT_MAX_MS` | `30000` | Maximum backoff (the `0` rule of `--reconnect-initial-ms` applies) |
| `--reconnect-max-attempts <ATTEMPTS>` | `OCPP_RECONNECT_MAX_ATTEMPTS` | `0` | Maximum attempts; `0` is unlimited |

On OCPP 2.x, `OCPPCommCtrlr.RetryBackOffWaitMinimum` sets the initial delay in seconds. The reported default rounds the CLI delay up to a whole second, with a minimum of one. The station uses the original millisecond delay until the first write. `RetryBackOffRandomRange` adds up to that many seconds of jitter (default 0). `RetryBackOffRepeatTimes` limits the number of doublings (default 5 with the standard delays). The last delay repeats until the next successful connection. `--reconnect-max-ms` still caps the total delay.

### TLS

Profiles and certificates are explained in [Security](security.md).

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--tls-ca <PATH>` | `OCPP_TLS_CA_FILE` | system roots | CA bundle (PEM) for `wss://`; a file that cannot be read exits 2 at startup |
| `--tls-cert <PATH>` | `OCPP_TLS_CERT_FILE` | none | Client certificate for mutual TLS; needs `--tls-key`. One without the other, or a file that cannot be read, exits 2 |
| `--tls-key <PATH>` | `OCPP_TLS_KEY_FILE` | none | Client private key for mutual TLS; needs `--tls-cert`, same rules |
| `--tls-server-name <NAME>` | `OCPP_TLS_SERVER_NAME` | URL host | Name for SNI and certificate verification |
| `--tls-skip-verify` | `OCPP_TLS_SKIP_VERIFY` | off | Disable certificate verification (local or self-signed testing only) |
| `--additional-root-certificate-check` | `OCPP_ADDITIONAL_ROOT_CERTIFICATE_CHECK` | off | Value of the read-only `AdditionalRootCertificateCheck` key (1.6) or `SecurityCtrlr` variable (2.x): a new CSMS root must be signed by the installed one |
| `--security-profile-fallback <BOOL>` | `OCPP_SECURITY_PROFILE_FALLBACK` | `true` | **1.6 only.** Go back to the previous `SecurityProfile` after 3 connection failures that the newly set profile causes (HTTP 401/403, or a TLS alert that rejects the client certificate) before it ever connected (`A05.FR.08`); see [Security](security.md#emulator-side) |
| `--authorization-key-encoding <ENCODING>` | `OCPP_AUTHORIZATION_KEY_ENCODING` | `literal` | **1.6 only.** How the `AuthorizationKey` becomes the Basic Auth password: `literal` sends the key text; `hex` sends the bytes of the hexadecimal key as OCPP-J 1.6 section 6.2.2 defines and makes the key accept only hex digits. Never applies to a password in the URL; see [Security](security.md#basic-auth-and-authorizationkey) |

### Faults

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--rule <ACTION=BEHAVIOR>` | `KIRBY_OCPP_RULES` | none | **1.6 only.** Response rule, repeatable; in the variable separate rules with `;`. See [Response rules](#response-rules---rule) |

### Output

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--show-secrets` | `OCPP_SHOW_SECRETS` | off | Show `AuthorizationKey` values in frame logs; by default they are replaced by `***` |
| `--print-config[=<FORMAT>]` | | | Print the effective configuration and exit without connecting. `FORMAT` is `json` (also without a value) or `toml`, and the value needs `=`. JSON with `--count` above 1 prints `{"fleet": {...}, "config": {...}}`, `config` being the first station. `toml` prints a file that is valid input for `--config`, see [`--print-config=toml`](#--print-configtoml). Secrets are never printed |
| `--no-tui` | | | Never start the terminal UI; log to stdout (automatic when stdout is not a terminal) |
| `--json` | | | One JSON object per line (events and the `run` report); never opens the UI and is never colored |
| `--log-file <PATH>` | | none | Also append the event log to this file, also with the UI. A new file is created `0600` on unix (frames hold idTags); an existing file keeps its mode. A helper thread writes it; lines that cannot be written in time are dropped and a `note` line reports the count |
| `--record <PATH>` | | none | Record the session to a JSON-lines file, see below |
| `--record-overwrite` | | off | Replace the `--record` file when it exists; needs `--record`. The old file is kept until the new recording is finished, and when the run records nothing |
| `-v, --verbose` | | off | `run` and `suite` also print the event and frame lines (see [Output levels](#output-levels)); excludes `--quiet` |
| `-q, --quiet` | | off | `run` and `suite` print only errors and the final verdict line |
| `--color <WHEN>` | | `auto` | Color PASS (green), FAIL and ERROR (red), SKIP and warnings (yellow) in human output: `auto` (only when stdout is a terminal and `NO_COLOR` is unset or empty), `always` or `never`. An explicit `always` or `never` wins over `NO_COLOR`. The terminal UI follows the same choice without a terminal check: `never` (or a non-empty `NO_COLOR`) draws it with reverse video, bold and text markers instead of color |
| `--time <ZONE>` | `KIRBY_OCPP_TIME` | `utc` | Clock in front of event and frame lines in the terminal UI log and in human output: `utc` (`HH:MM:SS.mmm`), `local` (this machine's time zone) or `none`. `--json` timestamps, log copy and export are unchanged |
| `--licenses` | | | Print third-party license notices and exit |
| `-V, --version`, `-h, --help` | | | `--version` prints one line; `kirby-ocpp version` prints the build details |

`--record <PATH>` records every frame and every command given to the station. `AuthorizationKey` values and URL passwords are replaced by `***`, also with `--show-secrets`.

* Works in the terminal UI, headless, with `run` and with `replay`; `suite`, `check` and a fleet (`--count` above 1) exit 2. Not a configuration file key.
* A new file is created `0600` on unix. An existing file is an error (exit 2) unless `--record-overwrite` is given; a symlink is always refused.
* The file may not be the `--log-file`, the `--config` file, a TLS file, the scenario or recording that is run, or a `--report`/`--junit` file, also through a hard link or symlink.
* A recording that lost data (writer queue full, write error, 64 MiB size limit) ends with an `incomplete` reason and the command exits 1, unless the run already had another failure code. A run that recorded nothing leaves no file.
* Format and use: [Emulator](emulator.md#recording-and-replay).

### Output levels

What `run` and `suite` write to stdout (errors always go to stderr):

| Level | `run` | `suite` |
| --- | --- | --- |
| default | The report: `scenario NAME`, one `PASS`/`FAIL`/`SKIP` line per step, `PASSED in N ms` or `FAILED in N ms` (a fleet: one tagged report per station and the aggregate line) | One `PASS`/`FAIL`/`ERROR`/`SKIP` line per scenario and the summary line |
| `-v, --verbose` | The event lines (frames and log) as they happen, then the report | The event lines of every scenario between the result lines |
| `-q, --quiet` | Only the verdict line `PASSED in N ms`/`FAILED in N ms` (a fleet: only the aggregate line) | Only the summary line |
| `--json` | Event lines and the report as JSON lines | Event lines, one report per scenario and the suite summary |
| `--json -q` | The report only | The suite summary and the reports, no events |

At every level, `run` and `suite` also print the prompt of a `manual_action` step when it starts to wait (`ACTION NAME [STATION]: ...`, with `--json` a `"type":"manual_action"` line), because the run waits for the operator; see [Scenarios](scenarios.md#manual_action).

Plain headless mode (no subcommand) prints every event at any level. `--log-file` always receives the full event log.

### API

The local HTTP control API of the emulator, off by default: [Emulator HTTP API](emulator-api.md). With `--web` the [web UI](emulator-api.md#web-ui) runs on the same listener. It works with the terminal UI, headless and fleet runs. With `run`, `replay`, `suite`, `check` or `state` these settings (also from the environment or a configuration file) exit 2 with `--api-listen is not available with <subcommand>` (`--web is not available with <subcommand>` when `--web` is given without `--api-listen`).

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--api-listen <ADDR>` | `OCPP_API_LISTEN` | off | API address as `HOST:PORT` with an IP address (`127.0.0.1:9200`, `[::1]:9200`); port `0` picks a free port. Bound before the station starts: a busy address exits 1 naming `--api-listen`. Prints `api listening on URL` (with `--json` the event `{"type":"api_listening","url":"..."}`). A non-loopback address needs a token and `--api-tls-cert` (exit 2 otherwise) |
| `--web` | `OCPP_WEB` | off | Serve the web UI on the API listener (key `web` in `[api]`). Without `--api-listen` the API listens on `127.0.0.1:9200`; a busy address is a startup error (exit 1) that names `--api-listen`. Prints `web UI on URL` after the `api listening` line (with `--json` the event `{"type":"web_ui","url":"..."}`) |
| `--api-token <TOKEN>` | `OCPP_API_TOKEN` | none | Bearer token the API requires: visible ASCII without spaces. The flag value is visible in `ps`; prefer the variable or `--api-token-file`. Needs `--api-listen` or `--web`; excludes `--api-token-file` |
| `--api-token-file <FILE>` | `OCPP_API_TOKEN_FILE` | none | File holding the token: read once, trailing newline dropped, not empty, valid UTF-8, at most 64 KiB; a warning on unix when group or world readable. Needs `--api-listen` or `--web` |
| `--api-tls-cert <FILE>` | `OCPP_API_TLS_CERT` | none | Server certificate chain (PEM) that makes the API serve HTTPS; needs `--api-tls-key` and `--api-listen` or `--web` |
| `--api-tls-key <FILE>` | `OCPP_API_TLS_KEY` | none | Private key (PEM) of `--api-tls-cert`; needs `--api-tls-cert` |
| `--api-tls-client-ca <FILE>` | `OCPP_API_TLS_CLIENT_CA` | none | CA certificate(s) that every API client certificate must chain to (mutual TLS); needs `--api-tls-cert` |

### Configuration

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--config <FILE>` | `KIRBY_OCPP_CONFIG` | none | Read settings from a TOML [configuration file](#configuration-file). Flags and environment variables win over the file; the file wins over defaults |
| `--profile <NAME>` | `KIRBY_OCPP_PROFILE` | none | Apply the `[profile.NAME]` tables of the configuration file over its top-level values; needs `--config` |

## kirby-ocpp subcommands

| Command | What it does | Needs `--url` |
| --- | --- | --- |
| [`run`](#run) | Run one scenario and print a report | yes |
| [`replay`](#replay) | Send the CALLs of a recording again | yes |
| [`suite`](#suite) | Run many scenarios, each on a fresh station | yes |
| [`check`](#check) | Test the way to the CSMS step by step | yes |
| [`state`](#state) | Locate, show or delete persisted station state | no |
| [`scenarios`](#scenarios) | List, show, validate and convert scenarios | no |
| [`version`, `completions`](#version-and-completions) | Build details, shell completion | no |

None of the subcommand flags below is a configuration file key. The exit codes of each subcommand are in [Exit codes](#exit-codes).

### run

`kirby-ocpp run --scenario <FILE|NAME>` connects, waits for an accepted BootNotification (any answer for a scenario with `wait_boot = "answered"`), runs the scenario and prints the report. It accepts every station option.

* The scenario must be written for the version of the station. With `--protocol ocpp2.0.1` or `ocpp2.1` a 1.6 file exits 2 with `scenario NAME is for OCPP 1.6; this station speaks ocpp2.0.1 (start it with --protocol ocpp1.6)` (or `ocpp2.1`), and so does a file of the other 2.x version. Without a chosen protocol, `run` takes the version from the file's `ocpp_version` (see `--protocol`).
* A `run` is ephemeral: it neither reads nor writes a state file, so a scenario starts from a clean station every time. `--state-dir` has no effect without `--persist`; `run` prints a note when the flag is typed, not for `KIRBY_OCPP_STATE_DIR` or a configuration file.

| Flag | Default | Meaning |
| --- | --- | --- |
| `--scenario <FILE\|NAME>` | required | Built-in scenario name or a TOML file |
| `--report <PATH>` | none | Write the report as JSON. A fleet writes one file per station: `out.CP-001.json` (characters of the id other than letters, digits, `-`, `_` become `_`). See [Report files](#report-files) |
| `--junit <PATH>` | none | Write a JUnit XML report; one file, one test suite per station in a fleet |
| `--persist` | off | Read and write the station state file like a plain station; excludes `--no-persist` (exit 2) |
| `--timeout <SECONDS>` | `60` | Fail after this long, connecting included; 1 to 86400. Paused while a `manual_action` step waits for the operator (a single station, no `--on-manual-action`). A fleet: covers the whole fleet, stagger included |
| `--id-tag <IDTAG>` | none | Replace the `idTag` of the scenario's `authorize`, `start_tx` and `stop_tx` steps (non-empty) |
| `--var <NAME=VALUE>` | none | Set a scenario variable, repeatable; overrides `[vars]`; `true`/`false`/numbers keep their type; `station_id` and `index` are built in and cannot be set. See [Scenarios](scenarios.md#variables) |
| `--on-manual-action <COMMAND>` | none | Run this shell command (`sh -c`, on Windows `cmd /C`) for every `manual_action` step instead of waiting for an operator; it should make the central system send the command. A single station only (a fleet exits 2). See [Scenarios](scenarios.md#unattended-manual-actions) |

### replay

`kirby-ocpp replay <FILE>` sends the CALLs that the emulator originated in a recorded session to the CSMS again, as a `run` of a generated scenario. It connects, waits for an accepted BootNotification and prints the same report (`schema`, `status`, steps; `source` is the recording). It accepts every station option; the station id is `--id`, not the recorded one, and the station is ephemeral as in `run`.

* A recording replays only on a station of its own OCPP version (1.6, 2.0.1 or 2.1, from the recording's header). A mismatch exits 2 before connecting: `the recording is OCPP 2.0.1; this station speaks ocpp1.6 (start it with --protocol ocpp2.0.1)`.
* Only the CALLs the emulator sent are replayed, in recorded order and with fresh message ids. The recorded BootNotification is not: the replaying station boots itself with its own identity.
* OCPP 1.6: the CSMS's transaction ids of the recording are replaced by the ids of the new StartTransaction answers. OCPP 2.x: each recorded transaction id is replaced by a new UUID, see [Emulator](emulator.md#recording-and-replay).
* A CALL is skipped, with a warning, when it has no answer in the recording, was larger than the recorder keeps, or holds a redacted value (a `***` `AuthorizationKey` or URL password is never sent).
* A CALL that the CSMS answered with a CALLERROR in the recording must be answered with a CALLERROR again.
* The 10000-step limit of scenario files does not apply to the generated scenario (each CALL and each pause is a step); the limits of the recording bound it.

| Flag | Default | Meaning |
| --- | --- | --- |
| `<FILE>` | required | Recording written by `--record`, role `emulator`, OCPP 1.6, 2.0.1 or 2.1 |
| `--speed <FACTOR>` | `1` | Time scale of the recorded pauses between CALLs: 2 is twice as fast, 0.5 half as fast; 0.01 to 1000; a single pause is at most 24 hours. Excludes `--no-delay` |
| `--no-delay` | off | Send the CALLs back to back |
| `--report <PATH>` | none | Write the report as JSON, see [Report files](#report-files) |
| `--junit <PATH>` | none | Write a JUnit XML report |
| `--timeout <SECONDS>` | `600` | Fail after this long, connecting and the recorded pauses included; 1 to 86400 |

Details: [Emulator](emulator.md#recording-and-replay).

### suite

`kirby-ocpp suite [SOURCE]...` runs several scenarios one after another, each on a fresh station with persistence off (`--state-dir` and `--no-persist` are ignored). It accepts every station option except a fleet (`--count` above 1 exits 2). Details: [Scenarios](scenarios.md#suite-runs).

| Flag | Default | Meaning |
| --- | --- | --- |
| `[SOURCE]...` | none | Scenario file, directory (`*.toml` directly inside, sorted) or built-in name; at least one SOURCE or `--all-builtins` is required |
| `--all-builtins` | off | Also run every built-in scenario except `finish-session` (it needs a transaction left by an earlier run) |
| `--report <PATH>` | none | Write the suite summary as JSON (`"type": "suite_report"`) |
| `--junit <PATH>` | none | Write one JUnit XML file with one test suite per scenario |
| `--timeout <SECONDS>` | `60` | Per scenario, connecting included; 1 to 86400. Paused while a `manual_action` step waits for the operator (not with `--on-manual-action`) |
| `--fail-fast` | off | Stop after the first failed scenario; the rest are reported as SKIP |
| `--var <NAME=VALUE>` | none | Scenario variable for every scenario, repeatable, as for `run` |
| `--on-manual-action <COMMAND>` | none | Run this shell command for every `manual_action` step instead of waiting for an operator, as for `run`; the `--jobs` operator warning is then not printed |
| `--filter <GLOB>` | none | Run only scenarios whose name matches the glob (`*` any run of characters, `?` one character); repeatable, any match selects |
| `--skip <GLOB>` | none | Leave out scenarios whose name matches the glob, repeatable; applied after `--filter` |
| `--tag <TAG>` | none | Run only scenarios that carry the tag; repeatable, a scenario needs every given tag |
| `--skip-tag <TAG>` | none | Leave out scenarios that carry the tag; repeatable, any given tag leaves a scenario out |
| `--retries <N>` | `0` | Run a failed scenario again up to N times, each on a fresh station; 0 to 10. A pass after a failure is reported as flaky and counts as passed |
| `--jobs <N>` | `1` | Run up to N scenarios at the same time; 1 to 16. Slot 2 and up append `-2`, `-3`, ... to the station id. Reports keep the order of the selection |
| `--github-annotations` | off | Print a GitHub Actions `::error` (failed) or `::warning` (flaky) workflow command per scenario; exit 2 together with `--json` |
| `--summary-md <PATH>` | none | Write a Markdown summary table. The table is also appended to the file named by `$GITHUB_STEP_SUMMARY` when that variable is set, with or without the flag |

### check

`kirby-ocpp check` tests the way to the CSMS one step at a time and prints a checklist. Example output: [Emulator](emulator.md#connection-check).

It reads the connection options of a station: `--url` (required), `--id`, `--protocol`, `--ws-subprotocol`, `--call-timeout-ms`, the TLS flags (`--tls-ca`, `--tls-cert`, `--tls-key`, `--tls-server-name`, `--tls-skip-verify`), the BootNotification identity (`--vendor`, `--model`, `--serial`, `--firmware-version`), `--json` and `--color`. Basic Auth comes from `user:password@` in the URL. With `ocpp2.0.1` or `ocpp2.1` the `websocket` step offers that token, the `boot` step sends a 2.x BootNotification and the report names `ocpp_version` `2.0.1` or `2.1`. It opens one connection, sends exactly one BootNotification and closes; it never reads or writes the station state. A fleet (`--count` above 1) exits 2.

| Flag | Default | Meaning |
| --- | --- | --- |
| `--timeout <SECONDS>` | `30` | Give up after this long in total; 1 to 3600. One connection step (DNS, TCP, TLS, upgrade) is also limited to 10 seconds, and the BootNotification answer to `--call-timeout-ms`, always within what is left of the total |

The steps, in order (a failed step skips the steps that depend on it):

| Step | What it checks |
| --- | --- |
| `url` | The WebSocket URL with the id appended; scheme `ws` or `wss` |
| `dns` | The addresses of the host |
| `tcp` | Connect to the first reachable address |
| `tls` | `wss` only: version, certificate subject and issuer, expiry, how the certificate was verified |
| `websocket` | The upgrade with the subprotocol: status, the subprotocol the server selected |
| `boot` | The BootNotification: status, interval, clock difference |
| `close` | The close handshake: a close reply from the server passes, a connection ended without one is a warning |

Each line starts with `PASS`, `WARN`, `FAIL` or `SKIP`; a failed step may be followed by a `hint:` line. The last line is `PASSED` or `FAILED` with the counts.

* A server certificate that expires in under 14 days is a warning; an expired one fails the step (a warning with `--tls-skip-verify`, since the connection works).
* A `Pending` boot is a warning and a `Rejected` boot fails.
* A server clock that differs from this machine by more than 60 seconds is a warning.
* A `wss` handshake that fails certificate verification also prints the subject and issuer the server presented.
* The password of the URL and the values of its query parameters never appear in the output (`***`), and text that comes from the server is stripped of control characters.

`check --json` prints one JSON object instead of the lines:

| Key | Value |
| --- | --- |
| `schema` | `1` |
| `ocpp_version` | `"1.6"` (`"2.0.1"` or `"2.1"` with that `--protocol`) |
| `tool_version` | Version of the tool |
| `url` | The URL that was checked, with the id, the password and the query values replaced by `***` |
| `status` | `"passed"` unless a step failed, then `"failed"` |
| `steps` | An array in the order above; each step has `name` (`url`, `dns`, `tcp`, `tls`, `websocket`, `boot`, `close`), `status` (`passed`, `warning`, `failed`, `skipped`), `detail` (text), `hint` (text, or `null`) and `duration_ms` (integer) |

New keys may be added to these objects; none is renamed or removed.

### state

`kirby-ocpp state path|show|reset` works on the persisted state of a station (see [State directory and files](#state-directory-and-files)). It never connects and needs no `--url`. The directory is `--state-dir` (`KIRBY_OCPP_STATE_DIR`, or the `state_dir` key of the configuration file), else `~/.kirby-ocpp/stations`; the station is `--id`.

| Command | Meaning |
| --- | --- |
| `state path [--id ID]` | Print the state directory; with `--id` the state file of that station. Nothing is created or read. `--json`: `{"schema": 1, "dir", "station", "file", "secrets_file"}` (`station`, `file` and `secrets_file` are `null` without `--id`) |
| `state show --id ID` | Print what the state file holds: store version, availability, connectors with their transaction, local list, authorization cache, charging profiles, offline queue, certificates, queued security events and the configuration keys. The secrets file is never read: only its presence is reported, and configuration values whose key name contains `AuthorizationKey`, `password`, `secret` or `privateKey` print as `***`. A file that cannot be used (corrupt, or of another station) is reported and left where it is. `--json`: `{"schema": 1, "protocol", "station", "file", "status", "store_version", "supported_store_version", "secrets_file" (boolean), "state"}` with `status` `found`, `missing` or `unusable` (`unusable` adds `reason`; `state` is `null` unless found) |
| `state reset --id ID [--yes]` | Delete the state file, the secrets file and their `.bak` copies of that station, nothing else and nothing outside the state directory. Asks `Delete? [y/N]` on a terminal; without a terminal it needs `-y, --yes` (exit 2 without it). Nothing to delete is not an error. `--json`: `{"schema": 1, "station", "deleted": [paths]}` |

* With `--protocol ocpp2.0.1` or `--protocol ocpp2.1` (both use the same files) the commands use the `<id>.station2.json` file and never touch the OCPP 1.6 files; `state path --json` adds `protocol`. `state show` then prints availability per EVSE, active transactions, queued events, authorization cache entries, the local list, reservations, default tariffs, charging profiles, DER controls and device-model values; values of password and key variables print as `***`. The content of `state` is specific to the protocol: do not rely on its keys across protocols.
* `state show` and `state reset` need the id to be given (`--id`, `OCPP_CHARGE_POINT_ID` or the `id` key of the configuration file); the default id `CP-001` is not assumed.
* A state or secrets file, or a `.bak` copy of either, written by a newer version is refused by `show` and `reset` and stays untouched (`reset` deletes nothing then).

### scenarios

The scenario format is in [Scenarios](scenarios.md). None of these commands connects or needs `--url`.

| Command | Meaning |
| --- | --- |
| `scenarios list` | List the built-in scenarios |
| `scenarios show <NAME>` | Print a built-in scenario as TOML |
| `scenarios validate <FILE\|DIR\|NAME>...` | Parse scenarios. Prints `ok PATH (N steps)` per scenario (built-ins as `ok built-in NAME (N steps)`) and `error: PATH: reason` per failure. Directories are scanned like `suite` does (every `*.toml` directly inside, sorted). Exit 0 when all are valid, 2 when any is not |
| `scenarios from-recording <FILE> [-o <PATH>] [--overwrite]` | Convert a recording made with `--record` into a scenario file, see below |

`from-recording` turns the commands given to the station into steps. The scenario connects and boots by itself, so the first recorded connect is not a step. Commands without a scenario step, and details a step cannot carry (the vendor error code of a fault, the measurands of a meter reading), are left out and listed as warnings on stderr and as comments in the file; CSMS commands seen in the recording are listed in a comment too. The result is checked to load as a scenario before it is written. What converts: [Emulator](emulator.md#recording-and-replay).

| Flag | Meaning |
| --- | --- |
| `<FILE>` | Recording written by `--record` (role `emulator`, OCPP 1.6, 2.0.1 or 2.1); no `--protocol` needed, the recording names its version |
| `-o, --output <PATH>` | Write the scenario to this file instead of stdout. An existing file is an error (exit 2) unless `--overwrite` is given; the recording itself is never replaced |
| `--overwrite` | Replace the `--output` file when it exists; needs `--output` |

### version and completions

`kirby-ocpp version` prints the tool version, the git commit, the build date, the target triple and the supported protocols (`OCPP 1.6J`, `OCPP 2.0.1`, `OCPP 2.1`). With `--json` it prints one JSON object with the keys `name`, `version`, `commit`, `build_date`, `target`, `protocols` (display names such as `OCPP 1.6J`) and `protocol_tokens` (the WebSocket subprotocol tokens such as `ocpp1.6`, in the same order). The commit is `unknown` in a build without git. `kirby-ocpp --version` stays a single line.

`kirby-ocpp completions <bash|zsh|fish|powershell|elvish>` prints a shell completion script to stdout; installation: [Emulator](emulator.md#shell-completions).

### Report files

`run`, `replay`, `suite` and a fleet `run` check `--report` and `--junit` before anything connects, and exit 2 with a one-line message naming the flag when:

* the directory of the path does not exist or does not accept a new file, or the path is a directory;
* `--report` and `--junit` name the same file;
* a path is one of the scenario files being run, the recording being replayed or the `--record` file (it would be overwritten).

Each file is written to a temporary file in the same directory and renamed over the target, so a reader never sees a half-written report. An existing file keeps its permissions. A write that fails after the run (a full disk) still exits 1 with `cannot write the report`.

## Configuration file

`kirby-ocpp --config FILE` (or `KIRBY_OCPP_CONFIG`) reads settings from a TOML file, so a test setup lives in one versionable file instead of a long command line. `--profile NAME` (or `KIRBY_OCPP_PROFILE`) picks a named variant inside the file. Both are global flags: they work for the plain station and for `run` and `suite`. `version`, `completions` and `scenarios` never read the file; `check` takes its connection settings from it, and `state` takes `id` and `state_dir`.

```toml
schema = 1
protocol = "ocpp1.6"

[connection]
url = "ws://localhost:9000/ocpp"
call_timeout_ms = 15000

[identity]
id = "CP-001"
vendor = "Acme"
model = "AC-22"

[station]
connectors = 2
state_dir = "state"            # relative to the directory of this file

[reconnect]
reconnect_max_attempts = 5

[fleet]
count = 10
id_template = "CP-{n:03}"
stagger_ms = 200

[faults]
rule = ["Reset=reject", "GetConfiguration=delay:2000"]

[output]
no_tui = true

[profile.staging.connection]
url = "wss://staging.example/ocpp"

[profile.staging.tls]
tls_ca = "certs/staging-ca.pem"
```

`kirby-ocpp --config lab.toml` runs the top level; `kirby-ocpp --config lab.toml --profile staging` connects to the staging URL with its CA, everything else unchanged; `--count 3` on the command line wins over `count = 10`.

### Precedence

For every setting: command-line flag, then environment variable, then the selected profile, then the top level of the file, then the built-in default. A flag or variable that is set always wins, also over a file value that is stricter or looser. A list setting (`rule`) is replaced as a whole: a `--rule` flag or `KIRBY_OCPP_RULES` discards the `rule` list of the file, and a `rule` list of the profile discards the one of the top level. `--no-reconnect`, `--verbose` and `--quiet` keep their exclusion rules: a file value is dropped when the flag or variable that excludes it is set.

### Format

* TOML, at most 1 MiB. A file that cannot be read, is too large, is not valid TOML or breaks any rule below exits 2 with a message that names the file and, where it applies, the key path (`connection.url`, `profile.lab.tls.tls_ca`).
* Top-level `schema = 1` is optional; no other value is accepted. Top-level `protocol` is optional and is `"ocpp1.6"`, `"ocpp2.0.1"` or `"ocpp2.1"`; no other value is accepted. It sets `--protocol` unless the flag or `OCPP_PROTOCOL` is given, and `--print-config=toml` writes the effective one. The name `protocol` is reserved for the OCPP version of the file; synonyms such as `ocpp_version` are rejected as unknown keys. Both keys are accepted only at the top level.
* Settings sit in tables named after the headings of `kirby-ocpp --help`, in lower case (see the table below).
* The key of a setting is the long flag name with `-` replaced by `_`: `--tls-ca` is `tls_ca`, `--reconnect-max-ms` is `reconnect_max_ms`. The key keeps its table even when the table name repeats a prefix (`[tls]` holds `tls_ca`).
* Values have the type of the flag: text, integer, boolean (`true` or `false`), or an array of text for `rule`. Text values are not trimmed or parsed any differently from the same flag; a value that the flag would refuse (out of range, empty, wrong form) is refused with the same message. Pure switches (`tls_skip_verify`, `no_persist`, `show_secrets`, ...) take `true` or `false`; `false` leaves the switch off.
* Unknown tables and unknown keys are errors, never ignored. A key in the wrong table is an unknown key.
* Settings that exist for one OCPP version only belong to a version table below the section, such as `[station.v16]`, `[station.v201]` or `[station.v21]`. No setting needs one today; the table names are reserved and hold no keys. A file that sets a 1.6-only key (`rule`, `authorization_key_encoding`, `security_profile_fallback`) is refused with `ocpp2.0.1` and `ocpp2.1`, like the flag.
* Not file keys: `--config`, `--profile`, `--print-config`, `--licenses`, `--record`, `--record-overwrite` and the arguments of `run`, `replay`, `suite`, `check`, `state` and `scenarios` (`--scenario`, `--report`, `--junit`, `--var`, `--yes`, ...). They describe one invocation, not a station.
* Relative paths in the file (`tls_ca`, `tls_cert`, `tls_key`, `state_dir`, `log_file`) resolve against the directory of the configuration file. Paths given by flag or variable resolve against the working directory.

| Table | Keys |
| --- | --- |
| `[connection]` | `url`, `bootstrap_basic_auth`, `ws_subprotocol`, `ws_ping`, `call_timeout_ms` |
| `[identity]` | `id`, `vendor`, `model`, `serial`, `firmware_version` |
| `[station]` | `connector`, `connectors`, `station_profile`, `detachable_cable`, `evse_reset`, `heartbeat`, `nominal_power_w`, `voltage_v`, `phases`, `no_persist`, `state_dir` |
| `[ev]` | `ev_battery_wh`, `ev_soc`, `ev_target_soc`, `ev_max_power_w`, `ev_iso15118` (a string: `"none"`, `"2"` or `"20"`), `ev_control_mode`, `ev_departure_s`, `ev_max_discharge_w`, `ev_min_soc` |
| `[fleet]` | `count`, `id_template`, `first_index`, `stagger_ms` |
| `[reconnect]` | `reconnect`, `no_reconnect`, `reconnect_initial_ms`, `reconnect_max_ms`, `reconnect_max_attempts` |
| `[tls]` | `tls_ca`, `tls_cert`, `tls_key`, `tls_server_name`, `tls_skip_verify`, `additional_root_certificate_check`, `security_profile_fallback`, `authorization_key_encoding` |
| `[faults]` | `rule` (array of `ACTION=BEHAVIOR[*COUNT]` strings, see [Response rules](#response-rules---rule)) |
| `[output]` | `show_secrets`, `no_tui`, `json`, `log_file`, `verbose`, `quiet`, `color`, `time` |
| `[api]` | `api_listen`, `web`, `api_token_file`, `api_tls_cert`, `api_tls_key`, `api_tls_client_ca` |

The meaning, default and range of each key are those of the flag with the same name.

### Profiles

`[profile.NAME]` tables hold the same tables as the top level (`[profile.NAME.connection]`, `[profile.NAME.tls]`, ...). A profile has no `schema`, `protocol` or nested `profile`. Without `--profile` only the top level applies. With `--profile NAME` every key of the profile replaces the key of the top level; keys the profile does not set keep the top-level value. All profiles are checked on every load, not only the selected one. An unknown name exits 2 and lists the profiles the file defines. `--profile` without `--config` exits 2.

### Secrets

A configuration file never carries a secret. A key that would hold one is a configuration error that names the key and the allowed alternatives (a `*_file` key naming a file with the secret, or the environment variable).

* The API token goes into a file named by `api_token_file` (an `api_token` key is refused), or into `OCPP_API_TOKEN`.
* A `url` with a password (`ws://user:password@host/path`) is rejected in the file, and the message does not repeat the password. Pass that URL with `--url` or `OCPP_URL`.
* The `AuthorizationKey` of a station is set by the CSMS and lives in the state directory, not in the configuration.
* Certificate and key settings (`tls_ca`, `tls_cert`, `tls_key`) are paths to files, which is allowed.

### `--print-config=toml`

Prints the effective configuration (flags, environment, file and defaults merged, the selected profile applied, no `[profile]` tables) as a configuration file and exits 0 without connecting. Settings without a value (`serial`, `state_dir`, ...) are left out, a fleet prints its settings in `[fleet]`, and paths are printed absolute. It omits the password of a URL and never reads or prints the content of the files that paths point to. The output is valid input for `--config`, and printing it again gives the same text:

```bash
kirby-ocpp --config lab.toml --profile staging --print-config=toml > effective.toml
kirby-ocpp --config effective.toml --print-config=toml | diff - effective.toml
```

The JSON form (`--print-config` without a value, or `=json`) keeps its shape and reflects the file and the profile like any other command.

## Id templates

Used by `--id` and `--id-template`.

* `{n}` is the station index, `{n:03}` the index zero-padded to 3 digits. `{{` and `}}` are literal braces.
* The first index is `--first-index`; `--count 3 --first-index 10` gives `CP-10`, `CP-11`, `CP-12` for `CP-{n}`.
* With `--count` above 1 a template without a placeholder is a usage error (exit 2).
* `--count 1` without `--id-template` uses `--id` as given; with an explicit `--id-template` the template is expanded.
* Output in fleet mode is tagged `[CP-001] ...`, and every JSON line gets a `station` field. With `--count 1` nothing is tagged.

## Response rules (`--rule`)

Makes the station answer a CSMS command wrongly on purpose (OCPP 1.6). Form: `ACTION=BEHAVIOR[*COUNT]`. `ACTION` is the name of one CSMS command the station handles (case-insensitive). `*COUNT` limits the rule to that many CALLs.

| Behavior | Effect |
| --- | --- |
| `reject` | The action's own rejection status, otherwise CALLERROR `NotSupported` (for actions without a rejection status such as `GetConfiguration`) |
| `delay:MS` | Handle normally, reply `MS` ms later (0 to 3600000) |
| `error:CODE[:TEXT]` | CALLERROR with an OCPP-J error code (a 1.6 code, `FormatViolation`, `OccurrenceConstraintViolation`, `MessageTypeNotSupported` or `RpcFrameworkError`; case-insensitive), optional description text |
| `drop` | Close the connection without replying; the reconnect lifecycle follows (off with `--no-reconnect`) |
| `ignore` | Never reply, so the CSMS call timeout fires |

Repeat the flag or separate rules with `;` (also in `KIRBY_OCPP_RULES`); a rule must not contain `;`:

```bash
--rule Reset=reject --rule GetConfiguration=delay:5000 --rule ChangeConfiguration=error:InternalError*3
```

Rules can also be changed at run time from the terminal UI and from scenarios (`set_rule`, `clear_rules`).

## State directory and files

* Directory: `--state-dir`, else `~/.kirby-ocpp/stations`. `--no-persist` disables loading and saving.
* One file per station id: `<id>.station.json` (versioned, written atomically: temp file, rename, directory fsync, mode `0600`). Secrets live in a separate `<id>.station.secrets.json`. OCPP 2.0.1 and 2.1 stations use `<id>.station2.json`.
* Ids are escaped for the filesystem. A name that would exceed 100 bytes is shortened with a hash suffix (`...~<16 hex>.station.json`).
* A corrupt file or a file of another station is moved to `<file>.bak` and the station starts clean. Format changes require a `STORE_VERSION` bump (see [Development](development.md#store-version)).
* Fleet stations never collide: the file is named after each station's id.
* [`kirby-ocpp state`](#state) prints the location, summarizes the content and deletes the files of one station.
* `kirby-csms` keeps no state on disk; its station records live in memory.

## kirby-csms

`kirby-csms [OPTIONS]` opens the terminal UI on a terminal and runs headless otherwise. The station id is the last path segment of the URL: `ws(s)://HOST:PORT/<any prefix>/<station id>`. Usage and the script format: [CSMS](csms.md), [Scenarios](scenarios.md); the HTTP API: [api.md](api.md).

The sections follow the help headings of `kirby-csms --help`. Listener, API, TLS, Relay, Security, Behavior and Output are also the tables of the [configuration file](#kirby-csms-configuration-file).

### Listener and security

#### Listener

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--listen <ADDR>` | `KIRBY_CSMS_LISTEN` | `0.0.0.0:9000` | Address to listen on as `HOST:PORT` with an IP address (`0.0.0.0:9000`, `[::]:9000`); port `0` picks a free port (the real address is printed first). A port alone or a host name such as `localhost` exits 2 with an example |
| `--subprotocol <POLICY>` | `KIRBY_CSMS_SUBPROTOCOL` | `require:ocpp1.6,ocpp2.0.1,ocpp2.1` | WebSocket subprotocol policy, see below |

Subprotocol policies:

| Policy | Effect |
| --- | --- |
| `require:NAME` | Refuse clients that do not offer `NAME` |
| `require:A,B` | Select the first name the client offers, in the client's order, that is on the list; refuse if it offers none. Names are trimmed and must not be empty; a list of one name is `require:NAME` |
| `select:NAME` | Always select `NAME` |
| `omit` | Select nothing |
| `reject` | Refuse every upgrade |

Every name must be an RFC 6455 token (no spaces, commas, quotes or non-ASCII characters); anything else is a usage error (exit 2). With the default, a station that offers `ocpp2.1, ocpp2.0.1, ocpp1.6` gets OCPP 2.1 and one that offers `ocpp2.0.1, ocpp1.6` gets OCPP 2.0.1; use `require:ocpp1.6` to serve OCPP 1.6 only. A name that is no OCPP version the server serves (such as `ocpp2.2`) is valid but prints a warning on stderr at startup and with `--check-config`: such a session is handled as OCPP 1.6.

#### API

The local HTTP control API and web UI: [api.md](api.md), [TLS](api.md#tls), [web UI](api.md#web-ui).

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--api-listen <ADDR>` | `KIRBY_CSMS_API_LISTEN` | off | API address as `HOST:PORT` with an IP address (`127.0.0.1:9100`, `[::1]:9100`); port `0` picks a free port. A non-loopback address needs a token and `--api-tls-cert` (exit 2 otherwise) |
| `--web` | `KIRBY_CSMS_WEB` | off | Serve the web UI on the API listener (key `web` in `[api]`). Without `--api-listen` the API listens on `127.0.0.1:9100`; a busy address is a startup error (exit 1) that names `--api-listen`. Prints `web UI on URL` after the `api listening` line |
| `--api-token <TOKEN>` | `KIRBY_CSMS_API_TOKEN` | none | Bearer token the API requires: visible ASCII without spaces. The flag value is visible in `ps`; prefer the variable or `--api-token-file`. Needs `--api-listen` or `--web`; excludes `--api-token-file` |
| `--api-token-file <FILE>` | `KIRBY_CSMS_API_TOKEN_FILE` | none | File holding the token: read once, trailing newline dropped, not empty, valid UTF-8, at most 64 KiB; a warning on unix when group or world readable. Needs `--api-listen` or `--web`; excludes `KIRBY_CSMS_API_TOKEN` |
| `--api-tls-cert <FILE>` | `KIRBY_CSMS_API_TLS_CERT` | none | Server certificate chain (PEM) that makes the API serve HTTPS; needs `--api-tls-key` and `--api-listen` or `--web` |
| `--api-tls-key <FILE>` | `KIRBY_CSMS_API_TLS_KEY` | none | Private key (PEM) of `--api-tls-cert`; needs `--api-tls-cert` |
| `--api-tls-client-ca <FILE>` | `KIRBY_CSMS_API_TLS_CLIENT_CA` | none | CA certificate(s) that every API client certificate must chain to (mutual TLS); needs `--api-tls-cert` |

#### TLS

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--tls-cert <FILE>` | `KIRBY_CSMS_TLS_CERT` | none | Server certificate chain (PEM) for `wss://`; needs `--tls-key` |
| `--tls-key <FILE>` | `KIRBY_CSMS_TLS_KEY` | none | Private key (PEM) of `--tls-cert`; needs `--tls-cert` |
| `--tls-client-ca <FILE>` | `KIRBY_CSMS_TLS_CLIENT_CA` | none | CA certificate(s) that every station client certificate must chain to (mutual TLS); needs `--tls-cert` |

#### Security

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--security-profile <0..3>` | `KIRBY_CSMS_SECURITY_PROFILE` | `0` | `0` none, `1` Basic Auth, `2` Basic Auth plus TLS, `3` TLS with client certificates (the CN must equal the station id) |
| `--auth-key <ID=KEY>` | `KIRBY_CSMS_AUTH_KEY` (`ID=KEY;ID=KEY`) | none | Basic Auth key of one station, repeatable. The variable is used only when no `--auth-key` is given. The flag value is visible in `ps`; prefer the variable or `--auth-keys-file` |
| `--auth-keys-file <FILE>` | `KIRBY_CSMS_AUTH_KEYS_FILE` | none | Lines `ID=KEY`; blank lines and `#` comments are skipped. A leading UTF-8 BOM is ignored, leading spaces and the line end are dropped, trailing spaces belong to the key. At most 1 MiB. A startup warning is printed when the file is readable by group or others (unix) |
| `--default-auth-key <KEY>` | `KIRBY_CSMS_DEFAULT_AUTH_KEY` | none | Key for stations without an `ID=KEY` entry; excludes `--default-auth-key-file` |
| `--default-auth-key-file <FILE>` | `KIRBY_CSMS_DEFAULT_AUTH_KEY_FILE` | none | File holding the default key: read once, trailing line end dropped, not empty, at most 64 KiB; a warning on unix when group or world readable. Excludes `--default-auth-key` |
| Environment only | `KIRBY_CSMS_NEXT_AUTH_KEY` (`ID=KEY`) | none | One replacement password for the [`rotate_basic_password` script step](security.md#changing-a-test-password). Applies only to that station on a disposable loopback listener |
| `--signing-ca-cert <FILE>` | `KIRBY_CSMS_SIGNING_CA_CERT` | none | CA certificate (PEM) that signs station CSRs: every `SignCertificate` answered `Accepted` gets a `CertificateSigned` with the leaf and this certificate (further certificates of the file follow it). Needs `--signing-ca-key`. The first certificate must be a CA and match the key, or the start exits 2. See [Signing CA](csms.md#signing-ca) |
| `--signing-ca-key <FILE>` | `KIRBY_CSMS_SIGNING_CA_KEY` | none | Private key of `--signing-ca-cert`, unencrypted PKCS#8 PEM (`BEGIN PRIVATE KEY`; convert an `EC PRIVATE KEY` or `RSA PRIVATE KEY` with `openssl pkcs8 -topk8 -nocrypt`). Read once, at most 64 KiB; a warning on unix when group or world readable. Needs `--signing-ca-cert` |
| `--show-secrets` | `KIRBY_CSMS_SHOW_SECRETS` | off | Keep `AuthorizationKey` values in frame logs and history; by default they are replaced by `***` |

### Relay

See [Relay to an upstream CSMS](csms.md#relay-to-an-upstream-csms).

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--upstream <URL>` | `KIRBY_CSMS_UPSTREAM` | off | Relay every station to this CSMS: `ws://` or `wss://` with a host; the station id is appended as the last path segment unless the URL already ends with it. Response rules, faults and own commands still apply. A URL with a user name or password is refused (each station's own `Authorization` header is passed on); errors never repeat the value. Not with `--replay` |
| `--upstream-ca <FILE>` | `KIRBY_CSMS_UPSTREAM_CA` | system roots | CA certificate(s) (PEM) for a `wss://` upstream; replaces the system roots. Needs a `wss://` `--upstream` |
| `--upstream-cert <FILE>` | `KIRBY_CSMS_UPSTREAM_CERT` | none | Client certificate chain (PEM) presented to a `wss://` upstream; needs `--upstream-key` and a `wss://` `--upstream` |
| `--upstream-key <FILE>` | `KIRBY_CSMS_UPSTREAM_KEY` | none | Private key (PEM) of `--upstream-cert`; needs `--upstream-cert` |

### Behavior

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--transaction-ids <POLICY>` | `KIRBY_CSMS_TRANSACTION_IDS` | `fixed:123` | OCPP 1.6 StartTransaction ids: `fixed:ID` (every transaction gets `ID`) or `incrementing:FIRST`. Other protocols assign transaction ids in their own way |
| `--heartbeat-interval <SECONDS>` | `KIRBY_CSMS_HEARTBEAT_INTERVAL` | `300` | `interval` in the BootNotification answer, at least 1 |
| `--validate-inbound <BOOL>` | `KIRBY_CSMS_VALIDATE_INBOUND` | `true` | Validate inbound CALLs against the schemas of the session's protocol (OCPP 1.6J, 2.0.1 or 2.1); an invalid one gets a CALLERROR instead of the canned reply. A scripted fault on the same action still wins; unknown actions are not checked. On OCPP 2.1 sessions it also validates station SENDs (an invalid one is reported as a malformed frame) and CALLRESULTs to CSMS calls (an invalid one is answered with a CALLRESULTERROR and fails the call) |
| `--ping-interval <SECONDS>` | `KIRBY_CSMS_PING_INTERVAL` | `30` | WebSocket ping to each station this often; `0` disables the watchdog |
| `--pong-timeout <SECONDS>` | `KIRBY_CSMS_PONG_TIMEOUT` | `10` | Drop a station that sends nothing this long after a ping (disconnect reason `ping_timeout`); at least 1. A non-zero `--ping-interval` below this value is a usage error (exit 2) |
| `--call-timeout <SECONDS>` | `KIRBY_CSMS_CALL_TIMEOUT` | `30` | How long a command to a station may wait for its answer, 1 to 86400 |
| `--history-cap <COUNT>` | `KIRBY_CSMS_HISTORY_CAP` | `1000` | Frames kept per station; `0` keeps none |
| `--transaction-history-cap <COUNT>` | `KIRBY_CSMS_TRANSACTION_HISTORY_CAP` | `100` | Stopped transactions kept per station; `0` keeps none |

### Output

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--json` | `KIRBY_CSMS_JSON` | off | One JSON object per line |
| `--log-file <PATH>` | `KIRBY_CSMS_LOG_FILE` | none | Append every event as a JSON line. A new file is `0600` on unix, an existing file keeps its mode. A helper thread writes it; late lines are dropped and a `note` line counts them |
| `--record <PATH>` | | none | Record all station frames to one JSON-lines file; secrets are always redacted. An existing file needs `--record-overwrite`; symlinks are refused. An incomplete recording exits 1 unless the run already failed with another code. Not a configuration file key; see [CSMS recording](csms.md#recording) |
| `--record-overwrite` | | off | Replace the recording when it exists; needs `--record`. A run that records nothing keeps the existing file |
| `--stdin` | `KIRBY_CSMS_STDIN` | auto | Read JSON-line commands from stdin, also on a terminal (automatic when stdin is not a terminal and there is no `--script` or `--replay`). A script that needs confirmation on stdin requires `--on-manual-action` when this flag is set. |
| `--no-tui` | `KIRBY_CSMS_NO_TUI` | auto | Never open the UI; print events to stdout (automatic when stdout or stdin is not a terminal, and with `--json`, `--script`, `--replay` or `--stdin`) |
| `--color <WHEN>` | `KIRBY_CSMS_COLOR` | `auto` | Color of the terminal UI: `auto` (color unless `NO_COLOR` is set and not empty), `always` (wins over `NO_COLOR`) or `never`. Without color the UI uses reverse video, bold and text markers. Headless output is never colored |
| `--time <ZONE>` | `KIRBY_CSMS_TIME` | `utc` | Clock in front of log rows in the terminal UI and event lines in headless output: `utc` (`HH:MM:SS.mmm`), `local` (this machine's time zone) or `none`. `--json` timestamps, log copy and export are unchanged |
| `--licenses` | | | Print third-party license notices and exit |
| `-V, --version`, `-h, --help` | | | |

### Script and replay

None of these flags is a configuration file key.

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--script <PATH>` | `KIRBY_CSMS_SCRIPT` | none | Run a TOML script against connecting stations, print the report and exit. Format: [Scenarios](scenarios.md#csms-scripts). Repeatable; a directory (every `*.toml` directly inside, sorted by name), several paths or a suite flag (`--filter`, `--skip`, `--tag`, `--skip-tag`, `--fail-fast`, `--github-annotations`, `--summary-md`) run a suite: the scripts one after another in this process, see [Script suites](scenarios.md#script-suites). The variable names one path |
| `--replay <FILE>` | | none | Send the CALLs the CSMS originated in this recording (written by `--record`) to the connecting stations, in recorded order with fresh message ids, then exit; excludes `--script`. The whole file is checked before the server binds; stations are waited for up to `--timeout`. Never opens the UI and reads no stdin unless `--stdin` is given. Contract and limits: [CSMS replay](csms.md#replay) |
| `--report <PATH>` | | none | Script report as JSON; a suite writes the suite summary (`"type": "suite_report"`, the shape of `kirby-ocpp suite`); needs `--script` |
| `--junit <PATH>` | | none | Script report as JUnit XML; a suite writes one test suite per script that ran; needs `--script` |
| `--var <NAME=VALUE>` | | none | Set a script variable, repeatable: `${NAME}` in the script becomes VALUE. Overrides `[vars]`; `true`/`false`/numbers keep their type, except for a variable whose `[vars]` default is a string, which stays text as written; needs `--script`. A suite sets it in every script and prints a `warning:` line for each script that does not use it |
| `--timeout <SECONDS>` | | `60` | Fail the script or the replay after this long, 1 to 86400; needs `--script` or `--replay`. Per script in a suite. Paused while a `manual_action` step waits for a person (not with `--on-manual-action`). The `[[cleanup]]` steps of a script still run afterwards, for at least 10 s. A recording whose CALLs span more recorded time than this is refused (exit 2) |
| `--on-manual-action <COMMAND>` | | none | Run this shell command (`sh -c`, on Windows `cmd /C`) for every `manual_action` step instead of waiting for a person. It gets the prompt as one JSON line on stdin and in `KIRBY_CSMS_ACTION_*` variables. A nonzero exit fails the step. An empty `KIRBY_CSMS_ACTION_CALL` signals a confirmation step. Exit 0 confirms it. Needs `--script`. See [Manual actions](scenarios.md#manual-actions) |
| `--fail-fast` | | off | Stop a suite after the first failed script; the rest are reported as SKIP. Needs `--script` |
| `--filter <GLOB>` | | none | Run only scripts whose `name` matches the glob (`*` any run of characters, `?` one character); repeatable, any match selects. Needs `--script` |
| `--skip <GLOB>` | | none | Leave out scripts whose `name` matches the glob, repeatable; applied after `--filter`. Needs `--script` |
| `--tag <TAG>` | | none | Run only scripts that carry the tag; repeatable, a script needs every given tag. Needs `--script` |
| `--skip-tag <TAG>` | | none | Leave out scripts that carry the tag; repeatable, any given tag leaves a script out. Needs `--script` |
| `--github-annotations` | | off | Print a GitHub Actions `::error` workflow command per failed script of a suite; exit 2 together with `--json`. Needs `--script` |
| `--summary-md <PATH>` | | none | Write a Markdown summary table of a suite. The table is also appended to the file named by `$GITHUB_STEP_SUMMARY` when that variable is set, with or without the flag. Needs `--script` |

### Configuration

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--config <FILE>` | `KIRBY_CSMS_CONFIG` | none | Read settings from a TOML [configuration file](#kirby-csms-configuration-file). Flags and environment variables win over the file; the file wins over defaults |
| `--profile <NAME>` | `KIRBY_CSMS_PROFILE` | none | Apply the `[profile.NAME]` tables of the configuration file over its top-level values; needs `--config` |
| `--print-config[=<FORMAT>]` | | off | Print the effective configuration and exit 0 without binding a port: `json` (the default form) or `toml`, a file that `--config` accepts. Inline secrets are never printed and no file the settings point to is read; excludes `--check-config` |
| `--check-config` | | off | Validate the configuration file, the selected profile and every flag, including the key files, the certificates and the script, then print one `OK:` line and exit 0, or print the error and exit 2. Never binds a port |

## kirby-csms configuration file

`kirby-csms --config FILE` (or `KIRBY_CSMS_CONFIG`) reads settings from a TOML file, so a server setup with its stations and response rules lives in one versionable file. `--profile NAME` (or `KIRBY_CSMS_PROFILE`) picks a named variant inside the file. The format follows the [emulator's configuration file](#configuration-file): the same file rules, `schema`, `protocol`, profiles, error style and exit codes.

```toml
schema = 1
protocol = "ocpp1.6"

[listener]
listen = "0.0.0.0:9000"

[api]
api_listen = "127.0.0.1:9100"
api_token_file = "secrets/api.token"    # relative to the directory of this file

[security]
security_profile = 1
default_auth_key_file = "secrets/default.key"

[behavior]
heartbeat_interval = 60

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

[profile.ci.behavior]
heartbeat_interval = 5
```

`kirby-csms --config lab.toml --profile ci` applies the profile; `--heartbeat-interval 10` on the command line wins over both.

### Precedence and format

For every setting: command-line flag, then environment variable, then the selected profile, then the top level of the file, then the built-in default. A flag or variable that is set always wins. `api_token_file` and `default_auth_key_file` of the file are dropped when `--api-token` / `KIRBY_CSMS_API_TOKEN` or `--default-auth-key` / `KIRBY_CSMS_DEFAULT_AUTH_KEY` is set, so the file never turns a set value into a conflict. A flag may be satisfied by the file: `--api-token-file` with `api_listen` in the file, or `--tls-cert` with `tls_key` in the file (likewise `--api-tls-cert` with `api_tls_key`), is valid.

* TOML, at most 1 MiB; a problem exits 2 with a message that names the file and the key path (`behavior.history_cap`, `profile.lab.rule[1].behavior`, `station[0].id`).
* Top-level `schema = 1` and `protocol` (`ocpp1.6`, `ocpp2.0.1` or `ocpp2.1`) are optional; no other value is accepted. Both are valid only at the top level. The printed configuration carries the `protocol` that the file declares and leaves it out otherwise (`null` in the JSON form).
* The top-level `protocol` is an assertion only: it neither scopes blocks nor restricts the listener, which serves the protocols allowed by `subprotocol`. A `protocol` on a `[[rule]]` or `[[command]]` block scopes that block to stations that negotiated that protocol; a block without `protocol` applies to every protocol.
* `transaction_ids` (`[behavior]`, `--transaction-ids`) applies to OCPP 1.6 stations only.
* Settings sit in tables named after the help headings of `kirby-csms --help`, in lower case (table below). The key of a setting is the long flag name with `-` replaced by `_`. Values have the type of the flag (text, integer, boolean); a value the flag would refuse is refused with the same message, and the message points at the key.
* Unknown tables and keys are errors. A key in the wrong table is an unknown key.
* Relative paths in the file resolve against the directory of the file; paths given by flag or variable resolve against the working directory.
* Settings that exist for one OCPP version only belong to a version table below the section (reserved, none yet) or to a block with its own `protocol` key.
* Not file keys: `--config`, `--profile`, `--print-config`, `--check-config`, `--licenses`, `--record`, `--record-overwrite`, `--replay` and the script arguments `--script`, `--report`, `--junit`, `--var`, `--timeout`, `--on-manual-action`, `--fail-fast`, `--filter`, `--skip`, `--tag`, `--skip-tag`, `--github-annotations`, `--summary-md`. They describe one invocation, not a server.

| Table | Keys |
| --- | --- |
| `[listener]` | `listen`, `subprotocol` |
| `[api]` | `api_listen`, `web`, `api_token_file`, `api_tls_cert`, `api_tls_key`, `api_tls_client_ca` |
| `[tls]` | `tls_cert`, `tls_key`, `tls_client_ca` |
| `[relay]` | `upstream`, `upstream_ca`, `upstream_cert`, `upstream_key` |
| `[security]` | `security_profile`, `auth_keys_file`, `default_auth_key_file`, `signing_ca_cert`, `signing_ca_key`, `show_secrets` |
| `[behavior]` | `transaction_ids`, `heartbeat_interval`, `validate_inbound`, `ping_interval`, `pong_timeout`, `call_timeout`, `history_cap`, `transaction_history_cap` |
| `[output]` | `json`, `log_file`, `stdin`, `no_tui`, `color`, `time` |

### Secrets

A configuration file never carries a secret. The keys `api_token`, `auth_key` and `default_auth_key` exist only to refuse an inline value: the error names the key and the alternative, and never repeats the value.

| Secret | In the file | Elsewhere |
| --- | --- | --- |
| API bearer token | `api_token_file` | `--api-token`, `KIRBY_CSMS_API_TOKEN`, `--api-token-file` |
| Station keys | `auth_keys_file` (lines `ID=KEY`), or `auth_key_file` of a `[[station]]` block (the file holds one key) | `--auth-key`, `KIRBY_CSMS_AUTH_KEY` |
| Default key | `default_auth_key_file` (the file holds one key) | `--default-auth-key`, `KIRBY_CSMS_DEFAULT_AUTH_KEY`, `--default-auth-key-file` |

Key files are read at start (and by `--check-config`), never by `--print-config`. Keep them private: a startup warning appears when a key file is readable by group or others (unix). `--print-config` leaves inline secrets out and says so in a comment; it prints the paths of the key files.

### Blocks

`[[station]]` and `[[rule]]` are arrays of tables for settings that belong to one station or one rule. An array in `[[profile.NAME.station]]` or `[[profile.NAME.rule]]` replaces the array of the top level as a whole when the profile is selected. Unknown keys are errors with the path of the element (`station[0].role`).

`[[station]]` declares one station:

| Key | Meaning |
| --- | --- |
| `id` | Required. The station id, exactly as it appears in the URL; patterns are not supported. Each id appears once |
| `protocol` | Optional, `"ocpp1.6"`, `"ocpp2.0.1"` or `"ocpp2.1"`. Checked, but a station block applies whatever protocol the station negotiates |
| `auth_key_file` | Optional. File holding the Basic Auth key of the station (a trailing line end is dropped). Works like `--auth-key ID=KEY`; entries given with `--auth-key` or `KIRBY_CSMS_AUTH_KEY` win over a block of the same id, and a block wins over the same id in `--auth-keys-file`. Keys need `security_profile` 1 or 2 |

`[[rule]]` answers a CALL that stations send, for all stations or, with `station` and `protocol`, for one station and one protocol. It mirrors the [response rules and faults](csms.md#response-rules-and-fault-injection) of the terminal UI, the scripts and the HTTP API and is installed before the first station connects:

| Key | Meaning |
| --- | --- |
| `action` | Required. The action name, 1 to 128 bytes without control characters |
| `behavior` | Required. `respond` (answer every CALL of the action with `payload`), or a fault: `call_error`, `silence`, `close`, `invalid_payload` (CALLRESULT with `payload` as given), `result` (the same for a regular answer, such as the first boot answered `Pending`) |
| `payload` | JSON text. Required for `respond` (a JSON object), `invalid_payload` and `result`; refused for the other behaviors |
| `times` | Faults only: occurrences the fault applies to, 1 to 1000000, default 1. Refused for `respond` |
| `station` | Optional. One station id, exactly as in the URL (1 to 128 bytes, no control characters; patterns are not supported). The rule or fault applies to that station only and wins over a rule or fault without `station`. Without it the rule applies to all stations |
| `protocol` | Optional, `"ocpp1.6"`, `"ocpp2.0.1"` or `"ocpp2.1"`. The rule or fault applies only to stations that negotiated that subprotocol. With `station` and a `respond` rule, `action` must be an action a station of the protocol sends |

Faults are used in the order of the file (a station's faults before global ones) and win over responses; at most 1000 faults are stored, 100 for one station. Rules with `station` or `protocol` count against the same caps as the per-station [rules and faults of the API](api.md#rules-and-faults) (1000 rules, 64 for one station). A `respond` rule without `station` and `protocol` is the global rule of its action; a later one for the same action replaces it, and a `respond` rule for the same station and action replaces the earlier one. Resolution order, counts and the effect of `protocol`: [csms.md](csms.md#response-rules-and-fault-injection).

### `--print-config` and `--check-config`

`--print-config=toml` prints the effective configuration (flags, environment, file and defaults merged, the selected profile applied, no `[profile]` tables, blocks included) as a configuration file. Paths are printed absolute. The output is valid input for `--config`, and printing it again gives the same text. `--print-config` (or `=json`) prints the same content as one JSON object with a table per section and an array per block.

```bash
kirby-csms --config lab.toml --profile ci --print-config=toml > effective.toml
kirby-csms --config effective.toml --print-config=toml | diff - effective.toml
kirby-csms --config lab.toml --profile ci --check-config   # OK: configuration is valid (/path/lab.toml, profile ci)
```

`--check-config` runs every check that happens before the server binds, including reading the key files, loading the certificates and the `--script` file, and exits 0 or 2. It opens neither the listener nor the API port, so it also works while the server runs.

### Scheduled commands and connection hooks

The configuration accepts up to 256 `[[command]]` blocks that send a CALL on a timer or when a station connects:

| Key | Meaning |
| --- | --- |
| `id` | Required, unique. 1 to 64 printable ASCII characters without spaces |
| `trigger` | Required. `after`, `interval` or `on_connect`, see below |
| `station` | Required. Station id glob; patterns follow the [bulk call rules](api.md#bulk-calls) |
| `action` | Required. Action name, as for bulk calls |
| `protocol` | Optional. Only stations that negotiated this subprotocol |
| `payload` | A JSON object encoded as text; default `'{}'`. Cannot contain an inline `AuthorizationKey` value |
| `timeout_ms` | 1 to 86400000; default `--call-timeout` |

| Trigger | Timing |
| --- | --- |
| `after` | Requires `delay_ms` (0 to 86400000); runs once after that delay from scheduler start; forbids `interval_ms` and `times` |
| `interval` | Requires `interval_ms` (1 to 86400000); first attempt after that interval, later attempts one interval after the previous attempt finishes; optional `times` (1 to 1000000); forbids `delay_ms` |
| `on_connect` | Once for each observed live WebSocket connection; forbids `delay_ms`, `interval_ms` and `times` |

```toml
[[command]]
id = "initial-config"
trigger = "on_connect"
station = "CP-*"
protocol = "ocpp1.6"
action = "GetConfiguration"
payload = '{"key":["HeartbeatInterval"]}'
timeout_ms = 5000

[[command]]
id = "poll"
trigger = "interval"
station = "CP-*"
action = "GetConfiguration"
interval_ms = 60000
times = 10
```

* Unknown keys and invalid combinations are errors before a listener starts, also with `--check-config`. Validation errors never quote `AuthorizationKey` values.
* `--print-config=toml` round-trips command blocks; a profile that defines `command` replaces the entire top-level array.
* Each timed attempt selects stations afresh and uses the shared command slots and payload budget. No match is valid. More than 64 matches or insufficient capacity rejects that attempt without sending a CALL. `times` counts attempts, including empty selections and admission failures. Runs of one command never overlap or catch up in a burst.
* Hooks also consider stations connected before the scheduler starts. A hook is tied to the observed connection: a disconnected or replaced connection is skipped rather than sending its command to the replacement, and a connection that ends before it is observed is skipped. After lost events, only currently live connections are recovered. Connection means the WebSocket handshake, not an accepted BootNotification.
* Saturation rejects a hook with a diagnostic instead of growing an unbounded queue. Shutdown cancels scheduled calls before closing the station connections.
* Command summaries contain the id, trigger, count and status, without request payloads or answers.

## kirby-csms ctl

`kirby-csms ctl [OPTIONS] <COMMAND>` is a command-line client of the [HTTP control API](api.md#command-line-client) of a running `kirby-csms`. It starts no server, reads none of the server flags and no configuration file, and must be the first argument (`kirby-csms --json ctl ...` is a usage error). Examples and the route behind each command: [api.md](api.md#command-line-client).

### ctl options

The options apply to every `ctl` command and may stand before or after it. The `--help` of a command lists them under `Connection options`, after the command's own options.

| Flag | Env | Default | Meaning |
| --- | --- | --- | --- |
| `--url <URL>` | `KIRBY_CSMS_API_URL` | `http://127.0.0.1:9100` | Base URL of the API, `http://` or `https://`. Credentials, a query and a fragment are refused; a path prefix (a reverse proxy) is kept |
| `--token-file <FILE>` | `KIRBY_CSMS_API_TOKEN_FILE` | none | File holding the bearer token: trailing line end dropped, not empty, at most 64 KiB; a warning on unix when group or world readable |
| | `KIRBY_CSMS_API_TOKEN` | none | The bearer token itself, see below |
| `--ca-file <FILE>` | `KIRBY_CSMS_API_CA_FILE` | system roots | CA certificate(s) (PEM) that sign the API certificate; replaces the system roots. Ignored for `http://` |
| `--client-cert <FILE>` | `KIRBY_CSMS_API_CLIENT_CERT` | none | Client certificate chain (PEM) for an API started with `--api-tls-client-ca`; needs `--client-key` |
| `--client-key <FILE>` | `KIRBY_CSMS_API_CLIENT_KEY` | none | Private key (PEM) of `--client-cert`; needs `--client-cert` |
| `--timeout <SECONDS>` | `KIRBY_CSMS_API_TIMEOUT` | `60` | How long a request may take, connect included, 1 to 86400. For `call` and `bulk` the limit is at least `--timeout-ms` plus 10 s. For `events` it covers the connect and the answer head only |
| `--pretty` | | off | Indent the JSON output (always on when stdout is a terminal) |
| `-h, --help` | | | |

The token:

* There is no token flag, since flag values are visible in `ps`. `KIRBY_CSMS_API_TOKEN` and `--token-file` together are a usage error. A token is visible ASCII without spaces.
* With a token on a plain `http://` URL to a non-loopback host a warning says that it travels in clear text.
* `KIRBY_CSMS_API_TOKEN` and `KIRBY_CSMS_API_TOKEN_FILE` are also the variables the server reads for `--api-token` and `--api-token-file`. A shell that exports them and starts `kirby-csms` without `--api-listen` gets the server's usage error (exit 2), so start the server with `--api-listen` or unset them first.

### ctl commands

| Command | Flags | Route |
| --- | --- | --- |
| `health` | | `GET /v1/health` |
| `index` | | `GET /v1` |
| `stations` | | `GET /v1/stations` |
| `station <ID>` | | `GET /v1/stations/{id}` |
| `forget <ID>` | | `DELETE /v1/stations/{id}` |
| `call <ID> <ACTION>` | `--payload <JSON>` or `--payload-file <FILE>` (`-` is stdin); `--timeout-ms <MS>` (1 to 86400000) | `POST /v1/stations/{id}/calls` |
| `bulk <PATTERN> <ACTION>` | `--payload`, `--payload-file`, `--timeout-ms` as for `call`; `--only-protocol <NAME>` | `POST /v1/calls` |
| `history <ID>` | `--limit <COUNT>`, `--since <CURSOR>`, `--action <ACTION>`, `--kind <call\|result\|error\|send\|result_error>`, `--direction <in\|out>` | `GET /v1/stations/{id}/history` |
| `transactions` | `--station <ID>`, `--state <active\|stopped>`, `--since <TIME>` (RFC 3339), `--limit <COUNT>` (0 to 10000) | `GET /v1/transactions` |
| `rules list` | `--station <ID>` | `GET /v1/rules`, `GET /v1/stations/{id}/rules` |
| `rules show <ACTION>` | `--station <ID>` (required) | `GET /v1/stations/{id}/rules/{action}` |
| `rules set <ACTION>` | `--payload` or `--payload-file` (required); `--station <ID>`; `--only-protocol <NAME>` | `PUT /v1/rules/{action}`, `PUT /v1/stations/{id}/rules/{action}` |
| `rules clear <ACTION>` | `--station <ID>`; `--only-protocol <NAME>` (global rules only, excludes `--station`) | `DELETE /v1/rules/{action}`, `DELETE /v1/stations/{id}/rules/{action}` |
| `faults list` | | `GET /v1/faults` |
| `faults add <ACTION>` | `--kind <call_error\|silence\|close\|invalid_payload\|result>` (required); `--times <COUNT>` (1 to 1000000); `--station <ID>`; `--only-protocol <NAME>`; `--payload` or `--payload-file` (required for `invalid_payload` and `result`) | `POST /v1/faults` |
| `faults remove <ID>` | | `DELETE /v1/faults/{id}` |
| `faults clear` | | `DELETE /v1/faults` |
| `metrics` | | `GET /v1/metrics` |
| `events` | `--station <ID>`, `--last-event-id <ID>`, `--count <COUNT>`, `--once`, `--with-id` | `GET /v1/events` |
| `export history <ID>` | the filters of `history`; `--as <ndjson\|csv>` (default `ndjson`); `--output <FILE>` | `GET /v1/stations/{id}/history?format=` |
| `export transactions` | the filters of `transactions`; `--as <csv\|json>` (default `csv`); `--output <FILE>` | `GET /v1/transactions?format=` |
| `mcp` | | Model Context Protocol server on stdin/stdout; each tool is one of the routes above, see [api.md](api.md#mcp-server) |

- A body field is sent only when its flag is given, so the server's defaults apply otherwise. `--payload` is visible in `ps`; pass a payload that holds a secret through `--payload-file`.
- `--only-protocol` limits a bulk call, a rule or a fault to stations that negotiated a subprotocol. It sets the `protocol` field of the API. The reserved flag names of the emulator are not used by `ctl`.
- `export` writes the answer unchanged. With `--output` the file is written as a new file with mode `0600` on unix that replaces an existing file (whatever its mode), a symbolic link as the path is refused, and it is written only after the whole answer has arrived: a failed request leaves no file. A CSV transaction list that `--limit` cut prints a warning on stderr.
- Answers are limited to 64 MiB; a larger one is a transport error (exit code 3).

`events` prints one JSON line per event: the event object as the stream sends it, or with `--with-id` the line `{"id":"...","event":"...","data":{...}}`.

- `--last-event-id` resumes after an id. When the stream ends or breaks, `events` reconnects after one second with the id of the last event it printed, so no event is missed or repeated once an event with an id has been printed. Before that (and without `--last-event-id`) the server has sent no id yet, so a reconnect starts from the live stream, events sent meanwhile are lost, and `events` prints a note on stderr.
- A `resync` event (an id the server no longer holds, or a restarted server) is printed like any other.
- The answer must be an event stream (`Content-Type: text/event-stream`), otherwise `events` ends with exit code 3.
- It gives up with exit code 3 (or 1 for an error status of the API) when the first connection fails or five reconnects in a row fail, whether by a connection error, an error status other than `401`, `403` and `404` (those end the tail at once), or a stream that ends without an event. With `--once` it ends at once.
- `--count N` stops with exit code 0 after N events. A stream with no data for 60 s counts as broken.

### ctl output

- JSON is printed as the API sent it, on one line, or indented with `--pretty` and on a terminal. Characters that could drive a terminal (controls, bidirectional and invisible characters) are written as `\uXXXX` escapes, so the output stays valid JSON.
- CSV, NDJSON and metrics go to a pipe or file unchanged; on a terminal the same characters are written as `\u{XXXX}`.
- An error answer of the API goes to stderr: its JSON body on one line, or `error: the API answered HTTP 400` when the body is not JSON. Messages never contain the token.

## kirby-ocpp ctl

`kirby-ocpp ctl [OPTIONS] <COMMAND>` is a command-line client of the [emulator HTTP API](emulator-api.md#command-line-client) of a running `kirby-ocpp`, and its [MCP server](emulator-api.md#mcp-server). It starts no station, reads none of the station flags, no `OCPP_*` variable and no configuration file (`KIRBY_OCPP_CONFIG` included), and must be the first argument (`kirby-ocpp --json ctl ...` is a usage error). It shares its client with [`kirby-csms ctl`](#kirby-csms-ctl): the same TLS, token, output and event-stream rules apply.

### kirby-ocpp ctl options

The options apply to every command and may stand before or after it; the `--help` of a command lists them under `Connection options`. Each one means the same as in [ctl options](#ctl-options); only the variables and the defaults below differ.

| Flag | Env | Default |
| --- | --- | --- |
| `--url <URL>` | `KIRBY_OCPP_API_URL` | `http://127.0.0.1:9200` (the address of `--web`) |
| `--token-file <FILE>` | `KIRBY_OCPP_API_TOKEN_FILE` | none |
| | `KIRBY_OCPP_API_TOKEN` | none |
| `--ca-file <FILE>` | `KIRBY_OCPP_API_CA_FILE` | system roots |
| `--client-cert <FILE>` | `KIRBY_OCPP_API_CLIENT_CERT` | none |
| `--client-key <FILE>` | `KIRBY_OCPP_API_CLIENT_KEY` | none |
| `--timeout <SECONDS>` | `KIRBY_OCPP_API_TIMEOUT` | `60` |
| `--pretty` | | off |
| `-h, --help` | | |

* For `step` the `--timeout` limit is at least the step timeout (`--timeout-ms`, default 30000) plus 10 s.
* The token variables differ from the server's `OCPP_API_TOKEN` and `OCPP_API_TOKEN_FILE` on purpose, so a shell can hold both.

### kirby-ocpp ctl commands

| Command | Flags | Route |
| --- | --- | --- |
| `health` | | `GET /v1/health` |
| `index` | | `GET /v1` |
| `stations` | | `GET /v1/stations` |
| `station <ID>` | | `GET /v1/stations/{id}` |
| `step <ID> [STEP]` | the step as a JSON argument, or `--step-file <FILE>` (`-` is stdin), exactly one of them; `--timeout-ms <MS>` (1 to 86400000, default 30000) | `POST /v1/stations/{id}/steps` |
| `log <ID>` | `--limit <COUNT>` (1 to 1000), `--since <ID>` (an event id) | `GET /v1/stations/{id}/log` |
| `steps <PROTOCOL>` | `PROTOCOL` is `ocpp1.6`, `ocpp2.0.1` or `ocpp2.1` | `GET /v1/steps` |
| `events` | `--station <ID>`, `--last-event-id <ID>`, `--count <COUNT>`, `--once`, `--with-id`, `--type <TYPE>` (repeatable: `frame`, `log`, `state_changed`, `note`) | `GET /v1/events` |
| `mcp` | | Model Context Protocol server on stdin/stdout, see [emulator-api.md](emulator-api.md#mcp-server) |

- `step` checks that the step is a JSON object of at most 1 MiB before sending it; the API checks the rest. The step argument is visible in `ps`; pass a step that holds a secret through `--step-file`.
- `log` without `--since` prints the newest `--limit` entries (default 100), oldest first: it reads the pages of the API up to the newest entry there was when it started and keeps the last ones. The answer has the shape of the API's page, with `next_cursor` the id of the last entry printed. With `--since` it prints the first `--limit` entries after that id, as the API does.
- `events` behaves as in `kirby-csms ctl` (resume with the last printed id, five failed reconnects, `--count`, `--once`, a note on stderr when it reconnects without an id). `--type` prints only the events of the given types, for example `--type frame --type log` to leave out `state_changed`; `--count` then counts only the events of those types, and the resume id still follows every event. A `resync` or `note` event says that events were missed and is printed whatever the filter.
- The output follows [ctl output](#ctl-output); answers are limited to 64 MiB.

## Exit codes

This section is the single reference for exit codes; other pages link here.

* `2` always means a usage or configuration error found before the run starts (bad flag, bad value, invalid scenario or script file).
* `130` is SIGINT; SIGTERM ends a run with `1`.
* SIGHUP (the terminal or SSH session goes away) and closing the console window on Windows are handled like SIGTERM in both tools and in the terminal UIs: the same clean shutdown, reports and exit code.

### kirby-ocpp, plain station

No subcommand: the terminal UI, or headless mode (`--no-tui`, `--json`, no terminal). A fleet (`--count` above 1) follows the same rules.

| Code | Meaning |
| --- | --- |
| 0 | Normal shutdown (quit in the UI, SIGINT or SIGTERM in headless mode). `--print-config` (either format), `--licenses`, `version`, `completions` and `scenarios list\|show` also exit 0 |
| 1 | Headless only: the connection was lost for good (`--no-reconnect`, or `--reconnect-max-attempts` used up). The process prints `reconnect stopped (...)` with the last connect error and a hint. A fleet exits 1 when every station gave up. `run` and `suite` also exit 1 with `connection lost: ...` when that happens while a scenario is running. The UI keeps running instead |
| 2 | Usage or configuration error, including a configuration file that cannot be read or breaks a rule (the message names the file and the key), an unknown `--profile` and `--profile` without `--config`, and a `--record` file that exists (without `--record-overwrite`), cannot be created or is another file of the command |

With `--record`, exit code 1 also means the recording is incomplete (`error: the recording ... is incomplete: <reason>`); it replaces a 0 only, any other code (2, 130, ...) is kept. The same holds for `run` and `replay`.

### kirby-ocpp run

`run --scenario`, one station or a fleet.

| Code | Meaning |
| --- | --- |
| 0 | Every step passed (fleet: every station passed) |
| 1 | A step failed, the run timed out (`--timeout`), the station could not connect or boot, the connection was lost for good, or a report file could not be written (fleet: any station failed) |
| 2 | Usage or configuration error, including an invalid scenario file or an unknown `--var` |
| 130 | SIGINT. No JUnit file is written (fleet: no report files). SIGTERM exits 1 and still writes the single-station JUnit file |

### kirby-ocpp replay

| Code | Meaning |
| --- | --- |
| 0 | Every replayed CALL passed |
| 1 | A CALL failed (a timeout, a CALLERROR where the recording had a CALLRESULT, or the other way round), the run timed out (`--timeout`), the station could not connect or boot, the connection was lost for good, a report file could not be written, or the `--record` file is incomplete |
| 2 | Usage error: the recording cannot be read, is not an emulator recording of OCPP 1.6, 2.0.1 or 2.1, is of another OCPP version than the station's `--protocol`, has a `schema` newer than this build reads, holds no CALL that can be replayed, or is the `--record` file; a bad `--speed`; `--count` above 1 |
| 130 | SIGINT. No JUnit file is written |

### kirby-ocpp suite

| Code | Meaning |
| --- | --- |
| 0 | Every scenario passed (a scenario that passed on a retry counts as passed and is listed as flaky) |
| 1 | Any scenario failed, timed out or could not boot (also after its retries), or a report file could not be written |
| 2 | Usage error: no source, empty directory, invalid scenario file, `--count` above 1, a selection (`--filter`, `--skip`, `--tag`, `--skip-tag`) that leaves no scenario, `--github-annotations` with `--json`, `--summary-md` naming a scenario or report file |
| 130 | SIGINT. The running scenario ends as an `error` row (`interrupted`), the rest are `skipped`, and `--report` and `--junit` are written for what finished. SIGTERM does the same and exits 1 |

### kirby-ocpp check

| Code | Meaning |
| --- | --- |
| 0 | No step failed (warnings are allowed) |
| 1 | A step failed (the checklist shows which) |
| 2 | Usage or configuration error: no `--url`, an invalid URL, a TLS file that cannot be read, `--count` above 1 |

### kirby-ocpp state

| Code | Meaning |
| --- | --- |
| 0 | `path` printed; `show` printed the state; `reset` deleted the state or found nothing to delete |
| 1 | `show`: no state, an unusable file, or a file of a newer version; `reset`: declined at the prompt, a file of a newer version (nothing is deleted), or a file that cannot be deleted |
| 2 | Usage error: `show` or `reset` without an id, `reset` without `--yes` when stdin is not a terminal, no state directory can be determined |

### kirby-ocpp scenarios validate

| Code | Meaning |
| --- | --- |
| 0 | Every file is valid |
| 2 | At least one file is not |

### kirby-ocpp scenarios from-recording

| Code | Meaning |
| --- | --- |
| 0 | The scenario was written (warnings do not change the code) |
| 2 | The recording cannot be read, is not an emulator recording of OCPP 1.6, 2.0.1 or 2.1, has a newer `schema`, holds no command that maps to a step, or is the `--output` file; the `--output` file exists without `--overwrite` or cannot be written |

### kirby-ocpp ctl (client)

| Code | Meaning |
| --- | --- |
| 0 | The request succeeded. For `step`: the step passed (`"ok":true`). `events` stopped at `--count`, at `--once`, or when the reader of its output went away. `mcp` exits 0 when its input ends |
| 1 | The API answered with an error status (`400` `unsupported_step`, `404` `unknown_station`, `409` `station_busy`, `401`, ...). The error body is on stderr, nothing is printed to stdout |
| 2 | Usage error: an unknown command, a bad flag value, a step that is missing, given twice (argument and `--step-file`), unreadable, not JSON or not an object, a bad token or TLS file, credentials in `--url`, both token sources set, `ctl` after another argument |
| 3 | The API could not be reached or its answer is unusable: connection refused, TLS failure, no answer within `--timeout`, an answer that is not HTTP or not JSON (for `events`: not an event stream), an answer over 64 MiB, a failed write of stdout, and `events` giving up |
| 4 | `step`: the step ran but did not pass (`"ok":false`): a rejected token, a CALLERROR, an expectation that does not hold, a step timeout. The report is printed to stdout as usual |

### kirby-csms, plain server

| Code | Meaning |
| --- | --- |
| 0 | Clean shutdown |
| 1 | Runtime error, for example the listener could not bind |
| 2 | Usage or configuration error. Invalid flag combinations and a bad configuration file or profile are found before the server binds |

`--check-config` exits 0 after printing one `OK:` line, or 2 with the error; `--print-config` exits 0 with the settings, or 2 on an invalid flag combination.

### kirby-csms --script

| Code | Meaning |
| --- | --- |
| 0 | The script passed; a suite: every selected script passed |
| 1 | A step failed or timed out (`--timeout`), the server could not start, or a report file could not be written; a suite: any script failed. On SIGTERM the `--junit` file still gets one failed suite (`interrupted`) |
| 2 | Usage, configuration or script error; a suite: any file that does not load (the message names `file:line:column`), an empty directory, a selection (`--filter`, `--skip`, `--tag`, `--skip-tag`) that leaves no script, `--github-annotations` with `--json`, a `--report`, `--junit` or `--summary-md` that names a script or another output file. Nothing binds |
| 130 | SIGINT, no report. A suite: the running script ends as an `error` row (`interrupted`), the rest are `skipped`, and `--report`, `--junit` and `--summary-md` are written for what finished; SIGTERM does the same and exits 1 |

### kirby-csms --replay

| Code | Meaning |
| --- | --- |
| 0 | Every CALL was answered as recorded (CALLRESULT or CALLERROR; payloads are not compared) |
| 1 | A CALL failed, timed out or was answered differently, a replayed station disconnected or was replaced while it still had CALLs to receive, a live `StartTransaction` differed or reused an active transaction id, the run exceeded `--timeout`, the server could not start, or the `--record` file is incomplete. SIGTERM exits 1 |
| 2 | Usage error, or a recording that cannot be replayed (unreadable, incomplete, redacted CALL, several sessions of a station, a transaction id outside the top level of `RemoteStopTransaction`, more than 1024 starts of one station, a span longer than `--timeout`), or the `--record` file is the replayed file |
| 130 | SIGINT |

### kirby-csms ctl (client)

| Code | Meaning |
| --- | --- |
| 0 | The request succeeded. For `call` and `bulk`: every station answered the CALL with a CALLRESULT (the status inside the payload, such as `Rejected`, is not judged). `events` stopped at `--count`, at `--once`, or when the reader of its output went away |
| 1 | The API answered with an error status (`401`, `404`, `409`, `429`, ...). The error body is on stderr, nothing is printed to stdout |
| 2 | Usage error: an unknown command, a bad flag value, a bad or unreadable payload, token or TLS file, credentials in `--url`, both token sources set |
| 3 | The API could not be reached or its answer is unusable: connection refused, TLS failure, no answer within `--timeout`, an answer that is not HTTP or not JSON (for `events`: not an event stream), an answer over 64 MiB, a failed write of `--output` (also a symbolic link as `--output`) or of stdout, and `events` giving up |
| 4 | `call`: the station answered with a CALLERROR or did not answer in time (`"ok":false`). `bulk`: at least one result has `"ok":false` (a CALLERROR, a timeout or a station that is not connected), or the pattern matched no station (`no station matched the pattern` on stderr). The answer is printed to stdout as usual |

## Related pages

[Emulator](emulator.md) · [CSMS](csms.md) · [Scenarios](scenarios.md) · [Security](security.md) · [Architecture](architecture.md) · [Docs index](README.md)
