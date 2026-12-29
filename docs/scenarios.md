# Scenarios and scripts

Reference for the TOML files that drive unattended test runs, for anyone who tests a CSMS or a charge point from the command line or in CI.

| File | Runs in | Drives |
| --- | --- | --- |
| Scenario | `kirby-ocpp run`, `kirby-ocpp suite` | One or more emulated stations against the CSMS under test |
| Script | `kirby-csms --script` | The central system, against the stations that connect |

Both stop at the first failing step, print a PASS/FAIL/SKIP report, write a JSON report (`--report`) and a JUnit XML file (`--junit`) on request, and use the same [exit codes](configuration.md#exit-codes).

**Contents**

- [Quick start](#quick-start)
- Running: [`run`](#running-scenarios) · [`suite`](#suite-runs) · [fleet runs](#fleet-runs)
- [Scenario files](#scenario-files): [header keys](#file-header-keys) · [common step keys](#common-step-keys) · [variables](#variables) · [loops](#loops) · [expect](#expect) · [match operators](#match-operators) · [from a recording](#from-a-recording)
- [Step reference](#step-reference): [how steps run](#how-steps-run) · [OCPP 1.6 actions](#actions) · [1.6 `wait_for` conditions](#wait_for-conditions) · [OCPP 2.0.1 and 2.1 steps](#ocpp-201-scenarios) · [`expect_call`](#expect_call) · [`expect_reply`](#expect_reply) · [`manual_action`](#manual_action) · [`reply`](#reply)
- [Ready-made scenarios](#ready-made-scenarios): [built-ins](#built-in-scenarios) · [CSMS checks](#csms-checks) · [conformance family](#conformance-family) · [OCPP 2.0.1 conformance family](#ocpp-201-conformance-family)
- [CSMS scripts](#csms-scripts): [steps](#steps) · [variables and capture](#script-variables-capture-and-payload-checks)
- [Station checks](#station-checks): [run](#run-the-station-checks) · [select](#select-checks) · [prerequisites](#check-prerequisites) · [what a check changes](#what-a-check-changes-on-the-station) · [server defaults](#the-central-system-the-checks-assume) · [reports](#station-check-reports) · [checks that need a person](#checks-that-need-a-person) · [coverage](#station-check-coverage) · [try them against kirby-ocpp](#try-the-checks-against-kirby-ocpp)
- [Reports](#reports): [JSON](#json---report) · [JUnit XML](#junit-xml---junit)
- [Contracts and compatibility](#contracts-and-compatibility)

## Quick start

1. Save a scenario as `first-session.toml`:

   ```toml
   name = "first-session"
   description = "Plug in, charge 1 kWh, stop"

   [[steps]]
   action = "plug"
   connector = 1

   [[steps]]
   action = "start_tx"                 # implicitly expects status Accepted
   connector = 1
   id_tag = "KIRBY-OCPP-TAG"

   [[steps]]
   action = "wait_for"
   condition = { kind = "tx_active", connector = 1 }
   timeout_ms = 5000

   [[steps]]
   action = "meter"
   connector = 1
   wh_delta = 1000

   [[steps]]
   name = "meter values reached the CSMS"
   action = "expect_call"
   call = "MeterValues"
   direction = "out"
   match = { connectorId = 1 }
   timeout_ms = 3000

   [[steps]]
   action = "stop_tx"
   connector = 1
   reason = "Local"

   [[steps]]
   action = "unplug"
   connector = 1
   ```

2. Check it without connecting (exit 2 when a file is invalid):

   ```bash
   kirby-ocpp scenarios validate first-session.toml
   ```

   ```text
   ok first-session.toml (7 steps)
   ```

3. Run it against your CSMS. Without one at hand, start `kirby-csms --listen 127.0.0.1:9000 --no-tui` in another terminal.

   ```bash
   kirby-ocpp --url ws://127.0.0.1:9000/ocpp run --scenario first-session.toml --report report.json --junit junit.xml
   ```

   ```text
   scenario first-session
     PASS  1 plug (0 ms)
     PASS  2 start_tx (2 ms)
     PASS  3 wait_for (0 ms)
     PASS  4 meter (1 ms)
     PASS  5 meter values reached the CSMS (0 ms)
     PASS  6 stop_tx (2 ms)
     PASS  7 unplug (0 ms)
   PASSED in 7 ms
   ```

   The exit code is 0 when every step passed and 1 when one failed.

Where to go next:

| Task | Read |
| --- | --- |
| Run a ready-made scenario | `run --scenario charge-session`, see [Built-in scenarios](#built-in-scenarios) |
| Run a directory of scenarios in CI | [Suite runs](#suite-runs), [ci.md](ci.md) |
| Write a scenario for an OCPP 2.0.1 or 2.1 station | [OCPP 2.0.1 scenarios](#ocpp-201-scenarios) |
| Check what your CSMS answers | [`expect_reply`](#expect_reply), the ready-made [CSMS checks](#csms-checks) |
| Check the commands your CSMS sends | [`expect_call`](#expect_call), [`manual_action`](#manual_action) |
| Make the station answer a CSMS command in a given way | [`reply`](#reply), `set_rule` in [Actions](#actions) |
| Load-test a CSMS with many stations | [Fleet runs](#fleet-runs) |
| Script the central system side | [CSMS scripts](#csms-scripts) |
| Turn a recorded session into a scenario | [From a recording](#from-a-recording) |

## Running scenarios

```bash
kirby-ocpp [station options] run --scenario NAME_OR_FILE [--report report.json] [--junit junit.xml] [--timeout 60] [--id-tag TAG] [--var NAME=VALUE]
```

`run` connects, waits for an accepted BootNotification (any answer with [`wait_boot = "answered"`](#file-header-keys)), runs the steps, prints the report and exits with its verdict. A `run` is ephemeral: it reads and writes no state file unless `--persist` is given. The station options (`--url`, `--id`, `--protocol`, TLS flags, ...) are in [configuration.md](configuration.md).

| Option | Meaning |
| --- | --- |
| `--scenario NAME_OR_FILE` | Required. Built-in name or TOML file. An argument with a path separator, ending in `.toml`, or naming an existing file or directory is a path; a built-in only applies when no such path exists. Files must be regular files of at most 1 MiB (FIFOs and devices are refused) |
| `--report PATH` | Write the report as JSON |
| `--junit PATH` | Write a JUnit XML report |
| `--timeout SECONDS` | Overall limit, connecting included (default 60), paused while a [`manual_action`](#manual_action) waits for the operator. On expiry the running step fails with a reason that starts with `cancelled` (it may add what became of the step's command, see [How steps run](#how-steps-run)) and the rest are skipped |
| `--id-tag TAG` | Replace the idTag in the scenario (the `id_token`, 1 to 36 characters for OCPP 2.0.1, 1 to 255 for 2.1), see [Built-in scenarios](#built-in-scenarios) |
| `--var NAME=VALUE` | Set a [variable](#variables) (repeatable). A name the scenario neither declares in `[vars]`, uses as a loop counter, nor references as `${name}` is a usage error (exit 2, "unknown variable") |
| `--json` | Print events and the report as JSON lines |
| `--persist` | Keep station state in the state file |
| `-v`, `-q` | Also print the event lines / print only the verdict line |

Output: by default only the report is printed, no frame or log lines. `-v` prints them as they happen, `-q` leaves only the verdict line (and the `ACTION` prompts of [`manual_action`](#manual_action) steps), `--json` prints events and the report as JSON lines, and `--log-file` keeps the full log in a file (see [Output levels](configuration.md#output-levels)).

### Matching the OCPP version

- The scenario must be written for the OCPP version of the station (`--protocol`, default `ocpp1.6`). A file says so with the top-level key [`ocpp_version`](#file-header-keys); a file without it is a 1.6 scenario.
- A mismatch exits 2 before any connection: `scenario NAME is for OCPP 2.0.1; this station speaks ocpp1.6 (start it with --protocol ocpp2.0.1)`, or the reverse; the same for 2.1 against a 2.0.1 station and the other way round.
- When no protocol is chosen (no `--protocol`, `OCPP_PROTOCOL` or configuration file key), `run` with a file that declares `ocpp_version` speaks that version.
- A 1.6-only flag (`--rule`, `--authorization-key-encoding`, `--security-profile-fallback`) with a file that declares 2.0.1 or 2.1 exits 2: `scenario NAME is for OCPP 2.0.1, but --rule only exists for ocpp1.6 (drop --rule and the run speaks ocpp2.0.1 as the file declares)`, or `(drop --rule and start it with --protocol ocpp2.0.1)` when another protocol was chosen.
- A built-in name resolves for the station's version: `--protocol ocpp2.0.1 run --scenario charge-session` runs the 2.0.1 `charge-session`, `--protocol ocpp2.1` the 2.1 one. `--connector` is then the EVSE and `--id-tag` the `id_token` of the built-in; a file keeps the EVSE and token it names, unless `--id-tag` is given.
- Reports and the JUnit file carry the station's version, also when the station never booted.
- `kirby-ocpp scenarios list` and `scenarios show NAME` follow `--protocol` the same way. `scenarios validate` accepts files of either version and names the version in its summary line only when it is not 1.6.

### Failures and exit codes

- A bad scenario file (parse error, unknown field) exits 2 before any connection.
- If the station cannot connect or the BootNotification is not accepted before `--timeout`, there is no step report: the error goes to stderr, no `--report` file is written, the JUnit file (if requested) holds one errored `setup` case, and the exit code is 1.

| Exit code | Meaning |
| --- | --- |
| 0 | Every step passed |
| 1 | A failed step, a timeout, a setup error or an unwritable report |
| 2 | Usage error |
| 130 | SIGINT |

The full table is in [configuration.md](configuration.md#kirby-ocpp-run).

## Suite runs

```bash
kirby-ocpp [station options] suite [SOURCE...] [--all-builtins] [--report suite.json] [--junit junit.xml] [--timeout 60] [--fail-fast] [--var NAME=VALUE]
  [--filter GLOB] [--skip GLOB] [--tag TAG] [--skip-tag TAG] [--retries N] [--jobs N]
  [--github-annotations] [--summary-md summary.md]
```

`suite` runs many scenarios, by default one after another, each on a fresh station (see [Suite mode](emulator.md#suite-mode)).

- SOURCE is a file, a directory (`*.toml` directly inside, sorted by name; an empty directory is a usage error) or a built-in name. An existing path or an argument that looks like a path wins over a built-in of the same name. At least one SOURCE or `--all-builtins` is required.
- All scenarios are loaded first: a bad file exits 2 before any connection.
- Every scenario must be written for the OCPP version of the station (`--protocol`). A file for another version, also one inside a directory, exits 2 before any connection with a message that names the file. Built-in names and `--all-builtins` select the built-ins of the station's version. The suite report and the JUnit file carry that version.
- A file named twice, or a file plus its directory, runs once (by canonical path).
- Scenario names that appear twice get their source appended in the output and the reports (`name (path)`).
- A `--var` that a scenario does not use is ignored with a `warning:` line on stderr per scenario.

| Option | Meaning |
| --- | --- |
| `--all-builtins` | Also run every built-in scenario except `finish-session`, which needs a running transaction |
| `--timeout SECONDS` | Per scenario, connecting included (default 60); paused while a [`manual_action`](#manual_action) waits for the operator |
| `--fail-fast` | Stop after the first failed scenario; the rest are reported as SKIP |
| `--var NAME=VALUE` | Variable for every scenario, as in `run` |
| `--report PATH` | Write the suite summary as JSON |
| `--junit PATH` | Write one JUnit file with a `<testsuite>` per scenario (skipped scenarios are left out; a scenario whose station never booted is one errored `setup` case) |
| `--json` | Print events and one `report` line per scenario that ran, then the summary |
| `--filter GLOB`, `--skip GLOB`, `--tag TAG`, `--skip-tag TAG` | Select scenarios, see [Selecting scenarios](#selecting-scenarios) |
| `--retries N` | Run a failed scenario again, see [Retries](#retries-and-flaky-scenarios) |
| `--jobs N` | Run scenarios in parallel, see [Parallel jobs](#parallel-jobs) |
| `--github-annotations`, `--summary-md PATH` | CI output, see [GitHub annotations and summary](#github-annotations-and-summary) |

### Selecting scenarios

The selection applies to the loaded scenarios (every source is loaded and validated first), in this order:

1. `--filter GLOB` (repeatable): keep scenarios whose `name` matches any glob. Without `--filter` everything is kept. `*` stands for any run of characters (also none), `?` for exactly one, everything else matches itself, case-sensitively. The glob is matched against the scenario `name`, not the file name. A glob that contains a comma is one glob (the flag is not comma-separated).
2. `--skip GLOB` (repeatable): drop scenarios whose name matches any glob.
3. `--tag TAG` (repeatable): keep scenarios whose top-level `tags` contain every given tag. A scenario without tags never matches a `--tag`.
4. `--skip-tag TAG` (repeatable): drop scenarios that carry any given tag.

Scenarios left out are not part of the run: they do not appear in the output or the reports, and `total` counts only the selected ones. The remaining scenarios keep the order of the sources. A selection that leaves nothing exits 2 with `the selection ... matches none of the N scenarios`; nothing connects. `--fail-fast` and `--var` warnings apply to the selected scenarios.

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp suite scenarios/ --tag smoke --skip-tag slow --skip 'wip-*'
```

### Retries and flaky scenarios

`--retries N` (0 to 10, default 0) runs a scenario that failed, timed out or could not boot again, up to N more times. Every attempt gets a fresh station with the same station id; a retry never starts after a signal. The scenario `status` is the status of the last attempt: `passed` when a retry passed, `failed` or `error` when every attempt failed. A scenario that passed after at least one failed attempt is flaky: it counts as passed and does not change the exit code, but it is visible:

- Text output: `RETRY name: reason (attempt 1 of 3)` after each failed attempt that is followed by another, `PASS name (1.2 s, flaky: passed on attempt 2)` for the pass, `FAIL name: reason (after 3 attempts)` when the last attempt failed too, and `, FLAKY: a, b` in the summary line.
- JSON summary: top-level `retries` (the `--retries` value) and `flaky_names`; every `scenarios` entry has `attempts` (attempts made, `0` for a skipped scenario), `flaky` (boolean) and `attempt_results` (one `{attempt, status, duration_ms, message}` per attempt, oldest first; `message` only for a failure, the reason of its `FAIL` or `ERROR` line, such as `step 2 heartbeat: reason`). `duration_ms`, `started_at` (first attempt) and `report` describe the last attempt only, and `counts` count final statuses.
- JUnit: with `--retries` above 0 every `<testsuite>` gets the property `attempts`, and `flaky` with value `true` for a flaky pass. Each failed earlier attempt becomes a `<flakyFailure>` (a step failure) or `<flakyError>` (the station never booted) on the test case of its first failed step, or on the first case. When the final attempt failed too, the same data is written as `<rerunFailure>` / `<rerunError>`. These are the Maven Surefire elements, which common CI reporters turn into "flaky" markers. Test case names, `classname` and the counts describe the last attempt, so history by name keeps working.
- `--github-annotations` prints a `::warning` for a flaky pass.

### Parallel jobs

`--jobs N` (1 to 16, default 1) runs up to N scenarios at the same time; with fewer scenarios than jobs only that many slots are used. Each scenario still runs on its own station with no state on disk. Slot 1 uses the station id as given, slot 2 the id with `-2` appended, slot 3 `-3`, and so on, so two running stations never share an id and a central system sees distinct charge points (`CP-1`, `CP-1-2`, ...). A central system that allows only listed ids must list them. Scenarios start in selection order as slots free up.

- Reports and summaries list the scenarios in the order of the selection, whatever order they finish in. Only the progress lines (`PASS`, `FAIL`, `RETRY`) appear in completion order; every line is written whole. `-v` event lines of parallel stations interleave line by line.
- Each scenario keeps its own `--timeout`. `--fail-fast` stops starting new scenarios after the first final failure; scenarios already running finish.
- With more than one slot in use and scenarios that wait for an operator ([`manual_action`](#manual_action)) in the selection, `suite` prints `warning: 3 scenarios wait for an operator; --jobs 1 keeps their prompts apart` on stderr before it starts; the run is not affected.

### GitHub annotations and summary

`--github-annotations` prints one workflow command per failed scenario and one per flaky pass to stdout, after the last scenario finished and before the `suite:` line, in selection order:

```text
::error file=scenarios/blocked-tag.toml,line=8,title=blocked-tag::step 2 authorize: expected status Blocked, got Accepted
::warning file=scenarios/wobbly.toml,line=2,title=wobbly::flaky: passed on attempt 2 after a failure (step 1 heartbeat: timeout)
```

- `file` is the scenario file (omitted for built-ins).
- `line` is the line of the `[[steps]]` header of the failed step, only when every step of the file is its own `[[steps]]` table (a file with `repeat` has none).
- `title` is the scenario name; the message is the first failing step and its reason (the setup error for a scenario that never booted).
- `%`, CR and LF are escaped as the workflow command syntax requires, `:` and `,` also in `file` and `title`. Control characters and invisible marks in station-controlled text are written as `\u{XXXX}`.
- It cannot be combined with `--json` (exit 2): a JSON stream must stay machine-readable.
- It is a plain switch instead of a `--format` value because `--format` is reserved for choosing the report format of every command; the workflow commands are extra lines next to the usual output.

`--summary-md PATH` writes a Markdown summary: a headline (`7 of 8 scenarios passed, 1 failed, 1 flaky (9.0 s).`) and a table with scenario, status (`flaky` for a flaky pass), time, attempts and the failure message. The message is clipped to 300 characters; `|`, `<`, `>`, `&`, control characters and the Markdown specials `[ ] ( ) ! * _ ~ \` and `@` are neutralized, so server text cannot render images, links or mentions. The summary holds names, statuses, durations and failure messages only. `PATH` must not be a scenario, `--report` or `--junit` file (exit 2). When the environment variable `GITHUB_STEP_SUMMARY` names a file, the same text is also appended to it, with or without the flag, so a plain `suite` step in a workflow adds its table to the job summary.

### Output and exit codes

Text output, one line per scenario, then the summary:

| Line | When |
| --- | --- |
| `ACTION name [station]: ...` | A [`manual_action`](#manual_action) waits (also with `-q`) |
| `PASS name (1.2 s)` | The scenario passed |
| `FAIL name: step N step-name: reason` | The first failing step, N counted from 1; a reason that starts with the step name does not repeat it |
| `ERROR name: reason` | The station never booted, or the run was cut short |
| `SKIP name` | Not started |
| `suite: 7/8 scenarios passed, FAILED: a, b` | Summary; `, SKIPPED: ...` when some were skipped |

The JSON summary (`--report`, and the last line under `--json`):

```json
{"type":"suite_report","schema":1,"ocpp_version":"1.6","tool_version":"0.9.0","started_at":"...","status":"failed","counts":{"passed":7,"failed":1,"error":0,"skipped":0},"passed":false,"total":8,"passed_count":7,"failed":["a"],"failed_names":["a"],"error_names":[],"flaky_names":[],"retries":0,"skipped":[],"scenarios":[{"name":"a","scenario":"a","status":"failed","ocpp_version":"1.6","source":"a.toml","station":"CP-001","started_at":"...","duration_ms":1200,"attempts":1,"flaky":false,"attempt_results":[{"attempt":1,"status":"failed","duration_ms":1200,"message":"..."}],"report":{...}}],"duration_ms":9000}
```

`status` is `passed`, `failed`, `error` (never booted, or cut short; carries `error` instead of `report`) or `skipped`. Field meanings: [Reports](#reports).

Exit codes: 0 only if every scenario passes, 1 if any does not, 2 for a usage error. On SIGINT and SIGTERM the running scenario is stopped, the rest are `skipped`, and the reports are written for what finished. The full table is in [configuration.md](configuration.md#kirby-ocpp-suite).

A CI job that tests the CSMS under test with the emulator, and the emulator with a scripted CSMS (more recipes: [ci.md](ci.md)):

```bash
kirby-csms --listen 127.0.0.1:9000 --no-tui --script csms-script.toml --junit csms-junit.xml &
CSMS=$!
kirby-ocpp --url ws://127.0.0.1:9000/ocpp suite scenarios/ --junit junit.xml --report suite.json
status=$?
wait $CSMS || status=1
exit $status
```

## Fleet runs

With `--count N` (above 1) the same scenario runs on all N stations at once; see [Fleet mode](emulator.md#fleet-mode) for ids and staggering.

```bash
kirby-ocpp --url ws://localhost:9000/ocpp --id 'CP-{n}' --count 20 --stagger-ms 50 \
  run --scenario charge-session --report out.json --junit fleet.xml
```

- Output: one report per station, each line tagged `[CP-1] ...` (JSON reports carry a `"station"` field), then one aggregate line: `fleet: 3/3 stations PASSED`, or `fleet: 2/3 stations passed, FAILED: CP-2`.
- Load statistics follow the aggregate line (not with `-q`, which prints the aggregate line alone; `--json` carries them in `load` of the report): `load: 20/20 booted in 1.3 s, 180 CALLs, round trip p50 4.2 ms, p95 11.3 ms, max 38.0 ms, 0 CALLERRORs, 0 timeouts, 0 disconnects, 0 reconnects`. "booted in" is the time from the start of the run until the last station got its BootNotification `Accepted`; the round trip is from the moment a CALL the station sent was on the wire until its answer arrived. The figures cover the scenario run, not the shutdown after it. See [Load statistics](#load-statistics).
- `--timeout` covers the whole fleet, stagger included.
- `--report out.json` writes one file per station: `out.CP-1.json`. Characters of the id other than letters, digits, `-` and `_` become `_`, so ids that differ only in such characters would share a file.
- `--junit fleet.xml` writes one file for the whole fleet, with a suite named `scenario [CP-1]` per station.
- Exit code: 0 only if every station passes; see [configuration.md](configuration.md#kirby-ocpp-run). After an interruption no report files are written.

With `--json` the aggregate is one line:

```json
{"type":"fleet_report","schema":1,"ocpp_version":"1.6","tool_version":"0.9.0","scenario":"charge-session","source":null,"started_at":"...","duration_ms":4200,"status":"passed","counts":{"passed":3,"failed":0,"error":0,"skipped":0},"passed":true,"total":3,"passed_count":3,"failed":[],"failed_names":[],"error_names":[],"stations":[{"station":"CP-1","schema":1,"ocpp_version":"1.6","tool_version":"0.9.0","scenario":"charge-session","source":null,"started_at":"...","duration_ms":4100,"status":"passed","passed":true}, ...]}
```

A station that never booted has `"status": "error"`, `"passed": false` and an `"error"` text.

### Load statistics

The JSON `fleet_report` carries `load` for the whole fleet, and each entry of `stations` carries `load` for its station. Every key is always present; a value that is not known is `null`.

| Key | Fleet | Station | Meaning |
| --- | --- | --- | --- |
| `stations`, `connected`, `accepted` | yes | | Stations in the run; how many connected; how many got BootNotification `Accepted` |
| `ramp_up_ms` | yes | | `connected_max` (start until the last station connected), `accepted_p50`, `accepted_p95`, `accepted_max` (start until each station was accepted) |
| `connected_ms`, `accepted_ms` | | yes | Start until the station first connected, and until its first `Accepted` |
| `calls` | yes | yes | CALLs the station sent: `sent`, `results` (CALLRESULT), `errors` (CALLERROR), `timeouts` (no answer within the call timeout), `closed` (the connection closed while waiting), `rtt_ms` (`p50`, `p95`, `max` of the round trip, in milliseconds) and `by_action` (the same per action, sorted by name; after 64 action names the rest is counted under `other`) |
| `disconnects`, `reconnects` | yes | yes | Connections lost (also by a manual disconnect or a reset), and connections made after the first |

Answers the station gives to commands of the CSMS are not counted. `max` is exact; `p50` and `p95` come from a histogram with four buckets per doubling of the time, so they are accurate to about 19% (never above `max`). Memory stays bounded however long the run takes.

## Scenario files

A scenario file has a `name`, an optional `description` and a list of `[[steps]]` (at least one). Unknown fields anywhere are rejected when the file is loaded, with the step number, the file position and, for a likely typo, a suggestion:

```text
scenario.toml:12:1: invalid scenario: step 3: action `heartbeat`: unknown variant `heartbaet`, ...; did you mean `heartbeat`?
```

### File header keys

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `name` | string | required | Scenario name, not empty. Reports, `--filter` and `--skip` use it |
| `description` | string | empty | Free text |
| `vars` | table | none | [Variables](#variables) |
| `steps` | array of tables | required | The steps, at least one |
| `ocpp_version` | string | `"1.6"` | Protocol the file is written for: `"1.6"`, `"2.0.1"` or `"2.1"`. A scenario without the key is a 1.6 scenario. Any other value is a load error (`this build supports OCPP 1.6, 2.0.1 and 2.1 only`, naming the value). A CSMS script takes the same values (its steps are protocol-neutral) and its report names the declared version; a script without the key reports `1.6`. See [OCPP 2.0.1 scenarios](#ocpp-201-scenarios) |
| `schema` | integer | `1` | Version of the file format. Any other value is a load error (`unsupported schema N`) |
| `tags` | array of strings | none | Free-form labels. Each entry must be a string (any other type is a load error); the text is not checked further. `suite --tag` and `--skip-tag` select on them (exact, case-sensitive match); built-in scenarios have none |
| `wait_boot` | string | `"accepted"` | Scenarios only: when step 1 runs on a station that `run` and `suite` connect. `"accepted"`: once the central system accepted the BootNotification. `"answered"`: once the first BootNotification got any answer (`Accepted`, `Pending` or `Rejected`), for scenarios that check a central system that does not accept the station at once. Any other value is a load error. Fleet runs (`--count`) honor it for every station. The terminal UI and the HTTP API start scenarios on a station that is already connected and ignore it |

- Scenarios and [CSMS scripts](#csms-scripts) reject every other top-level key; a script also rejects `wait_boot`.
- The version keys are read and checked before anything else, so a file written for a later version fails with `unsupported schema N` or `this build supports OCPP 1.6, 2.0.1 and 2.1 only` even when it also uses keys this build does not know. A value of the wrong type fails with a plain message such as `` `schema` must be an integer``.
- The version picks the grammar. A file is read as 1.6 or as 2.x (2.0.1 and 2.1 share one grammar) and never as a mix: there is no fallback, so a 1.6 mistake in a 2.0.1 or 2.1 file is reported as a mistake, not guessed at.
- Reserved step keys: `evse` and `id_token` belong to OCPP 2.x steps. In a 1.6 file (no `ocpp_version`, or `"1.6"`) any step that uses them fails to load with ``action `x`: `evse` is reserved for OCPP 2.x steps; not supported in this build (use `ocpp_version = "2.0.1"` for OCPP 2.0.1 scenarios)``. A CSMS script rejects them the same way.

### Common step keys

Every step has `action` plus the fields of that action ([Step reference](#step-reference)). Fields without a default are required. Any step may also have:

| Key | Meaning |
| --- | --- |
| `name` | Label in reports. An empty or blank `name` counts as absent; the default label is derived from the action (see `label` in [JSON](#json---report)) |
| `expect` | Assert the outcome of a step that sends a command, see [Expect](#expect) |
| `capture` | Store values of the step's answer in variables, see [Variables](#variables); valid only on the steps listed there |

### Variables

An optional `[vars]` table at the top of the file declares variables: strings, numbers and booleans only (objects, arrays and dates are a load error). Names match `[A-Za-z_][A-Za-z0-9_]*`. `station_id` (the station's id) and `index` (its place in a fleet: 1 for a single station, `--first-index` plus the position in a fleet run) are built in and cannot be redefined.

```toml
name = "tagged-session"

[vars]
tag = "KIRBY-OCPP-A"
wh = 500

[[steps]]
action = "data_transfer"
vendor_id = "com.example"
message_id = "hello-${station_id}"      # text inside a longer string
capture = { token = "/data" }          # store a value of the answer

[[steps]]
action = "send_raw"
call = "DataTransfer"
payload = { vendorId = "com.example", data = "${token}", messageId = "n${index}" }

[[steps]]
action = "authorize"
id_tag = "${tag}"
```

**Substitution**

- `${name}` is replaced right before the step runs, so a variable captured by an earlier step is visible. An unknown variable, a malformed `${` or a bad result fails that step with a message naming the variable.
- A string that is exactly `${name}` takes the variable's JSON type (`connectorId = "${n}"` sends a number when `n` is a number).
- Inside longer text the variable becomes text: strings without quotes, booleans as `true` or `false`, and numbers as written on the command line (`--var n=1.50` gives `1.50`, `--var n=1e3` gives `1e3`); a number declared in `[vars]` prints in its canonical form (`1.5`). An exact `"${n}"` still sends the number as a JSON number. An object or array inside longer text is an error.
- `$${` is a literal `${`.
- One substitution may produce at most about 1 MiB (serialized); a larger result fails the step.
- Values that come from the CSMS (captured variables, answers) are cut to about 200 characters in failure reasons.

**Which fields**

- Substituted: the JSON of `payload`, `match`, `result` and `error`, `expect.status`, `expect.payload`, and the string fields `id_tag`, `call`, `vendor_id`, `message_id`, `data`, `info`, `tech_info`, `event_type`, `rule`.
- Never substituted: the typed fields `connector`, `reason`, `status`, `error_code`, `wh_delta`, `ms`, `timeout_ms`, `condition`, `direction`, `validate`, `times`, `delay_ms`, `must_fire`. A variable cannot make a connector number or a timeout.
- A placeholder in `id_tag` is checked at load time as plain text (at most 20 characters), and the substituted value again when the step runs.
- `rule`, `event_type` and the `call` of `clear_rules` with a `${name}` placeholder are validated only when the step runs; text that only contains `$${` escapes is validated at load time after unescaping.

**Capture**

`capture = { name = "/json/pointer" }` stores the value at a [JSON pointer](https://www.rfc-editor.org/rfc/rfc6901) of the step's raw answer after the step ran.

- Valid on `send_raw`, `data_transfer` (the CALLRESULT payload), `expect_call` and `manual_action` (the payload of the matched CALL); in a 2.x file on more steps (see [OCPP 2.0.1 scenarios](#ocpp-201-scenarios)). A load error elsewhere.
- An empty pointer captures the whole answer. A missing pointer fails the step.
- The captured value keeps its JSON type and may be an object or array (usable only as a whole `"${name}"` value).

**Command line**

`kirby-ocpp run --var NAME=VALUE` (repeatable) overrides `[vars]`. `true`, `false` and numbers keep their type, everything else is a string. Setting `station_id` or `index`, a bad name, or a name the scenario never uses (see [Running scenarios](#running-scenarios)) is a usage error (exit 2). In a fleet run every station gets the same `--var` values and its own `index` and `station_id`.

### Loops

`action = "repeat"` runs nested steps several times. Nested steps are written as `[[steps.steps]]` (one more `steps` per nesting level) and are normal steps, including further `repeat` steps.

```toml
name = "plug-cycles"

[[steps]]
action = "repeat"
count = 3
name = "cycle"

  [[steps.steps]]
  action = "plug"
  connector = 1

  [[steps.steps]]
  action = "data_transfer"
  vendor_id = "demo"
  data = "cycle ${i} (${i0})"

  [[steps.steps]]
  action = "unplug"
  connector = 1
```

- **Keys.** `count` is an integer from 1 to 1000. `steps` must not be empty. A `repeat` step takes only `action`, `count`, `var`, `steps` and `name`; `expect` and `capture` on it are load errors (put them on the nested steps). Unknown fields are load errors.
- **Limits.** Loops nest up to 3 levels deep. The scenario may run at most 10000 steps in total after expansion (a `repeat` with `count = 100` around 5 steps is 500); a larger scenario is refused when the file loads, with an error naming the scenario and the limit.
- **Counters.** Inside a loop `${i}` is the 1-based and `${i0}` the 0-based iteration. A nested loop uses the same names and shadows the outer ones. Set `var = "round"` on a loop to name its counter `${round}` / `${round0}` instead, so an inner loop can still read the outer counter. Counters are ordinary variables, so an exact `"${i}"` keeps its number type; use text like `"TAG-${i}"` for an `id_tag`. Typed fields (`connector`, `ms`, ...) cannot use variables.
- **Reserved names.** A `[vars]` entry or a `capture` name equal to a counter name used by any `repeat` of the scenario (`i`, `i0`, or the `var` name and its `0` twin) is a load error. A `var` must be a valid variable name and not `station_id` or `index`.
- **Capture.** `capture` inside a loop overwrites the variable on every iteration; later steps see the latest value.
- **Report shape.** Loops are expanded, so the report, `--report` JSON and JUnit stay flat. The `repeat` step itself has no row; every executed step has one, named `<name> [<n>]` with the iteration path (`plug [2]`, in a nested loop `plug [2.3]`). `index` counts the expanded steps from 0, and the TUI Scenarios tab lists them the same way. Steps outside loops keep their plain name.
- **Failure.** A failing step stops the whole scenario: the rest of the iteration and all later iterations and steps are reported as `skipped` (never more rows than the 10000 step cap). Cancelling and `--timeout` behave as for flat steps: the step in flight fails with a reason that starts with `cancelled` (see [How steps run](#how-steps-run)), the rest is skipped.

### Expect

`expect = { status = "...", payload = {...}, error = true }` asserts the outcome of a step that sends a command. All keys are optional:

| Key | Meaning |
| --- | --- |
| `status` | The `status` of the answer must equal this (for `authorize`, the idTag status; for `start_tx`, `Accepted` or the rejection status). A step whose outcome carries no status, such as `stop_tx` or `heartbeat`, fails with `expected status X, but the outcome carries none` |
| `payload` | The CALLRESULT payload must contain this subset ([match operators](#match-operators) allowed). Only steps that return the raw answer have one, for example `send_raw` and `data_transfer`; elsewhere the step fails |
| `error` | The step must fail with a station error (for example a CALLERROR or a timeout). If it succeeds the step fails. Combined with `status` or `payload` it is a load error (`error = true` excludes them) |

- `authorize` and `start_tx` imply `status = "Accepted"` unless the step sets another status, so a rejected tag stops the scenario; set `expect = { status = "Blocked" }` to test rejection.
- `expect` on `sleep`, `wait_for` and `expect_call` is accepted but has no effect; on `reply` it has no effect either. On `expect_reply` and `manual_action` it is a load error.

### Match operators

`match` of `expect_call`, `manual_action` and `expect_reply`, `expect.payload`, and in [CSMS scripts](#csms-scripts) `payload_contains` and `expect_payload`, compare by subset: objects by key, arrays element by element with equal length, everything else by equality. Where a value cannot be known in advance, write an operator object instead: an object whose keys all start with `$`. All its operators must hold.

| Operator | Matches |
| --- | --- |
| `{ "$exists" = true }` / `false` | The key is present (any value) / absent. Only as the value of an object key |
| `{ "$type" = "integer" }` | A value of that JSON type: `string`, `integer`, `number` (integers too), `boolean`, `object`, `array`, `null` |
| `{ "$gt" = 0 }`, `$gte`, `$lt`, `$lte` | A number that compares so with the operand |
| `{ "$in" = ["Accepted", "Pending"] }` | A value equal to one of the elements |
| `{ "$ne" = "Rejected" }` | A present value that differs from the operand |
| `{ "$datetime" = true }` | A string in RFC 3339 form (`2026-11-29T10:00:00Z`) |
| `{ "$contains" = [p, ...] }` | An array in which each of the 1 to 64 patterns matches a different element, in any order; more elements are allowed |
| `{ "$size" = 4 }`, `{ "$size" = { "$lte" = 4 } }` | An array of that length; the table form takes `$gt`, `$gte`, `$lt` and `$lte` |
| `{ "$every" = p }` | An array whose every element matches the pattern; an empty array matches (add `"$size" = { "$gt" = 0 }` for "not empty") |
| `{ "$or" = [p, q, ...] }` | A value that matches any of the 2 to 16 patterns. As the value of an object key, a branch may be `{ "$exists" = false }`: `attributeType = { "$or" = [{ "$exists" = false }, "Actual"] }` |

- Combine them: `interval = { "$type" = "integer", "$gte" = 10 }`, `localAuthorizationList = { "$size" = { "$gt" = 0 }, "$every" = { idTokenInfo = { "$exists" = true } } }`.
- An unknown operator, an operand of the wrong kind or an object that mixes `$` keys and plain keys fails when the file loads, so `scenarios validate` finds it.
- An operand of `$gt`, `$gte`, `$lt`, `$lte`, `$in` or `$type` can be a variable written as exactly `"${name}"`: it takes the variable's JSON value (`interval = { "$gte" = "${min_interval}" }` with `--var min_interval=10`), and an operand of the wrong kind then fails the step. The operands of `$contains`, `$size`, `$every` and `$or` are never a variable as a whole; the patterns inside them may hold `${name}` values like any other pattern.

### From a recording

`kirby-ocpp scenarios from-recording FILE -o session.toml` writes the commands of a session recorded with `--record` as a scenario. The file uses the version-neutral step names `start_session` and `stop_session` (the aliases of `start_tx` and `stop_tx`; reports label them `start_tx` and `stop_tx`), loads like any other scenario and passes `scenarios validate`. A recording of an OCPP 2.0.1 or 2.1 station gives a file with that `ocpp_version` and the 2.x steps. What converts, what is skipped and why: [Emulator](emulator.md#converting-a-recording-into-a-scenario).

## Step reference

### How steps run

Steps that send a CALL (`start_tx`, `send_raw`, ...) finish when the CSMS has answered or the call timed out (`--call-timeout-ms`). Their command runs only once no other CALL is queued or waiting for an answer, so its CALLs go out right away. A run that is stopped before then (`--timeout`, a signal, the terminal UI) withdraws it: the step fails with `cancelled; the command was withdrawn before it was sent`, and the station never runs it. A command that already went out keeps running, and the reason says so: `cancelled; the command was already sent and still runs, its answer applies`.

### Actions

The OCPP 1.6 grammar: a file without `ocpp_version`, or with `"1.6"`. A file with `ocpp_version = "2.0.1"` or `"2.1"` uses the steps in [OCPP 2.0.1 scenarios](#ocpp-201-scenarios).

**Connection and registration**

| Action | Fields | What it does |
| --- | --- | --- |
| `connect`, `disconnect`, `reconnect` | none | Control the WebSocket |
| `boot` | none | Send BootNotification |
| `heartbeat` | none | Send Heartbeat |

**Charging session**

| Action | Fields | What it does |
| --- | --- | --- |
| `plug`, `unplug` | `connector` (1 or more) | EV plugs in or out |
| `authorize` | `id_tag` | Send Authorize; implicitly expects `Accepted` |
| `start_tx` (alias `start_session`) | `connector`, `id_tag` | Send StartTransaction; implicitly expects `Accepted` |
| `stop_tx` (alias `stop_session`) | `connector`, `reason` (default `Local`), optional `id_tag` | Send StopTransaction |
| `meter` | `connector`, `wh_delta` (default 1000) | Advance the meter and send MeterValues |

**Connector status and faults**

| Action | Fields | What it does |
| --- | --- | --- |
| `status` | `connector`, `status` | Set the connector status |
| `fault` | `connector`, `error_code`, optional `info` | Inject a fault (connector goes `Faulted`) |
| `clear_fault` | `connector` | Clear it |

**Waiting and flow**

| Action | Fields | What it does |
| --- | --- | --- |
| `sleep` | `ms` (at most 86400000) | Wait |
| `wait_for` | `condition`, `timeout_ms` (default 5000) | Wait until the station snapshot satisfies the condition, see [wait_for conditions](#wait_for-conditions) |
| `repeat` | `count`, optional `var`, nested `steps` | Run the nested steps `count` times, see [Loops](#loops) |

**Checking the CSMS**

| Action | Fields | What it does |
| --- | --- | --- |
| `expect_call` | `call`, optional `direction` (`in`/`out`) and `match`, `timeout_ms` (default 5000) | Wait for a CALL frame (on 2.1 also a SEND), see [expect_call](#expect_call) |
| `expect_reply` | `call`, optional `request`, `match`, `error`, `error_code`, `within_ms`, `timeout_ms` (default 5000) | Wait for the CSMS answer to a CALL the station sent, see [expect_reply](#expect_reply) |
| `manual_action` | `text`, `call`, optional `match`, `example`, `timeout_ms` (default 300000) | Ask the operator to make the central system send a command, then wait for it, see [manual_action](#manual_action) |

**Sending messages**

| Action | Fields | What it does |
| --- | --- | --- |
| `send_raw` | `call`, `payload` (default `{}`), `validate` (default `true`) | Send any CALL; `validate = false` skips the schema check so malformed requests can be tested |
| `data_transfer` | `vendor_id`, optional `message_id`, `data` | Send DataTransfer |
| `security_event` | `event_type`, optional `tech_info` | Send SecurityEventNotification; the event type (case-insensitive, one of the whitepaper's 21 names) is checked when the file loads |
| `request_certificate` | none | Security Whitepaper: key pair, CSR and `SignCertificate` |

**Shaping the station's answers**

| Action | Fields | What it does |
| --- | --- | --- |
| `set_rule` | `rule` | Add a [response rule](emulator.md#response-rules), for example `"Reset=reject*2"` |
| `clear_rules` | optional `call` | Remove the rule of one command, or all rules when omitted |
| `reply` | `call`, exactly one of `result` and `error`, optional `times` (default 1), `delay_ms` (default 0), `must_fire` (default `false`) | Answer the next CSMS CALL(s) of that command with a scripted CALLRESULT or CALLERROR, see [reply](#reply) |

**Value sets**

| Field | Values |
| --- | --- |
| `status`, and connector statuses in `wait_for` | `Available`, `Preparing`, `Charging`, `SuspendedEVSE`, `SuspendedEV`, `Finishing`, `Reserved`, `Unavailable`, `Faulted` |
| `error_code` | `ConnectorLockFailure`, `EVCommunicationError`, `GroundFailure`, `HighTemperature`, `InternalError`, `LocalListConflict`, `NoError`, `OtherError`, `OverCurrentFailure`, `PowerMeterFailure`, `PowerSwitchFailure`, `ReaderFailure`, `ResetFailure`, `UnderVoltage`, `OverVoltage`, `WeakSignal` |
| `reason` | `EmergencyStop`, `EVDisconnected`, `HardReset`, `Local`, `Other`, `PowerLoss`, `Reboot`, `Remote`, `SoftReset`, `UnlockCommand`, `DeAuthorized` |

### wait_for conditions

`condition = { kind = "...", ... }` in a 1.6 file:

| `kind` | Extra fields | Holds when |
| --- | --- | --- |
| `connected` | none | The WebSocket is connected |
| `disconnected` | none | The WebSocket is disconnected |
| `registration` | `status` (`Accepted`, `Pending`, `Rejected`) | The last BootNotification got that status |
| `connector_status` | `connector`, `status` | The connector has that status |
| `tx_active` | `connector` | A transaction acknowledged by the CSMS is running |
| `tx_idle` | `connector` | No transaction on the connector |
| `no_pending_messages` | none | No transaction messages are queued for delivery |

`timeout_ms` must be between 1 and 86400000. The step fails on timeout. The conditions of a 2.x file are listed in [OCPP 2.0.1 scenarios](#ocpp-201-scenarios).

### OCPP 2.0.1 scenarios

`ocpp_version = "2.0.1"` selects the 2.0.1 grammar: EVSE numbers start at 1, tokens are `id_token` plus `type`, and `reason` and `state` use the 2.0.1 names. A scenario without `ocpp_version` is never run on a 2.0.1 station.

```toml
name = "charge-and-stop"
ocpp_version = "2.0.1"
tags = ["smoke"]

[[steps]]
action = "boot"

[[steps]]
action = "plug"
evse = 1

[[steps]]
action = "start_tx"                 # alias: start_session
evse = 1
id_token = "TAG-1"
capture = { tx = "/transaction_id" }   # status, transaction_id and evse of the answer

[[steps]]
action = "set_variable"
component = "OCPPCommCtrlr"         # a name, or { name = "...", instance = "...", evse = 1 }
variable = "HeartbeatInterval"
value = 30                          # numbers and booleans are sent as text

[[steps]]
action = "wait_for"
condition = { kind = "tx_active", evse = 1 }

[[steps]]
action = "stop_tx"                  # alias: stop_session
evse = 1
```

**OCPP 2.1.** `ocpp_version = "2.1"` reads the same grammar and runs on a station started with `--protocol ocpp2.1`. What differs from 2.0.1:

- `id_token` may have up to 255 characters (2.0.1: 36), and `type` may be any text of at most 20 characters, not only the eight 2.0.1 kinds.
- `reason` of `stop_tx` also accepts `ReqEnergyTransferRejected`.
- Steps and keys only 2.1 has, each marked (2.1) below: `update_external_limit`, `local_generation = true` of `external_limit`, `der_alarm`, `open_event_stream`, `close_event_stream`, the [payment steps](#payment-steps-21) and the [battery swap steps](#battery-swap-steps-21).
- `reply` checks `call` against the commands of the file's version, so a command that only 2.1 defines needs a 2.1 file.
- In a 2.0.1 file, a value only 2.1 has is a load error worded as for any unknown value; a 2.1-only step or key is a load error that names the version it needs (`not available for OCPP 2.0.1 (an OCPP 2.1 step)`, `` `local_generation` requires OCPP 2.1``). Messages that name the version name `2.1` in a 2.1 file.
- A 2.0.1 file never runs on a 2.1 station, nor a 2.1 file on a 2.0.1 station (see [Matching the OCPP version](#matching-the-ocpp-version)).

Steps that read and write as in 1.6: `connect`, `disconnect`, `reconnect`, `boot`, `heartbeat`, `sleep`, `expect_call`, `expect_reply`, `manual_action`, `send_raw`, `repeat` and `reply`. `name`, `expect` and the `${var}` placeholders work the same. The steps below differ or are new.

**Session and tokens**

| Action | Fields | What it does |
| --- | --- | --- |
| `plug`, `unplug` | `evse` (1 or more) | Connect or disconnect the EV. With `--detachable-cable`, the station end stays in its socket after `unplug`. |
| `plug_loose`, `unplug_station` | `evse` (1 or more) | With `--detachable-cable`, insert a plug that fails to lock on authorization or remove an unlocked plug from the station. |
| `ev_ready` | `evse`, `ready` (boolean) | Set whether the EV accepts power, even before plugging in. A waiting EV reports `SuspendedEV` when offered power. Unplugging restores readiness. |
| `park`, `unpark` | `evse` (1 or more) | An EV drives into or out of the parking bay of the EVSE; with `TxStartPoint` or `TxStopPoint` `ParkingBayOccupancy` this starts (`EVDetected`) or ends (`EVDeparted`) the transaction |
| `authorize` | `id_token`, `type` (default `ISO14443`) | Send Authorize; implicitly expects `Accepted` |
| `start_tx` (alias `start_session`) | `evse`, `id_token`, `type` | Present the token on the EVSE and start a transaction; implicitly expects `Accepted` and fails when no transaction started |
| `present_token` | optional `evse`, `id_token`, `type` | Present a token with no expected outcome (it may also stop a transaction) |
| `stop_tx` (alias `stop_session`) | `evse`, `reason` (default `Local`) | Stop the transaction of the EVSE |
| `meter` | `evse`, `wh_delta` (default 1000) | Advance the meter and send a sample |
| `charging_state` | `evse`, `state` | Set the charging state of the transaction |

**Status, faults and device model**

| Action | Fields | What it does |
| --- | --- | --- |
| `fault`, `clear_fault` | `evse`, optional `connector` (1 or more) | Inject or clear a fault |
| `status_notification` | `evse`, `connector` | Send the connector's StatusNotification again |
| `set_variable` | `component`, `variable`, `value` | Change a device-model variable locally |
| `wait_for` | `condition`, `timeout_ms` (default 5000) | Wait until the station state satisfies the condition, see the conditions below |

**Messages**

| Action | Fields | What it does |
| --- | --- | --- |
| `security_event` | `event_type` (1 to 50 characters), optional `tech_info` (up to 255) | Send SecurityEventNotification. Any type is accepted: use the names of the OCPP security event list when one fits |
| `data_transfer` | `vendor_id` (1 to 255 characters), optional `message_id` (up to 50), `data` (any TOML value) | Send DataTransfer |

**Smart charging and ISO 15118**

| Action | Fields | What it does |
| --- | --- | --- |
| `external_limit` | `evse` (0 is the whole station), `limit` (a table: a `ChargingScheduleType`, or a whole charging profile), `local_generation` (default `false`; `true` only in a 2.1 file) | The external system (an energy management system) limits the EVSE: the station installs a `ChargingStationExternalConstraints` profile (with `local_generation`, a `LocalGeneration` profile added on top of the other limits) and sends `NotifyChargingLimit`; the step's answer is the CSMS answer to it |
| `update_external_limit` (2.1) | `evse` (0 is the whole station), optional `profile_id`, `limit` (0 or more), `unit` (`W` or `A`; the unit of a new profile, default `W`; for an existing profile it must be that profile's unit), `local_generation` (default `false`), optional `setpoint` (any number, negative discharges) | The external system updates a Dynamic limit (K29): the profile `profile_id`, else a Dynamic `TxProfile` or `TxDefaultProfile` of the CSMS on the EVSE with `operationMode` `ExternalLimits` or `ExternalSetpoint`, else such a `TxDefaultProfile` on EVSE 0, else its own Dynamic profile on the EVSE. Without one, `limit` becomes a new Dynamic profile of the external system. Without `limit` the profile is renewed as it is. `setpoint` sets the setpoint of the profile, which must have `operationMode` `ExternalSetpoint` (V2X, Q05). The station sends `NotifyChargingLimit` when the limit changes by more than `LimitChangeSignificance` or an expired profile takes effect again |
| `clear_external_limit` | `evse` (0 is the whole station) | The external system releases its limits on the EVSE, local generation included, and the station sends `ClearedChargingLimit` |
| `ev_charging_needs` | `evse` (1 or more), optional `departure_s` (seconds from now), `target_soc` (1 to 100) | The ISO 15118 EV of the transaction on the EVSE announces a new departure time and/or target SoC and sends its charging needs again (`NotifyEVChargingNeeds`, K20.FR.01); the step's answer is the CSMS answer to it, or none when the needs wait for the connection or for queued events. Needs `--ev-iso15118`, `ISO15118Ctrlr.Enabled` and a transaction with the EV connected that has sent its token, see [ISO 15118 charging needs](emulator.md#iso-15118-charging-needs) |

**Certificates**

| Action | Fields | What it does |
| --- | --- | --- |
| `request_certificate` | optional `certificate_type`: `ChargingStationCertificate` (default), `V2GCertificate` or `combined` | Make a key pair and a CSR and send SignCertificate (A03); the back-off of `CertSigningWaitMinimum` and `CertSigningRepeatTimes` follows. A V2G request needs `ISO15118Ctrlr.SeccId`; `combined` sends no `certificateType`. The step checks the answer to the first SignCertificate |
| `certificate_status` | none | Send GetCertificateStatus for every certificate of the V2G chain that names an OCSP responder (M06); the outcome is the last answer, and the step fails without a V2G certificate or a responder |
| `ev_certificate` | `certificate_action` (`Install` or `Update`), `exi_request` (base64, 1 to 5600 characters, 11000 in 2.1), optional `schema_version` (up to 50, default `urn:iso:15118:2:2013:MsgDef`), `max_chains` (0 or more, 2.1 only) | Send Get15118EVCertificate (M01, M02). In 2.1 a request with `max_chains` (ISO 15118-20) is repeated while the answer has `remainingContracts` above 0, at most 16 times; the outcome is the last answer. The step fails while `ISO15118Ctrlr.ContractCertificateInstallationEnabled` is `false` |

**DER and event streams (2.1)**

| Action | Fields | What it does |
| --- | --- | --- |
| `der_alarm` (2.1) | `control_type`, `grid_event_fault`, optional `ended` (default `false`), `extra_info` (up to 200 characters) | Send NotifyDERAlarm: a simulated grid event makes the active DER control of `control_type` take over (`ended = true` reports its end). The step fails when no control of that type is active, or with `ended` when no alarm of that type is in force. To send an alarm without a control, use `send_raw` |
| `open_event_stream` (2.1) | required: `component`, `variable` (names, 1 to 50 characters), `sample_s` (1 to 86400, no default) and `interval` or `values` or both (`values` at most 1000; at least one of them above 0); optional: `evse`, `connector` (needs `evse`), `instance` (the variable instance) | Create a hardwired monitor that reads the variable every `sample_s` seconds (the first value at once) and send OpenPeriodicEventStream. The answer is the CSMS answer plus the `id` and `variableMonitoringId` the station gave (the first stream of a run is 1, then 2, ...), so `expect = { payload = { id = 1 } }` works. A `Rejected` answer passes unless `expect.status` asks for `Accepted` |
| `close_event_stream` (2.1) | `id`, optional `remove_monitor` (default `false`) | Send the buffered values, then ClosePeriodicEventStream; the monitor goes on with NotifyEvent, or is removed with `remove_monitor`. A monitor whose stream is no longer open needs `remove_monitor = true` |

#### Payment steps (2.1)

Three steps for payments ([OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#payment)); in a 2.0.1 file each is a load error (`not available for OCPP 2.0.1 (an OCPP 2.1 step)`).

| Action | Fields | What it does |
| --- | --- | --- |
| `pay_by_card` | optional `evse` (1 or more), `psp_ref` (1 to 255 characters; generated when absent), `details` (a table of `PaymentCtrlr.PaymentDetails` names to text of 1 to 255 characters), `settlement` (`Settled`, the default, `Rejected` or `Failed`) | The driver pays at the integrated payment terminal (C18): the card becomes a `DirectPayment` token, authorized locally or by `Authorize` (`PaymentCtrlr.AuthorizeDirectPayment`), then handled like a presented token. `settlement` is what the terminal reports when the transaction ends. Implicitly expects `Accepted`; answers `{"status", "transaction_id", "evse", "psp_ref"}` |
| `validate_vat_number` | `vat_number` (1 to 20 characters), optional `evse` (1 or more) | Send `VatNumberValidation`; an accepted number goes on the settlement of the card payment of that EVSE (of any EVSE without `evse`). Answers with the CSMS's payload |
| `web_payment_url` | `evse` (1 or more), optional `max_energy_wh`, `max_time_s`, `max_cost` (positive numbers) | Build the URL of the dynamic QR code of the EVSE from `WebPaymentsCtrlr` (C25); each limit needs its name in `URLParameters`. Answers `{"url"}`, so `capture = { url = "/url" }` keeps it |

- `details` keys are `PspRef`, `SessionRef`, `MerchantRef`, `PaymentBrand`, `ReadingMethod`, `PaymentRecognition`, `CardBin`, `CardLast4Digits`, `CardExpiryDate`, `HashedCardNr` and `WalletUserId`. A name that `PaymentCtrlr.PaymentDetails` does not list is not sent, and a listed name without a value gets a simulated one (`CardLast4Digits` `4242`, `CardBin` `424242`, ...).
- The steps need `PaymentCtrlr.Enabled` or `WebPaymentsCtrlr.Enabled` (and a `URLTemplate`), which `set_variable` can turn on.

```toml
[[steps]]
action = "web_payment_url"
evse = 1
max_time_s = 600
capture = { url = "/url" }          # https://.../{totp}/v1?maxtime=600

[[steps]]
action = "pay_by_card"
evse = 1
details = { CardLast4Digits = "1234" }
settlement = "Rejected"
capture = { psp = "/psp_ref" }
```

#### Battery swap steps (2.1)

Three steps run a battery swap station ([OCPP 2.1 conformance](OCPP_2.1_CONFORMANCE.md#battery-swap)); each is a load error in a 2.0.1 file. They need `BatterySwapCtrlr.Enabled`, which `set_variable` turns on; each EVSE is then a battery slot. The example below needs a station with two slots (`--connectors 2`): one holds the charged battery, the other takes the returned one.

| Action | Fields | What it does |
| --- | --- | --- |
| `battery_in` | `evse` (1 or more), `serial` (1 to 50 characters), `soc` (0 to 100), optional `soh` (0 to 100, default 100) and `capacity_wh` (1 or more; default `--ev-battery-wh`, else 2000) | The operator puts a battery into the empty slot: `NotifyEvent` `AvailabilityState` `Occupied` and a charging transaction of its own, up to `BatterySwapCtrlr.MaxSoc`. Answers `{"evse", "transaction_id"}` |
| `battery_out` | `evse` (1 or more) | The operator takes the battery out: its transaction ends and the slot reports `Available`. Answers `{"evse", "serial", "soc", "soh"}` |
| `battery_swap` | optional `id_token` (1 to 255 characters) with `type` (default `ISO14443`), `batteries` (an array of tables with the keys of `battery_in` but `evse`), `take` (default `true`) | A driver swaps batteries, in one step or one phase per step, see below. Implicitly expects `Accepted` |

`battery_swap` in detail:

- `id_token` authorizes the swap with `Authorize`; with `id_token` the charged batteries and the empty slots are checked before `Authorize`.
- `batteries` go into empty slots (`BatterySwap` `BatteryIn`) of the swap the station waits for (authorized by `id_token` or by the CSMS with `RequestBatterySwap`), and as many charged batteries are offered.
- With `take` the driver takes them (`BatteryOut`); without it `BatteryOutTimeout` follows after `Timeout[Out]`. A step without `id_token` and `batteries` takes the offered batteries.
- Answers `{"status", "request_id", "phase", "in", "out"}` (`phase`: `waiting_for_batteries`, `offered` or `done`; `in` and `out` list `evse`, `serial`, `soc` and `soh`), or `{"status": "Rejected", "reason", "info"}` when fewer charged batteries than returned ones (at least one) are there or the token is refused.

```toml
[[steps]]
action = "set_variable"
component = "BatterySwapCtrlr"
variable = "Enabled"
value = true

[[steps]]
action = "battery_in"
evse = 1
serial = "BAT-0001"
soc = 95

[[steps]]
action = "battery_swap"
id_token = "DRIVER-1"
batteries = [{ serial = "BAT-0100", soc = 12 }]
capture = { request = "/request_id" }
```

#### Values, conditions and capture in 2.x

| Field | Values |
| --- | --- |
| `type` | `Central`, `eMAID`, `ISO14443`, `ISO15693`, `KeyCode`, `Local`, `MacAddress`, `NoAuthorization`. `id_token` is 1 to 36 characters (empty is allowed for `NoAuthorization`) |
| `reason` | `DeAuthorized`, `EmergencyStop`, `EnergyLimitReached`, `EVDisconnected`, `GroundFault`, `ImmediateReset`, `Local`, `LocalOutOfCredit`, `MasterPass`, `Other`, `OvercurrentFault`, `PowerLoss`, `PowerQuality`, `Reboot`, `Remote`, `SOCLimitReached`, `StoppedByEV`, `TimeLimitReached`, `Timeout` |
| `state` | `Charging`, `EVConnected`, `SuspendedEV`, `SuspendedEVSE`, `Idle` |
| `component`, `variable`, `value` | Names are 1 to 50 characters, `value` up to 2500; `instance` is 1 to 50. `component.evse` is 1 or more |
| Connector statuses | `Available`, `Occupied`, `Reserved`, `Unavailable`, `Faulted` |
| `control_type` (2.1) | `EnterService`, `FreqDroop`, `FreqWatt`, `FixedPFAbsorb`, `FixedPFInject`, `FixedVar`, `Gradients`, `HFMustTrip`, `HFMayTrip`, `HVMustTrip`, `HVMomCess`, `HVMayTrip`, `LimitMaxDischarge`, `LFMustTrip`, `LVMustTrip`, `LVMomCess`, `LVMayTrip`, `PowerMonitoringMustTrip`, `VoltVar`, `VoltWatt`, `WattPF`, `WattVar`. Only the types in `ACDERCtrlr.ModesSupported` can have an active control |
| `grid_event_fault` (2.1) | `CurrentImbalance`, `LocalEmergency`, `LowInputPower`, `OverCurrent`, `OverFrequency`, `OverVoltage`, `PhaseRotation`, `RemoteEmergency`, `UnderFrequency`, `UnderVoltage`, `VoltageImbalance` |

`wait_for` conditions (`condition = { kind = "...", ... }`):

| `kind` | Extra fields | Holds when |
| --- | --- | --- |
| `connected`, `disconnected` | none | The WebSocket is connected, or not |
| `registration` | `status` (`Accepted`, `Pending`, `Rejected`) | The last BootNotification got that status |
| `connector_status` | `evse`, `connector`, `status` | The connector has that status |
| `tx_active` | `evse` | A transaction is running on the EVSE |
| `tx_idle` | `evse` | No transaction on the EVSE |
| `charging_state` | `evse`, `state` | The transaction on the EVSE is in that charging state |
| `no_pending_messages` | none | No transaction events are queued for delivery |
| `certificate_installed` | `certificate_type` (default `ChargingStationCertificate`; also `V2GCertificate`, `CSMSRootCertificate`, `V2GRootCertificate`, `MORootCertificate`, `ManufacturerRootCertificate` and, in 2.1, `OEMRootCertificate`) | A certificate of that kind is installed (the station state lists it) |

`capture` is valid on `send_raw`, `data_transfer`, `expect_call`, `manual_action`, `authorize`, `start_tx` and `present_token`; in a 2.1 file also on the three payment steps, `battery_in` and `battery_swap`. The three token steps answer with `{"status", "transaction_id", "evse"}`, so `capture = { tx = "/transaction_id" }` can feed a later `expect_call` for `TransactionEvent`.

#### reply and 1.6 steps in 2.x

- `reply` keeps its keys. `call` is one of the commands the CSMS sends in OCPP 2.0.1 (case-insensitive); `result` is checked against the 2.0.1 response schema, and `error.code` is one of the 2.0.1 CALLERROR codes: `FormatViolation`, `GenericError`, `InternalError`, `MessageTypeNotSupported`, `NotImplemented`, `NotSupported`, `OccurrenceConstraintViolation`, `PropertyConstraintViolation`, `ProtocolError`, `RpcFrameworkError`, `SecurityError`, `TypeConstraintViolation`.
- These 1.6 steps are load errors in a 2.x file, each with a hint: `set_rule` and `clear_rules` (use `reply`) and `status` (use `status_notification`, `plug`, `fault` or `clear_fault`).
- `request_certificate` exists in both grammars; only the 2.x one takes `certificate_type`.
- `connector` on a step that takes `evse`, and `id_tag` on a token step, are reported with the 2.0.1 spelling.
- Secrets in the failure evidence of a step are replaced by `***`: the value of the `BasicAuthPassword`-style device-model variables in `set_variable`, in the payloads of `send_raw`, `expect_call`, `manual_action` (`match` and `example`) and `reply`, and an `AuthorizationKey` value, whatever the call is named.

### expect_call

Waits for a CALL frame, sent (`direction = "out"`) or received (`"in"`), whose action is `call` and whose payload contains `match` (a subset: objects match by key, arrays element by element with equal length, everything else by equality; [match operators](#match-operators) allowed). Without `direction` either direction matches. On OCPP 2.1 it matches a SEND frame the same way (for example the station's `NotifyPeriodicEventStream` after `open_event_stream`); a SEND has no answer, so there is nothing for `expect_reply` to check.

- **Window.** The CALLs it considers are those seen since the previous matched `expect_call` (or the scenario start), so a CALL sent before the step still counts. A match consumes everything up to it; later `expect_call` steps cannot match the same CALL.
- **Recording.** The runner records CALLs while any step is running, including `sleep`, `wait_for` and commands in flight, so a long step does not hide frames from a later `expect_call`. It remembers only CALLs some `expect_call` names, and keeps a payload only if some step uses `match`. At most 10 000 unmatched CALLs (about 16 MiB) are kept.
- **Lost events.** If events were lost because the runner fell behind and the wanted CALL is not among the frames seen before the loss, the step fails with "the scenario runner fell behind". It reports the loss once, so it does not poison later `expect_call` steps.

### expect_reply

Waits for the answer the CSMS gave to a CALL the station sent, also one the station sent by itself (the `TransactionEvent` of a `plug`, a `StatusNotification`, a periodic `MeterValues`). Use it to check the central system: its answer statuses, payload fields and response time.

```toml
[[steps]]
action = "boot"

[[steps]]
action = "expect_reply"
call = "BootNotification"
match = { status = "Accepted", interval = { "$gt" = 0 }, currentTime = { "$datetime" = true } }
within_ms = 2000
```

| Field | Meaning |
| --- | --- |
| `call` | An action the station sends in the file's protocol (`Reset` in a 1.6 file is a load error) |
| `request` | Only answers to a CALL whose payload contains this subset count, with [match operators](#match-operators): `{ connectorStatus = "Occupied" }` picks the answer to that one `StatusNotification` |
| `match` | The CALLRESULT payload must contain this subset, with [match operators](#match-operators) |
| `error` | `true`: the answer must be a CALLERROR. Not with `match` |
| `error_code` | With `error = true`: the CALLERROR code must be this one |
| `within_ms` | The answer must arrive at most this long after the station sent the CALL (1 to 86400000) |
| `timeout_ms` | How long to wait, 1 to 86400000, default 5000 |

- **Window.** The answers it considers are those that arrived since the previous matched `expect_reply` (or the scenario start), oldest first, so an answer that came before the step still counts. An answer of the wrong kind or with a payload that does not match is skipped, not a failure; the step waits for a later one until `timeout_ms`. `expect_reply` keeps its own place, independent of `expect_call`.
- **Consuming.** A match consumes every answer up to it; with `request` it consumes only the answers to that action whose CALL matches, so the other answers stay for later steps.
- **Schema.** The matching answer also has to be valid against the response schema of the session's protocol.
- **No `expect`.** `expect` does not apply to this step (a load error): `match` checks the answer and `request` the CALL.
- **Unsolicited CALLs.** The station sends some CALLs by itself, such as a `StatusNotification` per connector at boot, and their answers count too. Use `request` whenever the same action is sent more than once, or a step can take the answer to an earlier CALL.
- **Memory.** The runner keeps answers only for actions some `expect_reply` names, at most 10 000 (about 16 MiB). If it fell behind, the step fails with "the scenario runner fell behind", like `expect_call`.

Failures read `no answer to Heartbeat within 5000 ms`, `no answer to BootNotification matched within 5000 ms; last answer: CALLRESULT {...}` (the payload cut at 200 characters, or `CALLERROR <code>: <description>`), `answer to StartTransaction took 2350 ms (expected within 2000 ms)` and `the answer to BootNotification violates its response schema: ...`. The report evidence names the action, the expected fields of the step and the last answer.

### manual_action

Asks the operator to make the central system send a command, then waits for it. Use it to check what a central system sends when someone works its UI or API, as the OCPP test cases do with a "manual action".

```toml
[[steps]]
name = "the CSMS sends Reset OnIdle"
action = "manual_action"
text = "At the CSMS, reset station ${station_id} with type OnIdle (the whole station, no EVSE)."
call = "Reset"
match = { type = "OnIdle", evseId = { "$exists" = false } }
example = { type = "OnIdle" }
```

| Field | Meaning |
| --- | --- |
| `text` | What the operator does at the central system, 1 to 1000 characters. Say what to do, not how: central systems differ |
| `call` | A command the central system sends in the file's protocol (case-insensitive; a message the station sends is a load error) |
| `match` | The CALL payload must contain this subset, with [match operators](#match-operators) |
| `example` | The CALL a central system that follows `text` sends. The runner never sends it: it is there for automation (a test that drives a central system through its own API) and is checked against the request schema and against `match` when the file loads, unless it holds `${...}` |
| `timeout_ms` | How long to wait, 1 to 86400000, default 300000 (five minutes) |

The step is an [`expect_call`](#expect_call) of direction `in` and shares its place: a CALL that arrived before the step counts, and the match consumes every kept CALL up to it. `capture` reads the matched CALL. `expect` does not apply (a load error).

When the step starts, `run` and `suite` print the prompt on stdout, also with `-q`, because the run waits for it:

```text
ACTION TC_B_20_CSMS [CP-CHECK]: At the CSMS, reset station CP-CHECK with type OnIdle (the whole station, no EVSE). Waiting up to 300 s for Reset.
```

With `--json` the prompt is one line (`step` counts from 1; `example` is `null` when the step has none):

```json
{"type":"manual_action","schema":1,"scenario":"TC_B_20_CSMS","station":"CP-CHECK","step":1,"text":"...","call":"Reset","example":{"type":"OnIdle"},"timeout_ms":300000}
```

- `text` and `example` have their variables substituted.
- While the step waits, the per-scenario `--timeout` timer is paused, so operator time does not count against it; the step's own `timeout_ms` bounds the wait.
- The terminal UI shows the prompt as a highlighted line in the scenario panel until the step ends.
- A fleet run (`--count`) prints no prompt and does not pause the timer.
- Like `expect_call`, it needs a scenario: the emulator's HTTP API refuses it as a single step (`unsupported_step`).
- Put a `reply` step that shapes the station's answer before the `manual_action`, and the steps that check what follows (`expect_call`, `expect_reply`) after it.

#### Unattended manual actions

`run` and `suite` take `--on-manual-action COMMAND`: instead of waiting for an operator, they run `COMMAND` for every `manual_action` step, and the command makes the central system send the call, usually through its API. The scenarios that need an operator then run in CI.

- The command runs through the system shell (`sh -c`, on Windows `cmd /C`) when the step starts to wait, once per step. The prompt is still printed.
- Its stdin is the step's `manual_action` JSON line (the one `--json` prints, see above), followed by a newline. Its environment adds `KIRBY_OCPP_ACTION_SCENARIO`, `KIRBY_OCPP_ACTION_STATION`, `KIRBY_OCPP_ACTION_STEP` (from 1), `KIRBY_OCPP_ACTION_CALL`, `KIRBY_OCPP_ACTION_EXAMPLE` (the `example` as JSON, empty when the step has none) and `KIRBY_OCPP_ACTION_TEXT`, all with variables substituted.
- Its stdout and stderr go to the stderr of `kirby-ocpp`, so the report and the `--json` lines on stdout stay clean.
- While the step waits, a command that cannot start or exits with a status other than 0 fails the step at once: `--on-manual-action command exited with status 3 (its output is on stderr)`. Exiting 0 changes nothing: the step still passes only when the CALL arrives and matches, within `timeout_ms`. A command that fails after its step has ended prints a `warning:` line; one still running when the scenario ends is stopped.
- No operator is involved, so the `--timeout` timer is not paused.
- Not with a fleet (`--count` above 1 exits 2). With `suite --jobs`, each slot's station id is in `KIRBY_OCPP_ACTION_STATION`.

Against `kirby-csms`, its [`ctl call`](api.md#command-line-client) sends the example (start `kirby-csms` with `--api-listen 127.0.0.1:9100`):

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-CHECK --protocol ocpp2.0.1 --no-tui \
  suite conformance/csms/v201/manual --skip-tag variant --on-manual-action \
  'kirby-csms ctl call "$KIRBY_OCPP_ACTION_STATION" "$KIRBY_OCPP_ACTION_CALL" --payload "$KIRBY_OCPP_ACTION_EXAMPLE"'
```

For another central system, write a small script that reads the JSON line or the variables and calls the central system's own API for each `call` it supports. When it does not support a call, exit with an error so the step fails at once.

### reply

`reply` scripts the station's answer to a command the CSMS sends. Where [`set_rule`](emulator.md#response-rules) makes the station misbehave in a fixed way, `reply` gives the exact CALLRESULT payload or CALLERROR, so a scenario can test how the CSMS handles a refusal, an odd status or an error it did not expect.

```toml
[[steps]]
action = "reply"
call = "Reset"                       # a command the station handles; case-insensitive
result = { status = "Rejected" }     # the CALLRESULT payload ...

[[steps]]
action = "reply"
call = "UnlockConnector"
error = { code = "NotSupported", description = "no lock on this connector", details = {} }   # ... or a CALLERROR
times = 2                            # answer the next two CALLs (default 1)
delay_ms = 500                       # hold each answer back (default 0)
must_fire = true                     # fail the step when the reply was not used up (default false)
```

| Key | Meaning |
| --- | --- |
| `call` | Required. The action of the CSMS command to answer: one of the 26 commands the station handles (the list of [response rules](emulator.md#response-rules)), case-insensitive. For 2.x files see [reply and 1.6 steps in 2.x](#reply-and-16-steps-in-2x) |
| `result` | The CALLRESULT payload, a table sent as given. It is checked against the OCPP response schema of `call` when the file loads (unless it holds a `${...}` placeholder, then when the step runs); the station never sends an answer that breaks the schema |
| `error` | A CALLERROR: `code` (one of the ten OCPP 1.6 error codes, or `FormatViolation`, `OccurrenceConstraintViolation`, `MessageTypeNotSupported` or `RpcFrameworkError`; case-insensitive; required), `description` (default empty) and `details` (a table, default `{}`) |
| `times` | How many CALLs the reply answers, 1 to 1000 (default 1) |
| `delay_ms` | Milliseconds to hold each answer back, 0 to 3600000 (default 0). The station keeps working meanwhile |
| `must_fire` | When `true`, the `reply` step is reported as failed if the reply was not used up (all `times` answered) by the end of the scenario. Default `false` |

Exactly one of `result` and `error` is required. `capture` on a `reply` is a load error and `expect` has no effect; to read the CALL it answers, follow it with an [`expect_call`](#expect_call) of direction `in`. Unknown keys are load errors, and `evse` and `id_token` stay reserved.

How it behaves:

- The step arms the reply and finishes at once. The first matching CSMS CALL after that is answered by the reply instead of the station's own handler, which does not run: the station state does not change (a scripted `Accepted` for `RemoteStartTransaction` starts nothing). A CALL that arrived before the step was answered normally.
- Replies are used oldest first. A reply with `times = 3` answers three CALLs of its action and is then gone; replies of different actions are independent.
- A scripted reply takes precedence over a [response rule](emulator.md#response-rules) for the same action. The rule is not used up by it and applies to later CALLs.
- Every CALL still gets exactly one answer: the scripted one, delayed or not.
- Order with `expect_call`: arm the reply first, then use `expect_call` with `direction = "in"` to wait for the CALL. The `expect_call` sees the CALL whichever way the station answered it. The CSMS side sees the scripted answer, so a CSMS script or the CSMS under test asserts on it.
- Nothing armed outlives the scenario: when the last step ends (passed, failed or cancelled) the unused replies are removed, so the next scenario on the same station starts clean. An unused reply is no failure unless the step says `must_fire = true`; the failure is shown on that `reply` step in the final report, and only when the scenario did not fail earlier for another reason.
- At most 256 replies can be armed at once.

## Ready-made scenarios

### Built-in scenarios

`kirby-ocpp scenarios list` lists them, `kirby-ocpp scenarios show NAME` prints one as the TOML that runs. Use `--scenario NAME` with `run`, or the Scenarios tab in the [UI](emulator.md#scenarios-tab). A built-in name resolves for the station's version (`--protocol`).

| Name | OCPP 1.6 (connector 1) | OCPP 2.0.1 and 2.1 (EVSE 1) |
| --- | --- | --- |
| `charge-session` | Plug in, Authorize, StartTransaction, MeterValues | Plug in, present a token, meter sample; asserts the `Started` and `Updated` TransactionEvents. The transaction keeps running |
| `finish-session` | MeterValues, StopTransaction, unplug (needs a running transaction on connector 1) | none |
| `offline-sync` | Go offline, run a whole session, reconnect, wait until the queued transaction messages are delivered, unplug | Authorize the token (fills the cache), go offline, run a whole session, reconnect, wait for the queue to drain; asserts the delivered `Started` and `Ended` events carry `offline = true` |
| `fault-recovery` | Inject a fault on connector 1, then clear it | Inject a fault on EVSE 1, assert the `Faulted` StatusNotification, clear it, assert `Available` |
| `heartbeat-and-status` | Heartbeat, connector 1 Unavailable and back to Available, plug and unplug; asserts each StatusNotification | Heartbeat, StatusNotification resend, plug and unplug; asserts `Available`, `Occupied`, `Available` |
| `metering-burst` | Plug in, start a transaction, three MeterValues (each asserted), stop, unplug | Plug in, start a transaction, three meter samples (each asserted as `Updated`), stop, assert `Ended`, unplug |
| `data-transfer` | DataTransfer with the variable `vendor_id` (default `kirby-ocpp`, override with `--var vendor_id=...`); any DataTransfer status passes | The same |
| `security-event` | SecurityEventNotification `StartupOfTheDevice`, asserts the CALL went out | The same |
| `reconnect` | Disconnect, wait until down, connect, wait for an accepted registration, Heartbeat | Disconnect, reconnect, wait for an accepted registration (no new BootNotification), Heartbeat |

- **OCPP 1.6.** The built-ins need no prior state (connector 1 Available) and only assert CALLs sent by the station, so they pass against any CSMS that answers `Accepted` (or any status, for `data-transfer`).
- **OCPP 2.0.1 and 2.1.** The 2.0.1 set has `ocpp_version = "2.0.1"`, EVSE 1 and the token `KIRBY-OCPP-TAG`; `finish-session` has no 2.x counterpart. On an OCPP 2.1 station (`--protocol ocpp2.1`) the same eight run as 2.1: same names, same steps, `ocpp_version` `2.1` in the scenario, the report and the JUnit class name; `scenarios show` prints them with `ocpp_version = "2.1"`. They need an EVSE 1 that is Available and pass against any CSMS that answers `Accepted` (any status for `data-transfer`).
- **Retargeting.** Built-ins target connector 1; `--connector N` retargets every connector-bound step of a built-in (files are never retargeted). `--id-tag TAG` replaces the idTag of `authorize`, `start_tx` and `stop_tx` steps (the latter only where the step sets one) in built-ins and files alike.
- **`offline-sync`** works on a stock station: `LocalAuthorizeOffline` and `AllowOfflineTxForUnknownId` default to `true`. Switch them off with `ChangeConfiguration` to test the CSMS-side rejection path (the offline start is then rejected and the scenario fails).

### CSMS checks

The CSMS checks test a central system: `kirby-ocpp suite` plays a station and checks the answers of the central system under test with [`expect_reply`](#expect_reply) and `expect.payload`. No script and no peer are needed, only a central system that the station can reach and that knows the tokens the checks use. The files are in `conformance/csms/` of the source tree, one set per protocol, tagged `csms-check`:

| Directory | Protocol, tag | Scenario names |
| --- | --- | --- |
| `conformance/csms/v201/` | OCPP 2.0.1, `ocpp2.0.1` | The CSMS test case of OCPP Part 6 each follows (`TC_B_01_CSMS`; the ids and titles of OCPP 2.1 Edition 2 Part 6), with the test case title as its `description`; `csms-v201-heartbeat` has no test case of its own |
| `conformance/csms/v21/` | OCPP 2.1, `ocpp2.1` | The 2.0.1 files with the version swapped (`csms-v21-heartbeat` for the heartbeat check), for a station started with `--protocol ocpp2.1`. `manual/` also holds checks that exist only in 2.1 |
| `conformance/csms/v16/` | OCPP 1.6, `ocpp1.6` | `csms-<topic>` |

Some OCPP 2.x checks need a different station setup. Use `--skip-tag variant` for the default station. To include `TC_B_25_CSMS` to `TC_B_27_CSMS`, start `kirby-ocpp` with `--evse-reset` and select `--tag evse-reset`. For `TC_G_20_CSMS` in the top-level directory, use `--detachable-cable` and `--tag detachable-cable`. The signed meter checks examine fields on the wire. They do not authenticate a meter.

Each set has two subdirectories that `suite DIR` does not enter (it reads only the files directly inside a directory), so the commands below stay unattended:

- `manual/` (tag `manual`): the central system sends a command when the operator tells it to, see [Checks with an operator](#checks-with-an-operator).
- `registration/` (tag `registration`, `wait_boot = "answered"`): the central system must answer the first BootNotification of the station `Pending` (or `Rejected` where the case says so), see [Registration checks](#registration-checks).

```bash
kirby-ocpp --url wss://csms.example.com/ocpp --id CP-CHECK --protocol ocpp2.0.1 --no-tui \
  suite conformance/csms/v201 --skip-tag variant --var valid_token=04A2B3C4D5 --var blocked_token=04BLOCKED \
  --var expired_token=04EXPIRED --var invalid_token=04UNKNOWN --junit csms-checks.xml
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-CHECK --no-tui suite conformance/csms/v16
```

Every scenario runs on a fresh station, so the checks may run in any order, alone (`--filter 'TC_E_*'`) and in parallel (`--jobs`). Scenarios that start a transaction end it again (unplug) and wait until the central system has taken every transaction message. A `--var` that a scenario does not use prints a `warning:` line for it; the run is not affected.

Variables (the defaults are the tokens [`kirby-csms`](csms.md#connecting-stations) answers that way, so both sets pass against a plain `kirby-csms`):

| Variable | Default | Used by | The central system must |
| --- | --- | --- | --- |
| `valid_token` (2.x), `valid_tag` (1.6) | `KIRBY-OCPP-TAG` | transactions, remote starts, reservations, local lists | accept it (ISO14443 in 2.x, `token_type` where the scenario declares it) |
| `invalid_token` (2.0.1), `invalid_tag` (1.6) | `INVALIDAUTH` | `TC_C_02_CSMS`, `TC_C_20_CSMS`, `TC_E_16_CSMS`, `csms-authorize-invalid` | not know it, or hold it as invalid |
| `blocked_token`, `blocked_tag` | `BADTAG` | `TC_C_06_CSMS`, `csms-authorize-blocked` | hold it as blocked |
| `expired_token` | `EXPIREDAUTH` | `TC_C_07_CSMS` | hold it as expired |
| `master_pass_token`, `master_pass_group_id` | `PARENTAUTH`, `PARENTTAG` | `TC_C_49_CSMS` | accept the token with this group (`groupIdToken`) |
| `group_token`, `group_token2`, `group_id` | `PARENTAUTH`, `PARENTAUTH2`, `PARENTTAG` | `TC_C_39_CSMS`, `TC_C_40_CSMS`, `TC_C_43_CSMS` | accept both tokens with this group (`groupIdToken`) |
| `token_type` | `ISO14443` | `TC_C_02_CSMS`, `TC_C_06_CSMS`, `TC_C_07_CSMS`, `TC_C_20_CSMS`, `TC_C_40_CSMS`, `TC_C_43_CSMS`, `TC_E_16_CSMS`, and the `TC_F_*`, `TC_H_*` and `TC_K_37_CSMS` operator checks | know the tokens with this type |
| `connector_type` | `cType2` | `TC_H_15_CSMS` | reserve a connector of this type (the type of the station's connector) |
| `csms_root_certificate`, `manufacturer_root_certificate`, `v2g_root_certificate`, `mo_root_certificate` | self-signed test certificates (PEM) | `TC_M_01_CSMS` to `TC_M_05_CSMS`, `TC_M_20_CSMS`, `TC_M_21_CSMS` | nothing: they are only the `example` of the InstallCertificate steps (the certificate the CSMS sends is not compared) |
| `unknown_vendor_id`, `unknown_message_id` | `org.example.unknown-vendor`, `unknown-message` | `TC_P_02_CSMS`, `csms-data-transfer-unknown-vendor` | have no implementation for the vendor |

| Scenario | The station does | The central system must answer |
| --- | --- | --- |
| `TC_B_01_CSMS` | BootNotification, StatusNotification | `Accepted` with an integer `interval` of 0 or more and `currentTime` in RFC 3339 form; the StatusNotification |
| `TC_C_02_CSMS` | Authorize with `invalid_token` | `idTokenInfo.status` `Invalid` or `Unknown` |
| `TC_C_06_CSMS` | Authorize with `blocked_token` | `Blocked` or `Invalid` |
| `TC_C_07_CSMS` | Authorize with `expired_token` | `Expired` or `Invalid` |
| `TC_C_08_CSMS` | A first session puts `valid_token` in the authorization cache; in the second (`TxStartPoint` `EVConnected`) the token authorizes the running transaction from the cache: `Updated` with trigger `Authorized`, no Authorize | `Accepted` for the token in that TransactionEventResponse |
| `TC_C_20_CSMS` | Raw TransactionEvents of a transaction of its own: `Started` (cable), `Updated` with trigger `Authorized` and `invalid_token` (from the authorization cache, no Authorize), `Ended` | `idTokenInfo.status` `Invalid` or `Unknown` for the token |
| `TC_C_39_CSMS` | `TxStopPoint` `EVConnected`: `group_token` starts a transaction, during charging `group_token2` stops it (`Updated` with trigger `StopAuthorized`) | `Accepted` with `groupIdToken` `group_id` for both tokens in AuthorizeResponse and TransactionEventResponse |
| `TC_C_40_CSMS` | Raw TransactionEvents of a transaction of its own: `Started` (cable), `Updated` with trigger `Authorized` and `group_token`, `Updated` (`Charging`), `Updated` with trigger `StopAuthorized` and `group_token2` (both from the local authorization list, no Authorize), `Ended` | `Accepted` with `groupIdToken` `group_id` for both tokens |
| `TC_C_43_CSMS` | As `TC_C_40_CSMS`, with an Authorize for `group_token2` before the `StopAuthorized` event | `Accepted` with `groupIdToken` `group_id` for both tokens, also in AuthorizeResponse |
| `TC_C_49_CSMS` | With `AuthCtrlr.MasterPassGroupId` set to `master_pass_group_id`, `master_pass_token` is presented during a charging transaction; the station (no user interface) ends it: `Ended` with reason `MasterPass` and the master pass token | `Accepted` with `groupIdToken` `master_pass_group_id` in AuthorizeResponse and in the TransactionEventResponse of the `Ended` event |
| `TC_E_03_CSMS` | Cable first (`TxStartPoint` `EVConnected,Authorized`, so the cable starts the transaction), then the token, then charging | Every StatusNotification and TransactionEvent; `Accepted` for the token in AuthorizeResponse and in the TransactionEventResponse of the `Authorized` event |
| `TC_E_04_CSMS` | Token first (`TxStartPoint` `Authorized`), then the cable, then charging | The same |
| `TC_E_07_CSMS` | A charging transaction with `TxStartPoint` and `TxStopPoint` `PowerPathClosed`, stopped with the token (`Ended`, trigger `StopAuthorized`, reason `Local`) | `Accepted` for the token; every TransactionEvent, the `Ended` event included |
| `TC_E_15_CSMS` | The same with the default start and stop points | The same |
| `TC_E_01_CSMS`, `TC_E_02_CSMS` | Token first, then the cable; the transaction starts when the power path closes (`TxStartPoint` `PowerPathClosed`) or when energy flows (`EnergyTransfer`, the `Started` event is already `Charging`) | `Accepted` for the token in AuthorizeResponse and in the TransactionEventResponse of the `Started` event |
| `TC_E_09_CSMS` | The cable alone starts the transaction (`TxStartPoint` `EVConnected`; `Started` with trigger `CablePluggedIn`) | The StatusNotification and the `Started` event |
| `TC_E_10_CSMS` | The token alone starts the transaction (`TxStartPoint` `Authorized`; `Started` with trigger `Authorized`) | `Accepted` for the token, as in `TC_E_01_CSMS` |
| `TC_E_08_CSMS`, `TC_E_22_CSMS` | `TxStopPoint` `EnergyTransfer`: the end of the energy transfer ends the transaction, after a second token (`Ended`, reason `Local`) or when the EV suspends charging (`Ended`, trigger `ChargingStateChanged`, reason `StoppedByEV`) | Every TransactionEvent, the `Ended` event included |
| `TC_E_14_CSMS` | `TxStopPoint` `EVConnected`: a second token stops the energy transfer, the transaction goes on until the cable is unplugged (`Ended`, trigger `EVCommunicationLost`, reason `EVDisconnected`) | The StatusNotifications and every TransactionEvent |
| `TC_E_17_CSMS`, `TC_E_20_CSMS` | The cable is unplugged while charging is suspended (`SuspendedEV` or `SuspendedEVSE`): `Ended` with trigger `EVCommunicationLost` and reason `EVDisconnected` | The same |
| `TC_E_16_CSMS` | Raw TransactionEvents of a transaction of its own: `Started` with trigger `Authorized` and `invalid_token`, then `Ended` with trigger `Deauthorized` and reason `DeAuthorized` | `idTokenInfo.status` `Invalid` or `Unknown` in the answer to `Started`; the `Ended` event |
| `TC_E_12_CSMS` | The EV drives into the parking bay (`TxStartPoint` `ParkingBayOccupancy`; `Started` with trigger `EVDetected`) | The `Started` event |
| `TC_E_19_CSMS` | The EV parks, the cable is plugged in and unplugged, then the EV leaves the bay (`TxStopPoint` `ParkingBayOccupancy`; `Ended` with trigger `EVDeparted` and reason `Local`) | The `Ended` event |
| `TC_E_26_CSMS` | `TxStopPoint` `Authorized` and `StopTxOnEVSideDisconnect` `false`: while charging is suspended (`SuspendedEVSE`) the cable is unplugged (`Updated`, trigger `EVCommunicationLost`, `Idle`; StatusNotification `Available`) and plugged in again (`CablePluggedIn`, then `Charging`) | Every TransactionEvent and StatusNotification |
| `TC_E_38_CSMS` | The token starts the transaction (`TxStartPoint` `Authorized`), the cable follows, then the EV takes no energy (`Updated`, trigger `ChargingStateChanged`, `SuspendedEV`) | Every TransactionEvent |
| `TC_E_39_CSMS` | The token starts the transaction (`TxStartPoint` `Authorized`, `EVConnectionTimeOut` 2 s) and no cable follows: `Ended` with trigger `EVConnectTimeout` and reason `Timeout` | `Accepted` for the token; the `Ended` event |
| `TC_E_53_CSMS` | Two transactions one after the other, each starting again at `seqNo` 0 | Both `Started` events and every other TransactionEvent |
| `TC_G_20_CSMS` | NotifyEvent: `Problem` of `ConnectorPlugRetentionLock` is `true` (the cable lock failed) | The NotifyEvent |
| `TC_J_01_CSMS` | Clock-aligned values every second without a transaction (`AlignedDataCtrlr.Interval` 1): `MeterValues` of evseId 0 and EVSE 1, context `Sample.Clock` | Three of them |
| `TC_J_02_CSMS` | Clock-aligned values during charging: `MeterValues` of evseId 0, `Updated` events with trigger `MeterValueClock` for EVSE 1 | The `MeterValues` and two events |
| `TC_J_03_CSMS` | Clock-aligned `Ended` samples every second (`AlignedDataCtrlr.TxEndedInterval` 1); the cable is unplugged after 2.5 s of charging: `Ended` with `Sample.Clock` and `Transaction.End` samples | The `Ended` event |
| `TC_J_07_CSMS` | The cable starts the transaction; the `Started` event carries a `Transaction.Begin` sample | The TransactionEvent |
| `TC_J_08_CSMS` | The token starts the transaction (`TxStartPoint` `Authorized`): `Started` without an EVSE or a sample; the cable then brings the EVSE and the `Transaction.Begin` sample (`Updated`, trigger `CablePluggedIn`), then charging | `Accepted` for the token; every TransactionEvent |
| `TC_J_09_CSMS` | Three periodic samples during charging (`Updated`, trigger `MeterValuePeriodic`) | Each of them |
| `TC_J_10_CSMS` | The cable is unplugged during charging: `Ended` with trigger `EVCommunicationLost`, reason `EVDisconnected` and the meter values | The `Ended` event |
| `TC_K_48_CSMS` | An external limit (source `EMS`) on EVSE 1 without a transaction: NotifyChargingLimit | The NotifyChargingLimit |
| `TC_K_50_CSMS` | The external limit on EVSE 1 is released without a transaction: ClearedChargingLimit | The ClearedChargingLimit |
| `TC_K_51_CSMS` | The external limit on EVSE 1 is released during charging: ClearedChargingLimit, then an `Updated` event with trigger `ChargingRateChanged` | Both messages |
| `TC_P_02_CSMS` | DataTransfer with `unknown_vendor_id` and `unknown_message_id` | `UnknownVendorId`, `UnknownMessageId` or `Rejected` |
| `TC_P_03_CSMS` | A StatusNotification and a TransactionEvent that carry `customData` (the event also in `transactionInfo`), then the end of that transaction | Each of them |
| `csms-v201-heartbeat` | Heartbeat | `currentTime` in RFC 3339 form |
| `csms-boot`, `csms-heartbeat` | As in 2.0.1 | As in 2.0.1 |
| `csms-status-notification` | Connector 1 `Unavailable`, then `Available` | Both StatusNotifications |
| `csms-local-start-stop` | Authorize, StartTransaction, MeterValues, StopTransaction | `Accepted` for the idTag; an integer `transactionId`; every message |
| `csms-authorize-invalid` | Authorize with `invalid_tag` | `Invalid` |
| `csms-authorize-blocked` | Authorize with `blocked_tag` | `Blocked` or `Invalid` |
| `csms-data-transfer-unknown-vendor` | As `TC_P_02_CSMS` | As `TC_P_02_CSMS` |

"Every message" means a CALLRESULT that is valid against the response schema; a CALLERROR fails the step. A failing check names the step and the answer the central system gave (`FAIL TC_C_06_CSMS: the CSMS answers Authorize with Blocked or Invalid - send_raw: response {"idTokenInfo":{"status":"Accepted"}} does not contain ...`). How the 2.0.1 set follows the test cases, and what it leaves out, is listed in [OCPP 2.0.1 conformance notes](OCPP_2.0.1_CONFORMANCE.md#csms-checks); every Part 6 CSMS test case with its requirement ids and its check, or why it has none, is in [CSMS check coverage](csms-coverage.md).

#### Checks with an operator

The scenarios in `manual/` wait for commands of the central system with [`manual_action`](#manual_action): each prints what to do (`ACTION TC_B_20_CSMS [CP-CHECK]: At the CSMS, reset station CP-CHECK with type OnIdle ...`), waits up to five minutes for the command and checks it. Run them one at a time, with someone at the central system, or unattended with [`--on-manual-action`](#unattended-manual-actions):

```bash
kirby-ocpp --url wss://csms.example.com/ocpp --id CP-CHECK --protocol ocpp2.0.1 --no-tui \
  suite conformance/csms/v201/manual --skip-tag variant --filter 'TC_B_*' --var valid_token=04A2B3C4D5
```

- The per-scenario `--timeout` does not count the time the operator takes, so the default 60 s still bounds the automatic part.
- Every operator step has an `example`: the command a central system that follows the text sends. A central system with an API can be driven from it instead of by hand: `--on-manual-action` runs a command that sends `call` with `example` (see [Unattended manual actions](#unattended-manual-actions); against `kirby-csms` all three `manual/` sets pass this way).
- Some scenarios make the station answer in a given way first with a [`reply`](#reply) step (`TC_C_38_CSMS` refuses to clear its cache, `TC_H_22_CSMS` rejects the reservation), or set a device-model variable (`TC_F_02_CSMS` turns `AuthorizeRemoteStart` on).

| Scenarios | The operator makes the central system send | The check |
| --- | --- | --- |
| `TC_B_06`, `TC_B_07` | GetVariables of one / two variables | The variables asked for, `attributeType` absent or a known one; `TC_B_07` in any order |
| `TC_B_09`, `TC_B_10` | SetVariables of one / two variables | Names, values, `attributeType` absent or `Actual` |
| `TC_B_18` | GetReport of EVSE 1 `AvailabilityState` with `componentCriteria` `Problem` (the station answers `EmptyResultSet`), then `Available` | Criteria, component and variable; the NotifyReport of the second request is answered |
| `TC_B_12`, `TC_B_13`, `TC_B_14` | GetBaseReport `ConfigurationInventory`, `FullInventory`, `SummaryInventory` | An integer `requestId` of 0 or more; every NotifyReport of the request is answered |
| `TC_B_42`, `TC_B_44` | SetNetworkProfile (the station answers `Accepted` / `Failed`) | A configuration slot and a connection profile; `TC_B_42` JSON transport and every field of the profile |
| `TC_B_20`, `TC_B_21`, `TC_B_22` | Reset `OnIdle` (idle and with a transaction) and `Immediate`, without `evseId` | The boot after the reset is accepted; the transaction events are answered |
| `TC_C_37`, `TC_C_38` | ClearCache | The CALL arrives |
| `TC_D_01` to `TC_D_04` | SendLocalList full, differential update, differential remove, full and empty | Update type, version, entries with or without `idTokenInfo` |
| `TC_D_08`, `TC_D_09` | GetLocalListVersion | The CALL arrives |
| `TC_E_21` | RequestStopTransaction | The id of the running transaction; the `Ended` event (`RemoteStop`) is answered |
| `TC_E_30`, `TC_E_34` | GetTransactionStatus with and without a transaction id | The id of the running transaction / no id |
| `TC_E_29`, `TC_E_31`, `TC_E_33` | GetTransactionStatus after the station was offline (the transaction ongoing / ended offline / without an id); the station answers `messagesInQueue` `true` | The transaction id / no id; the offline events (`Updated` with meter values, or `Ended`) are answered |
| `TC_F_01` to `TC_F_04` | RequestStartTransaction (cable first, remote first with and without `AuthorizeRemoteStart`, cable timeout) | `valid_token` and `token_type`; the `RemoteStart` events, the Authorize answer `Accepted` |
| `TC_F_06` | UnlockConnector | EVSE 1, connector 1 |
| `TC_F_11` to `TC_F_27` | TriggerMessage of MeterValues, TransactionEvent, LogStatusNotification, FirmwareStatusNotification, Heartbeat, StatusNotification | The requested message (and EVSE); the triggered message is answered |
| `TC_G_03` to `TC_G_17` | ChangeAvailability of an EVSE, the station or a connector (idle, back to operative, with a transaction) | The status and target; the StatusNotification that follows is answered |
| `TC_H_01`, `TC_H_08`, `TC_H_14`, `TC_H_15`, `TC_H_17`, `TC_H_19`, `TC_H_20`, `TC_H_22` | ReserveNow (an EVSE, any EVSE, a connector type, with a group id, refused), CancelReservation | Token and EVSE (or `connector_type`), a `groupIdToken` where the case needs one; the id of the reservation; the Reserved, Faulted and ReservationStatusUpdate messages are answered |
| `TC_K_01` to `TC_K_70` | SetChargingProfile, ClearChargingProfile, GetChargingProfiles, GetCompositeSchedule, RequestStartTransaction with a profile; in `TC_K_70` two profiles in a row | Purpose, kind, EVSE, `startSchedule` and the limit of the first period; in `TC_K_70` a different id for the second profile |
| `TC_K_52` | GetChargingProfiles while an external limit (source `EMS`) is on EVSE 1 | An integer `requestId`; the ReportChargingProfiles of the external limit is answered |
| `TC_K_100`, `TC_K_102`, `TC_K_104`, `TC_K_106` (2.1 only) | SetChargingProfile with `maxOfflineDuration` and `invalidAfterOfflineDuration`, with `limitAtSoC`, of purpose `PriorityCharging`, with `useLocalTime` and `randomizedDelay` | The new fields: an integer `maxOfflineDuration`, `invalidAfterOfflineDuration` `true`; `limitAtSoC` with `soc` and `limit`; no schedule `duration`; a `randomizedDelay` above 0 |
| `TC_K_118` (2.1 only) | UsePriorityCharging during a transaction (the station answers `Accepted`; its NotifyPriorityCharging is sent raw) | The transaction id and `activate` `true`; NotifyPriorityCharging is answered |
| `TC_F_100` (2.1 only) | TriggerMessage `CustomTrigger` `Custom2` for EVSE 1 | Message, trigger name and EVSE |
| `TC_B_100` (2.1 only) | SetNetworkProfile with a Basic Auth `identity` and `basicAuthPassword` (the station answers `Accepted`) | As `TC_B_42`, plus the identity and the password |
| `TC_I_101`, `TC_I_102`, `TC_I_105` (2.1 only) | SetDefaultTariff on EVSE 0 with energy prices for a time of day (one price; peak and off-peak, answered `TooManyElements` / `ConditionNotSupported`) | `validFrom`, `priceKwh`, `startTimeOfDay` and `endTimeOfDay` |
| `TC_I_106` (2.1 only) | SetDefaultTariff on EVSE 0 and on EVSE 1 with every price element and tax rates, then GetTariffs of EVSE 0 (the station's answers are scripted) | Each element with its tax rates; a new tariff id in the second; EVSE 0 in GetTariffs |
| `TC_I_110` (2.1 only) | SetDefaultTariff on EVSE 0, ClearTariffs of that tariff, ClearTariffs of all | The tariff id of the first command in the second; no ids in the third |
| `TC_M_101` (2.1 only) | InstallCertificate of an OEM root certificate (the station answers `Accepted`) | The certificate type; a certificate |
| `TC_M_01` to `TC_M_05` | InstallCertificate of a CSMS, manufacturer, V2G or mobility operator root certificate (the station answers `Accepted`, in `TC_M_05` `Failed`) | The certificate type; a certificate is present |
| `TC_M_12` to `TC_M_19` | GetInstalledCertificateIds of one type, two types, every type (no type); the station reports scripted hash data (SHA256, SHA384 and SHA512 in `TC_M_12`, a chain in `TC_M_15`, `NotFound` in `TC_M_19`) | The requested types |
| `TC_M_20`, `TC_M_21` | InstallCertificate, then GetInstalledCertificateIds and DeleteCertificate (three rounds, one per hash algorithm, in `TC_M_20`; the station answers `Failed` in `TC_M_21`) | DeleteCertificate carries the hash data the station reported |
| `csms-reset-soft`, `csms-reset-hard`, `csms-get-configuration`, `csms-change-configuration`, `csms-remote-start`, `csms-remote-stop`, `csms-trigger-*`, `csms-change-availability-*`, `csms-unlock-connector`, `csms-clear-cache`, `csms-send-local-list`, `csms-get-local-list-version`, `csms-reserve-now`, `csms-cancel-reservation`, `csms-set-charging-profile`, `csms-clear-charging-profile` (1.6) | The command of the name | Its key fields; the messages that follow are answered |

#### Registration checks

The scenarios in `registration/` start once the first BootNotification got any answer (`wait_boot = "answered"`). Set the central system up to answer the first boot of the station id `Pending` (with an interval of a few seconds for `TC_B_02_CSMS` and `csms-boot-pending`, long enough for the run for the others) and run each with its own `--id`:

| Scenario | The central system must |
| --- | --- |
| `TC_B_02_CSMS`, `csms-boot-pending` | Answer the first boot `Pending` and a later one `Accepted` |
| `TC_B_30_CSMS` | Answer the boot `Pending` or `Rejected`, then a StatusNotification the station sends anyway with CALLERROR `SecurityError` |
| `TC_B_31_CSMS` | Answer the boot `Pending`; at the operator's request send TriggerMessage `BootNotification` and accept the triggered boot |

`kirby-csms` answers this way when a one-time `result` fault on `BootNotification` gives the first answer; its [registration gate](csms.md#registration-gate) refuses the early StatusNotification. With the HTTP API on:

```bash
kirby-csms ctl faults add BootNotification --kind result --times 1 --station CP-REG --payload '{"status":"Pending","interval":300,"currentTime":"2026-12-01T00:00:00Z"}'
```

### Conformance family

A family of scenarios tagged `conformance` checks how a station behaves when the central system sends its commands and misbehaves: refused tags, `Pending` and `Rejected` boot answers, remote start and stop, resets, unlock, trigger messages, configuration, reservation, charging profiles, firmware and diagnostics status sequences, meter value formats and scripted replies.

- The files are in `conformance/scenarios/` (`01-authorize-rejected.toml` to `15-scripted-replies.toml`, scenario names `conformance-<topic>`), next to the script that drives them, `conformance/csms-script.toml`.
- They live in the source tree, not in the [built-in scenarios](#built-in-scenarios), and are not part of the release archives; the commands below run from a checkout. Every scenario needs a peer that sends CALLs and prepares answers, so none passes against a passive central system.

```bash
kirby-csms --listen 127.0.0.1:9000 --no-tui --script conformance/csms-script.toml --timeout 180 --junit csms-junit.xml &
CSMS=$!
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-CONF --no-tui suite conformance/scenarios \
  --tag conformance --junit junit.xml --report suite.json
status=$?
wait $CSMS || status=1
exit $status
```

Rules for a run:

- Use the station id `CP-CONF` (the script's variable `station`; `kirby-csms --script ... --var station=ID` and `suite --id ID` change both).
- Run the whole family in one go, in file order, with the default `--jobs 1` and without `--retries`: the script waits for the scenarios in order, and a repeated scenario would find the script already past its section. To run a subset, copy the script and keep only the sections of those topics (each section is a block between the `# NN conformance-...` comment lines, in the order of the scenario files).
- A run takes about six seconds. A scenario against a central system that never sends the commands (for example a plain `kirby-csms`) fails at its first `expect_call` of direction `in`.
- To use another central system as the sender, make it send the commands of a scenario, with the payloads of the script section, after it received the scenario's `ready:` message; the table below and the sections of the script list the commands and answers.

#### How the two sides are driven

A scenario runs on an emulated station; a [CSMS script](#csms-scripts) runs in `kirby-csms`. They meet through DataTransfer messages of vendor `kirby-ocpp.conformance`:

1. The scenario opens with a DataTransfer whose `messageId` is `ready:<topic>`. The script section for that topic waits for it (`wait_call`).
2. The script prepares what the scenario needs (`inject_fault` with kind `invalid_payload` answers the next CALLs of an action with a given payload and uses itself up, so nothing leaks into the next scenario), and sends the CSMS commands. Where the scenario must not act before the preparation is done, the script sends `go:<topic>` and the scenario waits for it with `expect_call` of direction `in`.
3. A second `ready:<topic>-...` message from the scenario lets the script continue after a state change it has to wait for (for example the running transaction before `RemoteStopTransaction`).
4. The scenario asserts what the station sent and its state (`expect_call`, `wait_for`); the script asserts the answers to its commands (`expect_status`, `expect_payload`, `expect_error`). Both verdicts count: `suite` and `kirby-csms --script` each exit 0 only when everything passed.
5. Every scenario ends with a DataTransfer whose `messageId` is `done:<topic>`, and the script section ends by waiting for it. The station then has answered every command of the section before it is torn down. Without this, a scenario that ends on the arrival of the last command could close the connection before the reply was written; the script step would fail, the script (and with it `kirby-csms`) would end, and the next scenario would wait for a central system that is gone.
6. The script ends after the last scenario and `kirby-csms` then closes the connection. The script pauses one second first, so that the station takes the answer to its last message before the close arrives (a station that sees the close first reports its pending call as lost).

Every scenario uses `expect_call` on its own `ready:` message to start its observation window, so frames from the station's startup are not mistaken for the ones under test.

| Scenario | The script sends or prepares | The scenario asserts |
| --- | --- | --- |
| `conformance-authorize-rejected` | Next Authorize answered `Blocked`, next StartTransaction answered `Invalid` with transaction id 9001 | Authorize status `Blocked`; `start_tx` status `Invalid`; a StopTransaction for 9001 with reason `DeAuthorized`; no transaction left on connector 1 |
| `conformance-boot-pending` | Next two BootNotification CALLs answered `Pending` with interval 1 | Registration `Pending`; the BootNotification CALLs are sent again (three in all); registration `Accepted` after the normal answer |
| `conformance-boot-rejected` | The same with `Rejected` | The same with `Rejected` |
| `conformance-remote-start-stop` | StartTransaction answered with id 4242; RemoteStartTransaction (connector 1, idTag `CONF-TAG`), then RemoteStopTransaction for 4242; both must be `Accepted` | The commands arrive; StartTransaction for the tag and connector; transaction active; StopTransaction 4242 with reason `Remote`; connector idle |
| `conformance-reset-soft` | Reset `Soft`, must be `Accepted` | Reset arrives; a new BootNotification on the same connection; registration `Accepted`; still connected |
| `conformance-reset-hard` | Reset `Hard`, must be `Accepted` | Reset arrives; a BootNotification after the station reconnected; registration `Accepted`; connected |
| `conformance-unlock-connector` | UnlockConnector for connector 1 (`Unlocked`) and 99 (`NotSupported`) | Both commands arrive |
| `conformance-trigger-message` | TriggerMessage for Heartbeat, MeterValues (connector 1), DiagnosticsStatusNotification, FirmwareStatusNotification, StatusNotification (connector 1) and BootNotification, each `Accepted` | The messages arrive in that order, with status `Idle`, `Idle` and `Available` where the message has one |
| `conformance-configuration` | ChangeConfiguration `HeartbeatInterval=60` (`Accepted`), GetConfiguration returning the new value, a change of read-only `NumberOfConnectors` (`Rejected`), an unknown key (`NotSupported`), GetConfiguration listing it in `unknownKey` | The five commands arrive |
| `conformance-reservation` | ReserveNow (connector 1, id 7, idTag `CONF-TAG`, expiry in 2099; `Accepted`), then CancelReservation 7 (`Accepted`) | Connector 1 `Reserved`, then `Available` again |
| `conformance-charging-profile` | SetChargingProfile with a valid profile (`Accepted`) and with stack level 9999 (`Rejected`), GetCompositeSchedule (`Accepted`), ClearChargingProfile 1 (`Accepted`, then `Unknown`) | The commands arrive |
| `conformance-firmware-status` | UpdateFirmware with a retrieve date in the past | FirmwareStatusNotification `Downloading`, `Downloaded`, `Installing`, `Installed`, in order |
| `conformance-diagnostics-status` | GetDiagnostics | DiagnosticsStatusNotification `Uploading`, `Uploaded`, in order |
| `conformance-meter-values` | ChangeConfiguration `MeterValuesSampledData=Energy.Active.Import.Register,Power.Active.Import` (`Accepted`) | A MeterValues with exactly those two samples after `meter`: context `Sample.Periodic`, format `Raw`, units `Wh` and `W`, energy `1000` |
| `conformance-scripted-replies` | Reset (`Soft`) and UnlockConnector, expecting a `Rejected` Reset answer and a CALLERROR | Two [`reply`](#reply) steps with `must_fire`; both commands arrive; the station stayed registered |

The scenarios stop at the first failing step like any scenario, with the step name in the report (`PASS conformance-reset-soft`, `FAIL conformance-reset-soft: Reset (Soft) arrives - timed out ...`). They appear in reports and JUnit like any other scenario. The scenario names are stable, and the family grows by new files and by new sections in the script. A test in the `kirby-csms` crate (`tests/conformance.rs`) runs the whole family against the real `kirby-csms` binary and the script.

### OCPP 2.0.1 conformance family

A second family checks an OCPP 2.0.1 station the same way: `conformance/v201/scenarios/` (`01-boot-pending.toml` to `18-certificates.toml`, scenario names `conformance-v201-<topic>`, tags `conformance` and `ocpp2.0.1`) next to its own script, `conformance/v201/csms-script.toml`.

- The script declares `ocpp_version = "2.0.1"`, so its report does too (a script without the key reports `1.6`).
- The two families cannot share a script: its sections run in file order and both use station id `CP-CONF`.
- The handshake is the one of the 1.6 family (`ready:`, `go:` and `done:` DataTransfer messages of vendor `kirby-ocpp.conformance`, see [How the two sides are driven](#how-the-two-sides-are-driven)); where a scenario must not act before the script has seen the effect of a command, it sends further `ready:<topic>-<n>` messages. The commands are raw `call` payloads in the 2.0.1 shape.
- The rules for a run are those of the 1.6 family: station id `CP-CONF`, the whole family in one go in file order, `--jobs 1`, no `--retries`. The 2.0.1 station, started with the default one EVSE, passes the family in about eight seconds. The script has one section per scenario, between the `# NN conformance-v201-...` comment lines.

```bash
kirby-csms --listen 127.0.0.1:9000 --no-tui --subprotocol require:ocpp2.0.1 \
  --script conformance/v201/csms-script.toml --timeout 180 --junit csms-junit.xml &
CSMS=$!
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-CONF --protocol ocpp2.0.1 --no-tui \
  suite conformance/v201/scenarios --tag conformance --junit junit.xml --report suite.json
status=$?
wait $CSMS || status=1
exit $status
```

| Scenario | The script sends or prepares | The scenario asserts |
| --- | --- | --- |
| `conformance-v201-boot-pending` | Next BootNotification answered `Pending` (interval 1), its repeat `Pending` (interval 300); then SetVariables and GetVariables (`OfflineThreshold`, `Accepted`), GetBaseReport (`FullInventory`, `Accepted`), RequestStartTransaction (`Rejected`) and TriggerMessage(BootNotification) (`Accepted`) while the station is pending | Registration `Pending`; BootNotification again after the interval; the commands arrive; the station sends the report; a BootNotification with reason `Triggered`; registration `Accepted`; StatusNotification `Available` for the EVSE |
| `conformance-v201-boot-rejected` | Next two BootNotification CALLs answered `Rejected` (interval 1); GetBaseReport, which must fail with a CALLERROR | Registration `Rejected`; BootNotification again after the interval; the command arrives; a third BootNotification; registration `Accepted`; StatusNotification `Available` |
| `conformance-v201-reset` | Reset `OnIdle` on an idle station (`Accepted`); after a transaction started, Reset `Immediate` (`Accepted`) | Each reset: a BootNotification with reason `RemoteReset`, registration `Accepted`, StatusNotification for the connector (`Available`, then `Occupied` because the cable stays plugged in); the immediate reset first sends the `Ended` TransactionEvent (trigger `ResetCommand`, reason `ImmediateReset`, charging state `EVConnected`) |
| `conformance-v201-remote-start-stop` | RequestStartTransaction with the cable plugged in (`Accepted`); RequestStopTransaction for an unknown id (`Rejected`) and for the running transaction (`Accepted`); RequestStartTransaction with the cable unplugged (`Accepted`) | Authorize for the token; `Started` TransactionEvent with trigger `RemoteStart` and the `remoteStartId`; `Ended` with trigger `RemoteStop` and reason `Remote`; after the second remote start the transaction starts when the cable is plugged in |
| `conformance-v201-unlock-connector` | UnlockConnector for EVSE 1 connector 1 with no cable and with the cable plugged in (`Unlocked`), and for connector 999 (`UnknownConnector`) | The three commands arrive |
| `conformance-v201-trigger-message` | TriggerMessage for Heartbeat, StatusNotification (`Available`, later `Occupied`), MeterValues and TransactionEvent (`Accepted`), BootNotification after an accepted boot (`Rejected`) and PublishFirmwareStatusNotification (`NotImplemented`) | The Heartbeat; StatusNotification `Available`, then `Occupied`; MeterValues of EVSE 1 with context `Trigger`; a TransactionEvent with trigger `Trigger` and charging state `Charging` |
| `conformance-v201-device-model` | GetVariables and SetVariables for one and for two variables, an unknown component, an unknown variable, the attribute type `Target` and the read-only `SecurityProfile`; GetBaseReport `ConfigurationInventory` and `FullInventory` | Every command arrives, in that order; a NotifyReport for each report request |
| `conformance-v201-change-availability` | ChangeAvailability for the EVSE, the whole station and the connector, to `Inoperative` and back, and to the status it already has (`Accepted`); for the EVSE and for the station during a transaction (`Scheduled`) | StatusNotification `Unavailable` and `Available` after each change; after a transaction the connector is reported `Unavailable` when the transaction ends, and `Occupied` when the EVSE is operative again with the cable plugged in |
| `conformance-v201-transaction-status` | GetTransactionStatus for an unknown id, a running, an ended and a second transaction, and without an id; the next TransactionEvent refused with a CALLERROR (the event then waits in the queue) | Every query arrives; the script checks `ongoingIndicator` and `messagesInQueue` of each answer |
| `conformance-v201-transaction-retry` | One TransactionEvent refused with a CALLERROR; then four refusals, with `MessageAttempts` 3 and `MessageAttemptInterval` 1 | The refused event is sent again and accepted; with every attempt refused it is sent three times (the same `seqNo`) and then dropped (the queue empties); the script finds one refusal unused |
| `conformance-v201-meter-values` | SetVariables of `TxStartedMeasurands`, `TxUpdatedMeasurands` and `TxEndedMeasurands` to energy and power (`Accepted`) | One sample per measurand in the `Started` (`Transaction.Begin`), `Updated` (`Sample.Periodic`) and `Ended` (`Transaction.Begin` and `Transaction.End`) TransactionEvent |
| `conformance-v201-scripted-replies` | Reset (`OnIdle`) and UnlockConnector, expecting a `Rejected` Reset answer and a CALLERROR | Two [`reply`](#reply) steps with `must_fire`; both commands arrive; the station stayed registered |
| `conformance-v201-local-list` | SendLocalList (full, differential update, differential remove, empty differential and full lists, a differential list with an old version) with GetLocalListVersion after each; a full list with an `Invalid` token and `LocalPreAuthorize` turned on; `LocalAuthListCtrlr.Enabled` set to `false` | Every command arrives; `Accepted` answers and `VersionMismatch` for the old version; the versions 5 to 9 and 0 with the list disabled; for the listed `Invalid` token an `Authorize` and then a `Started` event |
| `conformance-v201-reservation` | ReserveNow for a specific EVSE, any EVSE, a connector type and a group; a remote start with another token; CancelReservation; ChangeAvailability of the reserved EVSE; `ReservationCtrlr.Enabled` set to `false` and back | `Accepted`, `Occupied`, `Unavailable` and `Rejected` answers as the state requires; `Reserved` and `Available` status notifications; the `Started` event of a token or group carries the `reservationId`; `Removed` update when the EVSE becomes unavailable |
| `conformance-v201-get-report` | GetReport with the criterion `Enabled`, with `EVSE.AvailabilityState` of EVSE 1, with `Available` and that variable, with `Problem` and that variable, with one and with all instances of `DeviceDataCtrlr.ItemsPerMessage`, and with `EVSE.AvailabilityState` without an EVSE id | `Accepted` and a `NotifyReport` with the matching `requestId`, items and characteristics; `EmptyResultSet` for `Problem` |
| `conformance-v201-master-pass` | `AuthCtrlr.MasterPassGroupId` set to `PARENTTAG`; the CSMS names the group in an `Authorize` answer once, then turns `LocalPreAuthorize` on while the token is cached | The master pass starts no transaction; the running transaction ends with `stoppedReason` `MasterPass` and the master pass token, from the answer and from the cache |
| `conformance-v201-local-list-auth` | SendLocalList (a `Blocked`, an `Expired`, an `Accepted` and an `Invalid` token), Reset, GetLocalListVersion, `LocalPreAuthorize` turned on | Version 5 after the reboot; for the `Blocked` and `Expired` entries an `Authorize` and the answer `Blocked` and `Expired`; for the `Invalid` entry of the group an `Authorize`, the answer `Invalid` and no change of the running transaction; an `Accepted` token of the same list group ends a transaction with `StopAuthorized` |
| `conformance-v201-certificates` | InstallCertificate of a CSMS, manufacturer, V2G and mobility operator root (`Accepted`, again `Accepted`), of text that is no certificate (`Rejected`); GetInstalledCertificateIds of all types and of the CSMS root (`Accepted`), DeleteCertificate of that root (`Accepted`, then `NotFound`); TriggerMessage(SignV2GCertificate) without a SECC id (`Rejected`) and TriggerMessage(SignChargingStationCertificate) (`Accepted`); CertificateSigned with a certificate for another key (`Rejected`) | The commands arrive; the roots are installed; a SignCertificate of type `ChargingStationCertificate`; the security event `InvalidChargingStationCertificate` |

The mapping of the scenarios to the test cases of OCPP 2.0.1 Part 6 is in [OCPP 2.0.1 conformance notes](OCPP_2.0.1_CONFORMANCE.md#conformance-scenarios). A test in the `kirby-csms` crate (`tests/conformance_v201.rs`) runs the whole family against the real `kirby-csms` binary and the script.

## CSMS scripts

`kirby-csms --script FILE` starts the server, runs the script against the stations that connect, prints the report and exits with its verdict. The stations are external processes (for example `kirby-ocpp`) that connect while the script waits. Steps run in order and the first failing step stops the run (later steps are `SKIP`). A directory or several `--script` paths run a suite, see [Script suites](#script-suites).

- Top-level keys: `name` (required, not empty), an optional `[vars]` table (see [Script variables](#script-variables-capture-and-payload-checks)), `[[steps]]` (at least one), optional `[[cleanup]]` steps (see [Cleanup steps](#cleanup-steps)), `check_schemas` (default `false`, see [Schema checks](#schema-checks)), and `description`, `ocpp_version`, `schema` and `tags` as in [File header keys](#file-header-keys). Other top-level keys are rejected.
- `ocpp_version` is `"1.6"` (the default), `"2.0.1"` or `"2.1"`. The 2.0.1 and 2.1 grammars are the same; the report and the JUnit class name (`ocpp2.1.<script name>`) carry the declared version.
- Unknown fields inside a step are rejected, naming the step.

```toml
name = "smoke"

[[steps]]
action = "respond"                # answer every DataTransfer with this CALLRESULT
call = "DataTransfer"
payload = { status = "Accepted" }

[[steps]]
action = "wait_station"
station = "CP-1"
booted = true                     # also wait for its BootNotification
timeout_ms = 20000

[[steps]]
action = "wait_call"
call = "StartTransaction"
payload_contains = { connectorId = 1 }
timeout_ms = 20000

[[steps]]
name = "heartbeat interval accepted"
action = "call"
station = "CP-1"
call = "ChangeConfiguration"
payload = { key = "HeartbeatInterval", value = "60" }
expect_status = "Accepted"

[[steps]]
name = "unknown command is refused"
action = "call"
station = "CP-1"
call = "Nonsense"
expect_error = true
```

Run it with a station in another process:

```bash
kirby-csms --listen 127.0.0.1:9000 --script smoke.toml --report report.json --junit junit.xml --timeout 120 &
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 run --scenario charge-session
wait
```

The main steps are bounded by `--timeout` (default 60 s, 1 to 86400): the step running at that moment fails with `the script --timeout was reached` and the rest are skipped. The time a [`manual_action`](#manual-actions) waits for a person does not count. The `[[cleanup]]` steps then still run, see [Cleanup steps](#cleanup-steps). Other `kirby-csms` flags (`--listen`, TLS, security profile, `--json`, ...) are in [configuration.md](configuration.md).

Exit codes: 0 when the script passed, 1 for a failed or timed-out step, 2 for a usage or script error, 130 for SIGINT. The full table is in [configuration.md](configuration.md#kirby-csms---script).

The report has the shape of an emulator scenario report (see [Reports](#reports)). Its `station` names the station when every step that ran and names a station (`station = ...`) resolved to the same id; otherwise the key is absent.

### Script suites

```bash
kirby-csms [server options] --script PATH [--script PATH...] [--report suite.json] [--junit junit.xml] [--timeout 60] [--fail-fast] [--var NAME=VALUE]
  [--filter GLOB] [--skip GLOB] [--tag TAG] [--skip-tag TAG] [--on-manual-action COMMAND]
  [--github-annotations] [--summary-md summary.md]
```

A directory, several `--script` paths, or one file with a suite flag (`--filter`, `--skip`, `--tag`, `--skip-tag`, `--fail-fast`, `--github-annotations`, `--summary-md`) run a suite: the scripts run one after another in the same `kirby-csms` process, against the stations that are connected, and the run ends with one suite summary. One file without those flags runs on its own, as described above.

- A directory adds the `*.toml` files directly inside it, sorted by file name; subdirectories (such as `manual/`) are entered only when named with their own `--script`. An empty directory is a usage error. The order of the paths is kept, and a file named twice, or a file and its directory, runs once.
- All files load first: a bad file exits 2 with `file:line:column` before the server binds.
- Selection works as for [`kirby-ocpp suite`](#selecting-scenarios), on the script `name` and the top-level `tags`: `--filter GLOB`, then `--skip GLOB`, then `--tag TAG` (every given tag), then `--skip-tag TAG` (any given tag); each repeatable. A selection that leaves nothing exits 2 with `the selection ... matches none of the N scripts`.
- Script names that appear twice get their file appended in the output and the reports (`name (path)`).
- `--var` is set in every script; a script that does not use the variable (neither in `[vars]` nor as `${NAME}` in a step) gets a `warning:` line on stderr, and the run goes on.
- Each script starts with its own view of the stations' CALLs: a `wait_call` matches only CALLs that arrived after its script started (the first script also sees the CALLs of stations that connected at startup). A station that booted during an earlier script therefore does not satisfy a later `wait_call BootNotification`; `wait_station` checks the current connection state and is not affected.
- `--timeout` applies to each script on its own.
- When a script ends, the response rules its `respond` steps set (in the scope they set them) and the faults its `inject_fault` steps stored are removed, so the next script starts from the server's own answers. A `respond` without `station` and `protocol` replaced the server-wide answer of its action; removing it restores the built-in answer, also when a `[[rule]]` of the configuration file had set that answer before.
- `--fail-fast` stops after the first failed script; the rest are reported as SKIP.
- Every script that ran prints its report as a single run does (`script NAME`, one line per step, then `PASSED` or `FAILED`; with `--json` one `report` line). The run ends with `suite: 2/3 scripts passed, FAILED: a, SKIPPED: b`, or with `--json` the suite summary as the last line.
- `--report` writes the suite summary with exactly the keys of the [`kirby-ocpp suite` summary](#output-and-exit-codes) (`"type": "suite_report"`, `scenarios` holds one entry per script with its unchanged script report under `report`). The summary's `ocpp_version` is that of the first script; every entry carries its own. `retries` is always `0` and `flaky_names` empty.
- `--junit` writes one `<testsuite>` per script that ran; the `classname` is `ocpp<version>.<script name>` (`ocpp2.0.1.TC_G_18_CS`) and the test case names are the step names.
- `--github-annotations` and `--summary-md` work as for [`kirby-ocpp suite`](#github-annotations-and-summary), with `kirby-csms suite` as the summary heading. An annotation carries a `line` only for a script without `[[cleanup]]` steps whose steps are all `[[steps]]` tables.

Exit codes: 0 when every selected script passed, 1 when any failed, 2 for a usage or load error, 130 for SIGINT. On SIGINT and SIGTERM the running script ends as an `error` row (`interrupted`), the rest are `skipped`, and the reports are written for what finished.

```bash
kirby-csms --listen 127.0.0.1:9000 --no-tui --script checks/ --var station=CP-1 \
  --tag smoke --junit junit.xml --report suite.json --timeout 120
```

### Steps

Every step takes an optional `name`. `timeout_ms` must be between 1 and 86400000. The default step names in reports are `wait_station CP-1`, `wait_call StartTransaction`, `wait_call StatusNotification|NotifyEvent` (for a `call` array), `call CP-1 ChangeConfiguration`, `sleep 100 ms`, `respond DataTransfer`, and so on, with their variables substituted (`wait_station ${station}` reads `wait_station CP-1`); a given `name` is shown as written, without substitution.

**Waiting**

| Action | Fields | What it does |
| --- | --- | --- |
| `wait_station` | optional `station`, `count`, `booted` (default `false`), `timeout_ms` (default 30000) | Wait until `station` is connected and/or at least `count` stations are (default: 1). `booted = true` also needs the BootNotification, not only the open socket |
| `disconnect` | `station`, optional `timeout_ms` (default 5000) | Close this station's connection and refuse its reconnect attempts until released. |
| `reconnect` | `station`, optional `timeout_ms` (default 30000) | Let the station back in and wait for its next connection on the same OCPP version. |
| `wait_call` | `call`, optional `station`, `payload_contains`, `after`, `capture`, `timeout_ms` (default 5000) | Wait for an inbound CALL (from a given station, matching `payload_contains`); `capture` stores values of the matched payload. `call` is an action name or an array of 1 to 32 names (any of them matches) |
| `expect_no_call` | `call`, `within_ms`, optional `station`, `payload_contains`, `after` | Pass when no matching inbound CALL arrives within `within_ms` (1 to 86400000) from the start of this step, or of the `after` step. Fails as soon as one arrives, naming it. `call` as in `wait_call`. `within_ms` may also be one variable, such as `"${retry_window_ms}"`, read when the step runs: a number, or a string of digits as `--var` gives it |
| `manual_action` | `text`, either `call` or `confirm = true`, optional `station`, `payload_contains`, `capture`, `example`, `timeout_ms` (default 300000) | [Ask for an action at the station](#manual-actions). Wait for the resulting CALL or for confirmation. |
| `sleep` | `ms` | Wait (at most 86400000) |
| `set_time` | `var`, optional `offset_s` (integer seconds or a variable, positive or negative, within 10 years), `base` | Set the variable `var` to a date-time: `base` plus `offset_s`, or the central system's clock plus `offset_s` without `base`. `base` is an RFC 3339 date-time and is substituted, so `base = "${station_time}"` counts from a time captured from the station. The result is an RFC 3339 UTC string such as `2026-12-04T12:01:00Z` (with milliseconds when the clock is used), ready for `expiryDateTime`, `startSchedule` or `validTo`. A bad `base` fails the step |

**Sending commands**

| Action | Fields | What it does |
| --- | --- | --- |
| `call` | `station`, `call`, `payload` (default `{}`), `expect_status`, `expect_payload`, `expect_error`, `capture`, `on_reconnect`, `timeout_ms` (default 5000) | Send a CALL and check the answer. With `on_reconnect = true`, send it as soon as the station reconnects. |
| `sign_certificate` | `station`, optional `valid_days` (1 to 3650, default 365), `expired` (default `false`), `expect_status`, `expect_error`, `timeout_ms` (default 5000) | Sign the last CSR the station sent in a `SignCertificate` again with the signing CA (`--signing-ca-cert`) and send `CertificateSigned`, then check the answer like `call`. `expired = true` issues a certificate that has already expired. Fails without a signing CA or a CSR; see [Signing CA](csms.md#signing-ca) |

**Shaping the answers to the stations**

| Action | Fields | What it does |
| --- | --- | --- |
| `respond` | `call`, `payload`, optional `station`, `protocol` | Answer every inbound CALL of that action with this CALLRESULT payload; with `station` (and/or `protocol`) only that station's (that protocol's) CALLs, see [Response rules and fault injection](csms.md#response-rules-and-fault-injection) |
| `clear_respond` | `call`, optional `station`, `protocol` | Remove that responder (the one of the same scope) |
| `inject_fault` | `call`, `kind`, `payload`, `times` (default 1), optional `station`, `protocol`, `capture_id` | Make the next `times` CALLs of that action fail, see the kinds below. `capture_id = "name"` stores the id of the fault in the variable `name` |
| `remove_fault` | `id` | Remove one stored fault by id (`${var}` works); the step fails when no such fault is stored |

**Inspecting state**

| Action | Fields | What it does |
| --- | --- | --- |
| `forget` | `station` | Forget a disconnected station; fails for an unknown or a connected station |
| `history` | `station`, optional `limit`, `expect_action` | Read the station's frame history; with `expect_action` the step fails unless the newest `limit` frames hold a CALL of that action |
| `rules` | optional `station`, `expect_actions` | Read the per-station rules (of `station`, or all); with `expect_actions` the step fails unless the sorted list of actions equals it |
| `faults` | optional `station`, `expect_count` | Read the stored faults (of `station`, or all); with `expect_count` the step fails unless that many faults are stored |

**`call` checks.** `expect_status` checks `payload.status`; `expect_payload` checks a payload subset (see [Script variables](#script-variables-capture-and-payload-checks)); `expect_error = true` wants a CALLERROR. `expect_error` together with `expect_status`, `expect_payload` or `capture` is a script error. Without any of them, any CALLRESULT passes and a CALLERROR fails. Payloads are sent as given, not schema-checked; the answers are, with [`check_schemas`](#schema-checks). A `call` name close to a central-system action of the declared `ocpp_version` (of any version without one) but not equal to it is a load error with a suggestion (`RequestStartTransacton`: did you mean `RequestStartTransaction`?); a name like no action is sent as is.

**`inject_fault` kinds**

| `kind` | Effect on the station's CALL |
| --- | --- |
| `call_error` | Answer with CALLERROR `InternalError` ("injected CALLERROR") |
| `silence` | Never answer |
| `close` | Close the connection |
| `invalid_payload` | Answer with a CALLRESULT carrying the given `payload` as is (`payload` is required; use it to send schema-invalid data) |
| `result` | The same, for a regular answer to the next `times` CALLs only, such as a boot answered `Pending` once; listed with kind `result` |

**`wait_call` matching**

- `wait_call` consumes the CALL it matches: each inbound CALL satisfies at most one `wait_call`, but waits may come in any order (a later wait can match a CALL that arrived before the previous wait's match).
- CALLs that arrive while other steps run are kept (the last 10 000, at most about 16 MiB). Only CALLs whose action some `wait_call`, `manual_action` or `expect_no_call` of the script (main or cleanup) names are remembered, and their payload only if a `wait_call` or `manual_action` for that action uses `payload_contains` or `capture`, or an `expect_no_call` names it. CALLs a `wait_call` already took are dropped first when the memory limit is reached.
- If the event stream lagged (events were lost), a `wait_call` that was already waiting when the loss happened and finds no match fails at once with a lost-events error instead of waiting out its timeout; waits that start later are not affected. An `expect_no_call` fails with that error when events were lost after its window opened.
- A `wait_call` (or `manual_action`) that times out says what it saw instead: the newest CALL of the named actions (from that station, after the `after` mark) that no step took and that did not match, with its payload (secrets redacted, cut to about 200 characters), for example `no matching Authorize CALL within 5000 ms; the newest Authorize CALL from CP-1 did not match: {"idTag":"OTHER"}`. When there is none, the reason says that no such CALL arrived, or that earlier steps took every one. The report's `expected` is the `payload_contains` pattern and `actual` the CALL it names.
- `payload_contains` (and `expect_payload` of `call`) takes the [match operators](#match-operators) of emulator scenarios: `{ connectorStatus = { "$in" = ["Unavailable", "Faulted"] } }`, `{ "$or" = [p, q] }` at the top, and so on. Without operators the subset rule is unchanged: objects by key, arrays element by element at equal length, anything else equal. Every key that starts with `$` is an operator: an unknown operator, an operand of the wrong kind or an object that mixes `$` keys and plain keys is a load error naming the step. An operand may be a variable written as exactly `"${name}"` where scenarios allow it; a value of the wrong kind then fails the step.

**`after`: only CALLs after a step started**

- `after = "<name>"` on `wait_call` or `expect_no_call` counts only CALLs the server received after the step of that `name` started. Use it to tie a wait to the command that causes the CALL, so an older CALL of the same action cannot satisfy it: after a `Reset`, wait for the `BootNotification` with `after` naming the reset step, not with `wait_station booted = true` (the station is still known as booted from its first boot).
- The step is marked when it starts, not when it ends, because a station may send the CALL before the server has seen its answer. A `wait_call` or `manual_action` that took a CALL is marked when that CALL arrived instead: `after` naming the step that waited for the `BootNotification` counts only what the station sent after that boot, even when it rebooted so fast that its StatusNotification arrived before the step started.
- `after` must name an earlier step (a main step, or for a cleanup step a main step or an earlier cleanup step). An unknown name, the step's own name or the name of a later step is a load error. Once any step uses `after`, step names must be unique across `[[steps]]` and `[[cleanup]]`. The value is a step name, never substituted.
- If the named step did not run (it was skipped), the step with `after` is skipped too.
- An `expect_no_call` window runs from the named step's start for `within_ms`. If that time is already over when the step runs, it checks the CALLs that arrived in the window and ends at once. CALLs a `wait_call` already took do not count.

```toml
[[steps]]
name = "EVSE made inoperative"
action = "call"
station = "CP-1"
call = "ChangeAvailability"
payload = { operationalStatus = "Inoperative", evse = { id = 1 } }
expect_payload = { status = "Accepted" }

[[steps]]
name = "EVSE reported unavailable"
action = "wait_call"
station = "CP-1"
call = ["StatusNotification", "NotifyEvent"]
after = "EVSE made inoperative"
payload_contains = { "$or" = [
  { evseId = 1, connectorStatus = "Unavailable" },
  { eventData = { "$contains" = [{ actualValue = "Unavailable", variable = { name = "AvailabilityState" } }] } },
] }
timeout_ms = 30000

[[steps]]
name = "no transaction started"
action = "expect_no_call"
station = "CP-1"
call = "TransactionEvent"
after = "EVSE made inoperative"
payload_contains = { eventType = "Started" }
within_ms = 5000
```

### Testing a connection loss

Use `disconnect` on a connected station. The server closes its WebSocket with code 1001 and rejects new connections for that station with HTTP 503. Other stations stay online. The station must retry on its own. Use `reconnect` to let it back in. The script releases any remaining stations before cleanup and also on cancellation.

To inspect the station's queue before it can drain, replace `reconnect` with a `call` that sets `on_reconnect = true`. The server sends this first command on the new connection before processing the station's queued messages. The timeout covers both reconnecting and answering the command. Either form releases the station once.

```toml
[[steps]]
action = "disconnect"
station = "CP-1"

[[steps]]
action = "manual_action"
station = "CP-1"
text = "Unplug the EV and confirm."
confirm = true
example = { action = "unplug", evse = 1 }

[[steps]]
action = "call"
station = "CP-1"
on_reconnect = true
call = "GetTransactionStatus"
expect_payload = { messagesInQueue = true }
timeout_ms = 30000
```

This example assumes an active OCPP 2.x transaction that ends on unplug. The check of `messagesInQueue` fails if the station queued no event.

### Manual actions

`manual_action` asks a person or a program to do something at the station, such as presenting a card or plugging in a cable.

- `text` (required, 1 to 1000 characters) says what to do. Use `call` for the expected action or an array of 1 to 32 actions. `payload_contains` and `capture` work as in `wait_call`.
- For actions with no immediate message, use `confirm = true` without `call`, `payload_contains` or `capture`. Press Enter on an empty line after the prompt. With `--on-manual-action`, an exit status of 0 confirms the step. Without the hook, `--stdin` would compete for the same input and the script will not load. The prompt's `call` is an empty string.
- With `after` pointing to a confirmation step, `expect_no_call` checks messages received since the prompt appeared and for the full `within_ms` after confirmation.
- Only CALLs the server received after the step started count, so an earlier CALL of the same action (from before the prompt) cannot satisfy it.
- `example` (optional) is an emulator step that does the same thing, a table with a string `action` such as `{ action = "plug", evse = 1 }`. The script checks only that shape and hands it on with the prompt.
- `timeout_ms` (1 to 86400000, default 300000: five minutes) bounds the whole step, the action and the wait for the CALL.
- `text`, `station`, `example` and `payload_contains` take `${name}` variables.

The step prints the prompt in the form `kirby-ocpp` uses for its own `manual_action`, then waits:

```text
ACTION card-checks [CP-1]: Present card TAG1 at the reader. Waiting up to 300 s for Authorize.
```

`card-checks` is the script's `name`; the station part is left out when the step names none. With `--json` the prompt is a JSON line with the keys of the emulator's prompt: `type` (`"manual_action"`), `schema`, `scenario` (the script's `name`), `station` (null without one), `step` (its position in the report, from 1), `text`, `call` (several actions joined with `|`), `example` (null without one) and `timeout_ms`.

While the step waits for a person, the script `--timeout` does not run down.

`--on-manual-action COMMAND` carries out the steps without a person, so scripts that need one run in CI:

- The command runs through the system shell (`sh -c`, on Windows `cmd /C`) once per step, after the prompt is printed.
- Its stdin is the prompt's JSON object (the line `--json` prints, the same keys as the `kirby-ocpp` `manual_action` line) followed by a newline. Its environment adds `KIRBY_CSMS_ACTION_SCENARIO` (the script's `name`), `KIRBY_CSMS_ACTION_STATION` (empty when the step names none), `KIRBY_CSMS_ACTION_STEP` (from 1), `KIRBY_CSMS_ACTION_CALL` (several actions joined with `|`), `KIRBY_CSMS_ACTION_EXAMPLE` (the `example` as JSON, empty when the step has none) and `KIRBY_CSMS_ACTION_TEXT`, all with variables substituted.
- Its stdout and stderr go to the stderr of `kirby-csms`, so the events, the report and the `--json` lines on stdout stay clean.
- With `call`, the step waits for the command to exit, then for the CALL. A CALL the station sends while the command still runs counts. A command that cannot start or exits with a status other than 0 fails the step at once: `the manual action was not done: --on-manual-action command exited with status 3 (its output is on stderr)`. Exiting 0 changes nothing else: the step passes only when the CALL arrives and matches. The command and the wait share the step's `timeout_ms`; a command still running then is stopped and the step fails.
- Nobody is waited for, so the script `--timeout` keeps running.

Against `kirby-ocpp`, its [`ctl step`](configuration.md#kirby-ocpp-ctl) runs the example on the station (start `kirby-ocpp` with `--api-listen 127.0.0.1:9200`):

```bash
kirby-csms --listen 127.0.0.1:9000 --no-tui --script checks/manual --var station=CP-1 \
  --on-manual-action 'kirby-ocpp ctl --url http://127.0.0.1:9200 step "$KIRBY_CSMS_ACTION_STATION" "$KIRBY_CSMS_ACTION_EXAMPLE"'
```

For a real station, write a small program that reads the JSON line or the variables and drives the station (or its test bench) for each `example` it supports; when it does not support one, exit with an error so the step fails at once.

```toml
[[steps]]
name = "card presented"
action = "manual_action"
station = "CP-1"
text = "Present card TAG1 at the reader."
call = "Authorize"
payload_contains = { idToken = { idToken = "TAG1" } }
example = { action = "authorize", id_token = "TAG1" }
```

### Schema checks

`check_schemas = true` at the top level checks the station against the OCPP JSON schemas of the script's `ocpp_version` (1.6 when the key is absent):

- The CALLRESULT of every `call` and `sign_certificate` step is validated against the response schema of its action. A CALLERROR is not checked, and neither is the answer to an action the version does not have (a script may send one on purpose).
- Every CALL the server receives while the script runs, of any action and also between steps, is validated against the request schema. An action the version does not have is a violation too.
- A violation fails the step that is running, at once (one seen between steps fails the next step that runs). The reason names the action, the station and the schema errors; the report's `expected` describes the schema and `actual` holds the payload (secrets redacted, cut to about 200 characters).
- Only stations that negotiated the script's version are checked. A `call` to a station that negotiated another version fails with a reason that names both versions: set `ocpp_version` to the version the station speaks.
- The server itself answers an invalid CALL with a CALLERROR unless `--validate-inbound false` is set (see [configuration.md](configuration.md)); `check_schemas` is what makes the script fail because of it.

```toml
name = "answers are valid"
ocpp_version = "2.0.1"
check_schemas = true

[[steps]]
action = "wait_station"
station = "CP-1"
booted = true

[[steps]]
action = "call"
station = "CP-1"
call = "GetVariables"
payload = { getVariableData = [{ component = { name = "OCPPCommCtrlr" }, variable = { name = "HeartbeatInterval" } }] }
```

### Cleanup steps

`[[cleanup]]` takes the same steps as `[[steps]]` and runs after the main steps whether they passed or failed, to put the station and the server back the way the script found them (configuration, availability, response rules).

- Cleanup steps run within what is left of `--timeout`, and get at least 10 seconds even when the main steps used it all up (a main step that ran into `--timeout` still gets its cleanup). The cleanup step running when that time is over fails with `the cleanup time was reached` and the rest are skipped.
- Every cleanup step runs, also after an earlier cleanup step failed. A failing cleanup step fails the script.
- A cleanup step that uses a variable that was never set (for example one a skipped main step would have captured) is skipped, and so is one whose `after` step did not run.
- Reports list cleanup steps after the main steps, named `cleanup: <name>` (`cleanup: call CP-1 ChangeAvailability` without a `name`); the report and JUnit shapes do not change.
- An interrupted run (SIGINT or SIGTERM) stops at once and runs no cleanup.

```toml
[[cleanup]]
name = "EVSE operative again"
action = "call"
station = "CP-1"
call = "ChangeAvailability"
payload = { operationalStatus = "Operative", evse = { id = 1 } }
expect_payload = { status = "Accepted" }

[[cleanup]]
name = "EVSE reported available"
action = "wait_call"
station = "CP-1"
call = ["StatusNotification", "NotifyEvent"]
after = "EVSE operative again"
timeout_ms = 30000
```

### Script variables, capture and payload checks

Scripts have the same variables as [emulator scenarios](#variables), with these differences: only the variables you define exist (no `${station_id}` or `${index}`: a script talks to many stations), and `capture` also feeds later steps.

- `[vars]` at the top level declares variables (strings, numbers, booleans). `kirby-csms --script FILE --var NAME=VALUE` (repeatable, needs `--script`; a bad name is a usage error, exit 2) overrides or adds one; `true`/`false`/numbers keep their type, except for a variable whose `[vars]` default is a string: it stays text as written, so `--var aligned_interval=1` sends `"1"` where OCPP wants a string such as `attributeValue`.
- `${name}` is replaced when the step runs, in `station`, `expect_status`, the `text` of `manual_action` and the JSON of `payload`, `payload_contains`, `expect_payload`, `example` and the payloads of `respond` and `inject_fault` (object keys are not substituted). A string that is exactly `"${name}"` keeps the variable's JSON type; `$${` is a literal `${`.
- Action names (`call`, also in `wait_call`, `expect_no_call`, `manual_action`, `respond`, `clear_respond`, `inject_fault`), `after` and typed fields (`ms`, `times`, `count`, `booted`, `timeout_ms`, `expect_error`) are not substituted; `within_ms` and `offset_s` also accept a whole variable such as `"${delay}"`. An unknown variable fails that step with a reason naming it (a cleanup step is skipped instead).
- One substitution may produce at most about 1 MiB, and CSMS values in failure reasons are cut to about 200 characters.
- `capture = { name = "/json/pointer" }` on `call` stores a value of the CALLRESULT payload, on `wait_call` and `manual_action` a value of the matched CALL payload (the payload is then kept even without `payload_contains`). The empty pointer `""` captures the whole payload. A missing pointer fails the step. Names and pointers are checked when the script loads.
- `expect_payload = { ... }` on `call`: the CALLRESULT payload must contain this JSON, with the same subset rule and [match operators](#match-operators) as `payload_contains` (objects by key, arrays element by element and equal length, anything else equal). It works together with `expect_status`; the order of checks is status, payload, capture.

```toml
name = "echo the tag"

[vars]
interval = "60"

[[steps]]
action = "wait_station"
station = "CP-1"
booted = true

[[steps]]
action = "wait_call"
call = "Authorize"
capture = { tag = "/idTag" }

[[steps]]
action = "call"
station = "CP-1"
call = "DataTransfer"
payload = { vendorId = "acme", data = "tag-${tag}" }
expect_payload = { status = "UnknownVendorId" }

[[steps]]
action = "call"
station = "CP-1"
call = "ChangeConfiguration"
payload = { key = "HeartbeatInterval", value = "${interval}" }
expect_status = "Accepted"
capture = { result = "/status" }
```

## Station checks

Use `conformance/station/v201/` to test a station's firmware. The separate `conformance/v201/` set [tests the emulator](#ocpp-201-conformance-family). A station check is a [CSMS script](#csms-scripts). `kirby-csms` sends commands to the station, answers its requests with [default replies](csms.md#default-replies) or scripted responses and checks the messages on the wire. First [install both tools](../README.md#install). With Node.js 18 or newer, run `npm install -g kirby-ocpp kirby-csms`. Run the checks from the repository root. Download the source archive for the matching tag from [Releases](https://github.com/archhaze24/kirby-ocpp/releases) and unpack it first. For example, `kirby-csms --version` showing `X.Y.Z` needs the source for `vX.Y.Z`. For a development build, use the same checkout that built the binaries.

| Directory | Protocol, tags | Checks |
| --- | --- | --- |
| `conformance/station/v16/` | OCPP 1.6J, `station-check`, `ocpp1.6` | [Checks by topic](OCPP_1.6J_CONFORMANCE.md#station-checks), such as `station-get-configuration` |
| `conformance/station/v201/` | OCPP 2.0.1, `station-check`, `ocpp2.0.1` | Test cases of OCPP 2.0.1 Edition 4 Part 6 ([which ones](station-coverage.md)) |
| `conformance/station/v21/` | OCPP 2.1, `station-check`, `ocpp2.1` | The 2.0.1 checks with `ocpp_version = "2.1"`, plus cases specific to OCPP 2.1 Edition 2 Part 6, including payment, transaction limits and smart charging |
| `conformance/station/v16/manual/`, `v201/manual/`, `v21/manual/` | as above, plus `manual` | Test cases that need a person at the station to present an idToken or connect and disconnect an EV ([Checks that need a person](#checks-that-need-a-person)) |

- For 2.x, the file name and the script `name` are the Part 6 test case id (`TC_B_06_CS`); `description` is the test case title.
- Every check sets `check_schemas = true`: each answer and each CALL of the station while the check runs must be valid against the OCPP schemas ([Schema checks](#schema-checks)).
- A check that passes shows that the station answered as the test case expects in that run. Passing the checks is not an OCPP certification and does not replace the certification test tool: some validations need an EV, a person at the station or a server setup that a script does not have. Where a check leaves part of its test case out or reads it differently, its header comment says so, and the conformance pages list the differences ([2.0.1](OCPP_2.0.1_CONFORMANCE.md#station-checks), [2.1](OCPP_2.1_CONFORMANCE.md#station-checks)).

### Run the station checks

For a quick 1.6J check, run this command and connect the station to `ws://127.0.0.1:9000/ocpp/CP-1` on the same host. If it appends the station ID itself, enter `ws://127.0.0.1:9000/ocpp` and `CP-1` separately. It reads a configuration key and checks how the station reports an unknown key.

```bash
kirby-csms --listen 127.0.0.1:9000 --no-tui --var station=CP-1 \
  --script conformance/station/v16/station-get-configuration.toml
```

For the full 1.6J set, read the [prerequisites](OCPP_1.6J_CONFORMANCE.md#station-checks) first. Use a test station. The checks include hard and soft resets.

For OCPP 2.0.1, start with the following command. It runs the automatic checks except the five [groups with special prerequisites](#check-prerequisites). For OCPP 2.1, replace `v201` with `v21`. The command does not descend into `manual/`, so it skips the payment and 300 s time limit checks.

```bash
kirby-csms --listen 0.0.0.0:9000 --no-tui --script conformance/station/v201 --var station=CP-1 \
  --skip-tag variant --timeout 300 --report station-checks.json --junit station-checks.xml
```

1. Connect to `ws://<host>:9000/ocpp/CP-1` using the host running `kirby-csms`. If the station appends its [ID](csms.md#connecting-stations), enter `ws://<host>:9000/ocpp` and `CP-1` separately. Choose OCPP 2.0.1 for `v201` or OCPP 2.1 for `v21`. A station that negotiated another version than the set fails the first check, with a reason that names both versions.
2. When `kirby-csms` prints `listening on`, start or restart the station. The server needs a BootNotification. Simply reconnecting a 2.x station may send none.
3. The checks run one after another, in file order, on the same station and in the same process. The run ends with `suite: N/N scripts passed` and exits like any [script suite](#script-suites): 0 when every check passed, 1 when one failed.

Each check starts with `wait_station` and `booted = true`. The first boot has 30 s by default. For a slower station, set `timeout_ms = 120000` in the first `[[steps]]` block of the first script you run, such as `TC_B_01_CS.toml`, to allow two minutes. The separate `--timeout` applies to the whole check, including later resets. A check that resets the station can wait up to 300 s for the next boot. Increase `--timeout` to cover both waits.

`--var station=<id>` names the station in every check. Every check declares its other variables in `[vars]`, with defaults that fit the default station of `kirby-ocpp`. The ones a real station most often needs:

| Variable | Default | Used by | Set it to |
| --- | --- | --- | --- |
| `station` | `CP-1` | every check | the id of the station under test |
| `evse_id`, `connector_id` | `1`, `1` | availability, reservation, unlock, trigger, report and smart charging checks | an EVSE and one of its connectors that the checks may use |
| `evse_count`, `unknown_evse_id` | `1`, `2` | `TC_B_56_CS`; `TC_K_14_CS`, `TC_K_47_CS` | the number of EVSEs of the station, and that number plus one |
| `unknown_connector_id` | `999` | `TC_F_10_CS` | a connector id that EVSE `evse_id` does not have |
| `id_token`, `id_token2`, `id_token_type`, `id_token_type2` | one token per check (`D01A0001`, `H03A0001`, ...), `ISO14443` | `TC_D_*`, `TC_H_*`, `TC_B_24_CS` | tokens and a token type that the station takes in its local list and its reservations; `id_token2` must differ from `id_token` |
| `list_version` | `7` | `TC_D_*` | the local list version the checks send (above 1); when you change it, also set `next_version` (default `8`, `TC_D_02_CS`, `TC_D_03_CS`, `TC_D_05_CS`) to one above it and `older_version` (default `6`, `TC_D_06_CS`) to one below it |
| `reservation_expiry` | `2099-01-01T00:00:00Z` | `TC_H_*`, `TC_B_24_CS` | an expiry date the station accepts |
| `connector_type` | `cType2` | `TC_H_15_CS` | the type of the connector at `evse_id` |
| `rate_unit`, `number_phases`, `limit_6`, `limit_10` and the other `limit_N` | `A`, `1`, `6.0`, `10.0`, ... | `TC_K_*` | the charging rate unit the station takes and the number of phases it charges with; with `W`, each `limit_N` to N A times 230 V per phase (`1380.0` for `limit_6` on one phase) |
| `hash_algorithm` and the `*_issuer_name_hash`, `*_issuer_key_hash` and `*_serial_number` variables | `SHA256` and the hash data of the test certificates in lower-case hex | `TC_M_*` | the algorithm and the form in which the station reports hash data |
| `csms_root_certificate`, `manufacturer_root_certificate`, `v2g_root_certificate`, `mo_root_certificate` | self-signed test certificates (PEM) | `TC_M_*` | a CSMS root signed by the station's installed root when `SecurityCtrlr.AdditionalRootCertificateCheck` is true (set its hash variables to match) |
| `aligned_interval` | `10` | `TC_J_01_CS`; `TC_J_02_CS`, `TC_J_06_CS` (`manual/`) | the clock-aligned interval the check sets, in seconds; above 20 s, raise the `timeout_ms` of its waits (60 s each) in a copy of the file |
| `aligned_window_ms` | `15000` | `TC_J_06_CS` (`manual/`) | how long no clock-aligned value may come during the transaction, in milliseconds: longer than `aligned_interval` (the default adds 5 s) |
| `unknown_transaction_id` | a fixed id | `TC_E_28_CS` | a fresh random value when the station could know the default |
| `csms_url`, `security_profile`, `ocpp_interface`, `message_timeout` | `ws://127.0.0.1:9000/ocpp`, `1`, `Wired0`, `30` | `TC_B_43_CS` | values the station takes in a connection profile (the check sends it for a slot the station must refuse) |
| `id_token`, `id_token2`, `other_id_token`, `master_pass_id_token`; `invalid_id_token`, `blocked_id_token`, `expired_id_token` | one token per check (`E01A0001`, ...); `INVALIDAUTH`, `BADTAG`, `EXPIREDAUTH` | the checks in `manual/` | the IDs the station sends for your cards. For example, give `kirby-csms` `--var blocked_id_token=04AB09CD` for that card. The 2.x checks set the rejection status for the next `Authorize`. Set `--var id_token_type=ISO14443` for an ISO 14443 card |
| `ev_connection_timeout` | `5` | `TC_F_04_CS`; `TC_C_100_CS`, `TC_E_05_CS`, `TC_E_27_CS`, `TC_E_39_CS` (`manual/`) | the `TxCtrlr.EVConnectionTimeOut` the check sets, in seconds |
| `aligned_tx_ended_interval`, `sampled_tx_ended_interval`, `sampled_interval` | `1`, `1`, `2` | `TC_J_03_CS`, `TC_J_10_CS`, `TC_J_09_CS` (`manual/`), `TC_E_100_CS`, `TC_E_104_CS` (2.1, `manual/`) | the meter value intervals the checks set, in seconds |
| `retry_window_ms` | `35000` | `TC_E_41_CS`, `TC_E_42_CS` (`manual/`) | how long no further transmission of the retried message may come, in milliseconds: at least the station's `OCPPCommCtrlr.MessageTimeout` plus the attempt interval of 1 s |

A `--var` is set in every check of the run; a check that does not use it prints a `warning:` line and runs on. The ids that checks make up (`profile_id`, `request_id`, `reservation_id`, ...) mostly differ between checks and rarely need a value of their own.

### Select checks

The selection flags of [script suites](#script-suites) work on the test case ids, so the block letter selects a Part 6 block:

```bash
kirby-csms --listen 0.0.0.0:9000 --no-tui --var station=CP-1 --script conformance/station/v201 --skip-tag variant --filter 'TC_B_*'
kirby-csms --listen 0.0.0.0:9000 --no-tui --var station=CP-1 --script conformance/station/v201 \
  --skip TC_M_03_CS --skip TC_M_04_CS --skip TC_M_14_CS --skip TC_M_16_CS   # a station without ISO 15118
kirby-csms --listen 0.0.0.0:9000 --no-tui --var station=CP-1 --script conformance/station/v201/TC_B_06_CS.toml
```

- `--filter` and `--skip` take globs over the test case id (`*` and `?`) and repeat. A single file without a suite flag runs on its own and writes a single script report.
- Every check carries `station-check` and a protocol tag (`ocpp1.6`, `ocpp2.0.1` or `ocpp2.1`), so `--tag station-check` picks them out of a run that also names your own scripts (`--script conformance/station/v201 --script my-checks/`).
- `--fail-fast` stops after the first failed check and reports the rest as SKIP.

### Check prerequisites

On real hardware, choose checks by the last column and the prerequisites in each file. For example, run `--tag detachable-cable` on a station with a socket. For a mix of capabilities, select individual cases with `--filter`. The `basic` tag groups checks that expect a missing capability. It describes an emulator configuration. In both 2.x sets `--skip-tag variant` excludes all five groups below, which suits the default emulator. The command does not detect the capabilities of a station. To run one group with the emulator, start `kirby-ocpp` with `--no-persist` and the listed options, then select that tag on `kirby-csms`. Include both the edition directory and its `manual/` directory when selecting checks in both.

| Tag | Extra `kirby-ocpp` options | What the check needs |
| --- | --- | --- |
| `detachable-cable` | `--detachable-cable` | A socket and a plug lock. `TC_G_20_CS` needs a plug that fails to lock. |
| `evse-reset` | `--evse-reset` | Reset a single EVSE while the station stays online. |
| `basic` | `--station-profile basic` | Depending on the case, no SummaryInventory, Problem filter or SignCombinedCertificate trigger, EVSE-specific reservations only, or schedules in amperes only. |
| `multi-evse` | `--connectors 2` | Two EVSEs on the same station. |
| `iso15118` | `--ev-battery-wh 60000 --ev-iso15118 2` | An EV that communicates over ISO 15118. |

These tags select other groups on a default station. Set `--timeout` on `kirby-csms` long enough for the check.

- `offline` uses [a connection loss](#testing-a-connection-loss). The server must see the station reconnect. `replay_window_ms` defaults to 5000 where the check waits for queued messages.
- `reservation-expiry` uses a 60 s reservation and checks the first 55 s for early expiry. Allow 90 s.
- `time-limit` on 2.1 lowers a 3600 s limit to 300 s and checks the first 298 s for an early stop. Allow 360 s.
- `payment` on 2.1 needs test tokens and a payment terminal in test mode or a QR flow. For the cost checks, start without tariffs. The scripts install and clear their test tariff. Allow 180 s. These checks cover OCPP messages. They cannot verify a bank transfer, printed receipt or displayed QR code.


Each check includes a comment that says what it needs from the station and how it sets up its test case. Read it before running the check, and again when the check fails:

- What the station must support or be doing, such as "Needs a station without a transaction" or "For a station that supports security profile 2 or 3". A check whose prerequisite the station does not meet fails; leave it out with `--skip`.
- How the check reaches the preparations of the test case (Configuration State, Memory State, Reusable State), for example the Reusable State Booted with a `Reset` instead of a power cycle, and which preparation it leaves out.
- Which variables must match the station.

### What a check changes on the station

The checks send real commands: `Reset`, `SetVariables`, `ChangeAvailability`, `SendLocalList`, `ReserveNow`, `SetChargingProfile`, `InstallCertificate`, `SetNetworkProfile` and more. Run them against a station in a test setup, not one in service.

- Read the script's [cleanup steps](#cleanup-steps) before a run. Where possible they restore saved variables, make connectors operative, cancel reservations and clear test profiles, certificates and tariffs. A failed cleanup step fails the check. Check the station before reusing it.
- Cleanup cannot restore the local authorization list. For example, `TC_D_01_CS` to `TC_D_08_CS`, and `TC_C_27_CS` to `TC_C_31_CS`, `TC_C_40_CS` and `TC_C_43_CS` in `manual/`, replace the list and leave the station with an empty list of version `list_version`. The entries and the version the station held before are gone.
- Many checks in `manual/` clear the authorization cache (`ClearCache`) first, so that the station asks for the idToken with an `Authorize`; the cached entries are gone after the run. Check any remaining transaction and disconnect the EV before running the next check.
- Stopping the run (SIGINT, SIGTERM) runs no cleanup: the station keeps what the running check changed.
- On the server side, each check ends by removing the response rules and faults it set, so the next check starts from the server's own answers.

### The central system the checks assume

The checks rely on the [default replies](csms.md#default-replies) of `kirby-csms`: BootNotification `Accepted`, the documented answers to the other station messages and a CALLERROR for an invalid CALL ([`--validate-inbound`](csms.md#validation-and-unknown-actions) on). The `inject_fault` step changes the reply for a fixed number of calls. For example, `TC_C_06_CS` returns `Blocked` for the next `Authorize` with `kind = "result"`. `TC_E_41_CS` uses `silence` to leave a `TransactionEvent` unanswered and `TC_E_50_CS` uses `call_error` to send a CALLERROR. Start `kirby-csms` for the checks without a configuration file whose `[[rule]]` entries change these answers.

### Station check reports

In `station-checks.json`, find the failed check in `scenarios` and read the first failed step in its `report.steps`. For a single script, read `steps` at the top level. A failure while waiting for the initial boot points to the connection, version or startup time. For a later mismatch, compare the expected and actual messages with the prerequisites. A name starting with `cleanup:` means the script failed while restoring the test setup.

- On stdout every check prints `script TC_B_06_CS`, one line per step (`PASS  3 OfflineThreshold set to 300 (1 ms)`, cleanup steps as `cleanup: <name>`) and `PASSED` or `FAILED`; the run ends with the `suite:` line. `kirby-csms` also prints every frame it exchanges with the station; `--log-file` keeps them in a file as JSON lines.
- `--report` writes the suite summary: one entry per check under `scenarios`, each with its script report under `report` (`source` is the check file, `station` the station id). A failed step carries `expected` and `actual`: the answer of the station, or the newest CALL of the awaited action that did not match, with secrets redacted.
- `--junit` writes one `<testsuite>` per check, named after the test case id, with one test case per step and the class name `ocpp2.0.1.TC_B_06_CS` (`ocpp2.1.` for 2.1 and `ocpp1.6.` for 1.6J).
- `--summary-md` and `--github-annotations` are for CI, see [Station checks in CI](ci.md#station-checks).

The report and JUnit shapes are those of every script suite: [Reports](#reports).

### Checks that need a person

The checks in `conformance/station/v16/`, `v201/` and `v21/` run without anyone at the station. Where such a test case goes on with an authorization or a transaction that needs a person and an EV (`TC_H_08_CS`, for example), the check stops before that part and its header says so.

The checks in `manual/` follow test cases that need someone at the station to present an idToken, connect or disconnect the EV (or an EV simulator), or let the EV pause charging. Each [`manual_action`](#manual-actions) prints what to do. It waits up to five minutes for a message from the station or for you to press Enter when the prompt asks for confirmation.

```text
ACTION TC_E_01_CS [CP-1]: Connect the EV to EVSE 1, connector 1. Waiting up to 300 s for StatusNotification or NotifyEvent.
```

Run them with the person at the station, for example block C:

```bash
kirby-csms --listen 0.0.0.0:9000 --no-tui --script conformance/station/v201/manual --var station=CP-1 \
  --filter 'TC_C_*' --timeout 300 --report station-manual.json
```

- A directory does not include its subdirectories: `--script conformance/station/v201 --script conformance/station/v201/manual` runs both sets in one process.
- The `--timeout` of a check does not run down while a prompt waits for the person. `TC_E_41_CS` and `TC_E_42_CS` wait for the station to send a TransactionEvent again after its MessageTimeout, so they need a `--timeout` of at least 120 s.
- After a failed step the script still runs its cleanup. Check the report before reusing a test station. A failed stop or an unanswered prompt can leave a transaction open.
- Each prompt gives an `example` step for `kirby-ocpp`, such as `present_token`, `plug` or `ev_ready`. A station or test bench that a program can drive can act on the prompts through [`--on-manual-action`](#manual-actions) instead of a person.

### Station check coverage

[Station check coverage](station-coverage.md) lists the 578 charging-station test cases of OCPP 2.1 Edition 2 Part 6 (424 of them are also in OCPP 2.0.1 Edition 4), with the requirement ids of each and the check for each edition. A case without a check shows "Not checked yet", or "Not checked" with the reason from `conformance/station/coverage.toml`:

- it needs the server set up for Basic Authentication or TLS, or a change of security profile;
- it needs an EV that communicates with the station over ISO 15118.

### Try the checks against kirby-ocpp

Start with the checks for the default station. Run this in one terminal.

```bash
kirby-csms --listen 127.0.0.1:9000 --no-tui --script conformance/station/v201 --var station=CP-1 \
  --skip-tag variant --junit station-checks.xml --report station-checks.json
```

In a second one, once the first prints `listening on`:

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --protocol ocpp2.0.1 --no-tui --no-persist
```

`kirby-csms` exits after the last check; stop the station with Ctrl+C. `--no-persist` starts the station from its defaults instead of a state file that earlier runs changed. For the 2.1 set, use `conformance/station/v21` and `--protocol ocpp2.1`. `--var aligned_interval=1` shortens `TC_J_01_CS`.

The checks in `manual/` run against the emulator too: start `kirby-ocpp` with `--api-listen 127.0.0.1:9200` and let [`ctl step`](configuration.md#kirby-ocpp-ctl) carry out the `example` of each prompt:

```bash
kirby-csms --listen 127.0.0.1:9000 --no-tui --script conformance/station/v201/manual --var station=CP-1 \
  --skip-tag variant --timeout 360 \
  --on-manual-action 'kirby-ocpp ctl --url http://127.0.0.1:9200 step "$KIRBY_CSMS_ACTION_STATION" "$KIRBY_CSMS_ACTION_EXAMPLE"'
```

`--var aligned_interval=1 --var aligned_window_ms=3000` shortens `TC_J_02_CS` and `TC_J_06_CS`.

## Reports

Both runners produce the same report structure, so tools can read either. Every JSON report carries version metadata and a `status` string, so a consumer can check the format before reading the rest.

### JSON (`--report`)

`--report PATH` writes pretty-printed JSON. Durations are in milliseconds, `index` is 0-based. With `--json` the same object is printed on stdout as one line with an extra `"type": "report"`.

```json
{
  "schema": 1,
  "ocpp_version": "1.6",
  "tool_version": "0.9.0",
  "station": "CP-001",
  "source": "builtin:charge-session",
  "started_at": "2026-11-06T12:00:00.123Z",
  "scenario": "charge-session",
  "status": "failed",
  "passed": false,
  "cancelled": false,
  "steps": [
    { "index": 0, "name": "boot", "label": "boot", "action": "boot", "status": "passed", "duration_ms": 12 },
    {
      "index": 1, "name": "heartbeat", "label": "heartbeat",
      "action": "heartbeat", "status": "failed",
      "reason": "heartbeat: response {\"currentTime\":\"2026-11-06T12:00:00Z\"} does not contain {\"currentTime\":\"x\"}",
      "duration_ms": 31,
      "params": { "expect": { "payload": { "currentTime": "x" } } },
      "expected": { "currentTime": "x" },
      "actual": "{\"currentTime\":\"2026-11-06T12:00:00Z\"}"
    },
    { "index": 2, "name": "plug", "label": "plug c1", "action": "plug", "status": "skipped", "duration_ms": 0 }
  ],
  "duration_ms": 52
}
```

| Field | Level | Meaning |
| --- | --- | --- |
| `schema` | run, suite, fleet, station entry | Report format version, currently `1` |
| `ocpp_version` | run, suite, suite scenario, fleet, station entry | Protocol of the station that ran it: `"1.6"`, `"2.0.1"` for an OCPP 2.0.1 station or `"2.1"` for an OCPP 2.1 station |
| `tool_version` | run, suite, fleet, station entry | Version of the tool that wrote the report |
| `station` | run, suite scenario, fleet entry, CSMS script | Station id. In a CSMS script report only when every step that ran and names a station named the same one; absent otherwise |
| `source` | run, suite scenario, fleet, station entry | Scenario file path or `builtin:NAME`; for a CSMS script, its file path |
| `started_at` | run, suite, suite scenario, fleet, station entry | RFC 3339 UTC start time |
| `status` | every level | `passed`, `failed`, `error` (the run produced no report) or `skipped`. The older booleans (`passed`, `cancelled`) stay. A step's `status` is `passed`, `failed` or `skipped` |
| `cancelled` | run | `true` when the run was stopped (timeout or signal) |
| `counts` | suite, fleet | `{ "passed": n, "failed": n, "error": n, "skipped": n }` |
| `load` | fleet, fleet station entry | Load statistics of the fleet or the station, see [Load statistics](#load-statistics) |
| `label` | step | Stable name of the step: the explicit `name`, else the action plus its main parameters (`expect_call Heartbeat out`, `wait_for tx_active c1`, `start_tx c1 TAG`), with the iteration path appended in loops |
| `action` | step | The step's action |
| `params` | failed step | The step's resolved parameters. Secrets are redacted like frames: the value of a `ChangeConfiguration` for `AuthorizationKey` is `***`. The same applies to `expected`, `actual` and the failure reason, for `expect.payload`, `expect_payload` and `match` too, and to the JUnit failure text |
| `expected`, `actual` | failed assertion | What an `expect`, `expect_call`, `expect_status` or `expect_payload` check wanted and what it saw (`actual` is clipped to about 200 characters). Absent when the runner has nothing to compare; for example a `wait_for` timeout has `expected` (the condition) only |

**Levels.** Every report level carries `started_at`, `duration_ms`, `status` and `ocpp_version`. The single run, each suite entry, the fleet report and each station entry also carry `scenario` and `source` (the suite report itself covers many scenarios, so it has neither), plus `station` where one applies. A suite entry keeps `name` as an alias of `scenario`. `ocpp_version` is taken from the run's own report. Entries that never started (`skipped`) have no `started_at`; an entry with `status` `error` has an `error` text instead of a `report`.

- **Suite report:** adds `type: "suite_report"`, `counts`, the name lists below, `retries`, `flaky_names` and `scenarios` (one entry per scenario with `name`, `scenario`, `status`, `ocpp_version`, `source`, `station`, `started_at`, `duration_ms`, `attempts`, `flaky`, `attempt_results` and `report`; see [Retries](#retries-and-flaky-scenarios)).
- **Fleet report:** adds `type: "fleet_report"`, `counts`, the name lists below and `stations` (one entry per station with `station`, `schema`, `ocpp_version`, `tool_version`, `scenario`, `source`, `started_at`, `duration_ms`, `status`, `passed`, and `error` when it never booted). Its own `scenario`, `source`, `started_at` and `duration_ms` describe the whole run. For a station that never booted, `started_at` is the fleet start and `duration_ms` the fleet duration.

`counts` always matches the entries: `passed`, `failed` (scenarios or stations that ran and failed), `error` (never booted, or cut short) and `skipped` (not started). The name lists:

| Field | Contents |
| --- | --- |
| `failed` | Names or station ids with status `failed` or `error`, so `failed.length == counts.failed + counts.error` |
| `failed_names` | Only status `failed`; its length is `counts.failed` |
| `error_names` | Only status `error`; its length is `counts.error` |
| `skipped` | Suite only: names with status `skipped`; its length is `counts.skipped` |
| `flaky_names` | Suite only: names with status `passed` that failed at least once before (`--retries`); empty without retries. They are also in `counts.passed` |

**Text form.** Without `--json` the report is printed as text (`kirby-csms` prints `script <name>` as the first line, `kirby-ocpp` `scenario <name>`):

```text
script smoke
  PASS  1 respond DataTransfer (0 ms)
  PASS  2 wait_station CP-1 (412 ms)
  FAIL  3 wait_call StartTransaction (20001 ms): no matching StartTransaction CALL within 20000 ms
  SKIP  4 heartbeat interval accepted (0 ms)
FAILED in 20413 ms
```

### JUnit XML (`--junit`)

One `<testsuite>` per run (a fleet run has one per station, named `scenario [CP-1]`), one `<testcase>` per step. A failed step has a `<failure>`, a skipped one `<skipped/>`. A run that never produced a report (the station could not connect or boot) is a suite with one `setup` test case holding an `<error>`.

- `name` of a test case is the step's stable `label`, never its position. Names are unique within a suite: a repeated label gets ` #2`, ` #3` (a number already taken by an explicit label is skipped), and steps in loops already carry their ` [n]` suffix.
- The 1-based position is a `<property name="index">` of the test case, next to `action`.
- `classname` is `ocpp1.6.<suite name>`, so a fleet run gives `ocpp1.6.scenario [CP-1]`. A run on an OCPP 2.0.1 station gives `ocpp2.0.1.<suite name>` and the `ocpp_version` property `2.0.1`, on an OCPP 2.1 station `ocpp2.1.<suite name>` and `2.1`, also for a `setup` case. It is a grouping label, not a structure to parse: names may contain `.` and `]`, and control characters are replaced by spaces.
- Each `<testsuite>` has `<properties>` `ocpp_version`, `station` (when known), `tool_version` and `source` (when known). A suite run with `--retries` above 0 adds `attempts` and, for a flaky pass, `flaky`; see [Retries](#retries-and-flaky-scenarios) for the `<flakyFailure>` and `<rerunFailure>` elements.
- The text of a `<failure>` holds the reason, then `action:`, `params:`, `expected:` and `actual:` lines where the report has them (params and expected are clipped).
- Text from a station (CALLERROR descriptions) can end up in step names and reasons; it is sanitized for the terminal and escaped for XML.

```xml
<?xml version="1.0" encoding="UTF-8"?>
<testsuites tests="4" failures="1" errors="0" skipped="1" time="20.413">
  <testsuite name="smoke" tests="4" failures="1" errors="0" skipped="1" time="20.413">
    <properties>
      <property name="ocpp_version" value="1.6"/>
      <property name="tool_version" value="0.9.0"/>
      <property name="source" value="smoke.toml"/>
    </properties>
    <testcase classname="ocpp1.6.smoke" name="respond DataTransfer" time="0.000">
      <properties>
        <property name="index" value="1"/>
        <property name="action" value="respond"/>
      </properties>
    </testcase>
    <testcase classname="ocpp1.6.smoke" name="wait_call StartTransaction" time="20.001">
      <properties>
        <property name="index" value="3"/>
        <property name="action" value="wait_call"/>
      </properties>
      <failure message="no matching StartTransaction CALL within 20000 ms" type="StepFailed">no matching StartTransaction CALL within 20000 ms
action: wait_call
params: {"call":"StartTransaction","timeout_ms":20000}</failure>
    </testcase>
  </testsuite>
</testsuites>
```

Setup error:

```xml
<testcase classname="ocpp1.6.charge-session" name="setup" time="0.000">
  <error message="timed out waiting for the central system to accept the BootNotification" type="SetupError">...</error>
</testcase>
```

## Contracts and compatibility

These are public contracts and follow Semantic Versioning:

- The scenario and script file format. New optional keys and actions are minor changes. Removing or renaming a key, or changing what a valid file means, is a major change. The `schema` key names the format version; a build refuses a schema it does not know instead of guessing.
- The JSON report. Fields are added in minor releases and never renamed or removed within one `schema`. Consumers must ignore fields they do not know. A breaking change increments `schema`.
- The JUnit layout (suite and case names, properties) is part of the report contract. Test case names are stable labels so that CI history can follow a test across runs.
- The `reply` step: its keys (`call`, `result`, `error`, `times`, `delay_ms`, `must_fire`) and the rules in [reply](#reply). Version-neutral by design: an OCPP 2.x build keeps the keys and takes the action names and payloads of its protocol.
- The `manual_action` step: its keys (`text`, `call`, `match`, `example`, `timeout_ms`), its place in the `expect_call` order and the `manual_action` JSON line (`type`, `schema`, `scenario`, `station`, `step`, `text`, `call`, `example`, `timeout_ms`; fields are added, never renamed or removed), which is also the stdin of `--on-manual-action`, and that command's `KIRBY_OCPP_ACTION_*` variables (added, never renamed or removed). Version-neutral like `reply`.
- The `wait_boot` header key of emulator scenarios and its values `accepted` and `answered`.
- The CSMS checks: scenario names (the Part 6 test case ids, `csms-<topic>` for 1.6), the tags `csms-check`, `manual` and `registration`, and the layout of `conformance/csms/` (one directory per protocol with `manual/` and `registration/` inside).
- The conformance family: scenario names (`conformance-<topic>`), the tag `conformance`, the `kirby-ocpp.conformance` handshake and the station id `CP-CONF`. Scenarios and script sections are added in minor releases; a scenario is not renamed within a major version.
- Flag names. A flag is not renamed within a major version. `--protocol` selects the OCPP version and keeps that meaning; `--ocpp-version` and `--format` are reserved for future use, so `suite` selects GitHub output with the plain switch `--github-annotations`.

## Related pages

- [emulator.md](emulator.md): the emulator, fleet mode, response rules, TUI.
- [emulator-api.md](emulator-api.md): run single steps through the HTTP API, `kirby-ocpp ctl` and MCP.
- [configuration.md](configuration.md): flags and environment variables of both binaries, exit codes.
- [ci.md](ci.md): CI workflows built on `suite` and scripts.
- [security.md](security.md): security profiles and certificates (for `request_certificate` and `security_event`).
- [architecture.md](architecture.md): scenario runner and script engine in the code.
