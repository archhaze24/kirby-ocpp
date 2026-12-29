# Run kirby-ocpp and kirby-csms in CI

Use `kirby-ocpp` and `kirby-csms` as test runners in a pipeline: the exit code gates the job, JUnit XML feeds the test report, and the JSON report keeps the evidence. This page has ready workflows for GitHub Actions and GitLab CI, the exit-code and timeout rules, and a guide to reading failures.

Contents: [Overview](#overview) · [GitHub Actions](#github-actions) · [Check your own central system](#check-your-own-central-system) · [Station checks](#station-checks) · [Conformance job](#conformance-job) · [GitLab CI](#gitlab-ci) · [Exit codes and timeouts](#exit-codes-and-timeouts) · [Reports](#reports) · [Read a failure](#read-a-failure) · [Avoid flaky runs](#avoid-flaky-runs) · [Related pages](#related-pages)

## Overview

| You test | Run | Start here |
| --- | --- | --- |
| A central system (CSMS) | `kirby-ocpp suite` (or `run`) against it | [GitHub Actions](#github-actions), [Check your own central system](#check-your-own-central-system) |
| Charge point firmware | `kirby-csms --script` and let the firmware connect | [Script the central system](cookbook.md#script-the-central-system), [Station checks](#station-checks) |

The workflows below use `kirby-csms` as the system under test, so they run as they are. To test your own CSMS, replace the "Start the central system" step with the start of yours and point `--url` at it. A CSMS on a network host needs no start step: put its URL in `--url` and add `--id`, the `--tls-*` flags or Basic Auth credentials in the URL as needed ([Security](security.md)).

Install with `npm install -g kirby-ocpp kirby-csms`, `cargo install kirby-ocpp kirby-csms` or a release archive ([all channels](distribution.md)).

## GitHub Actions

```yaml
name: ocpp

on: [push, pull_request]

permissions:
  contents: read
  checks: write          # lets the report action create a check run

jobs:
  scenarios:
    runs-on: ubuntu-latest
    timeout-minutes: 15
    steps:
      - uses: actions/checkout@v7

      - uses: actions/setup-node@v7
        with:
          node-version: 22

      - name: Install kirby-ocpp and kirby-csms
        run: npm install -g kirby-ocpp kirby-csms

      - name: Start the central system
        run: |
          kirby-csms --listen 127.0.0.1:9000 --no-tui --log-file csms.jsonl > csms.log 2>&1 &
          echo $! > csms.pid
          for _ in $(seq 50); do
            grep -q '^listening on' csms.log && exit 0
            sleep 0.2
          done
          cat csms.log
          exit 1

      - name: Run the scenarios
        run: |
          kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 \
            suite --all-builtins \
            --timeout 30 --retries 1 --jobs 4 --github-annotations \
            --junit junit.xml --report suite.json

      - name: Stop the central system
        if: always()
        run: kill "$(cat csms.pid)" || true

      - name: Publish the test report
        if: always()
        uses: mikepenz/action-junit-report@v6
        with:
          report_paths: junit.xml

      - name: Upload reports
        if: always()
        uses: actions/upload-artifact@v7
        with:
          name: ocpp-reports
          path: |
            junit.xml
            suite.json
            csms.log
            csms.jsonl
```

What the workflow relies on:

| Piece | Effect |
| --- | --- |
| `grep -q '^listening on'` | The CSMS prints `listening on ws://127.0.0.1:9000` once it accepts connections; the loop waits for that line instead of sleeping. With `--listen 127.0.0.1:0` the line shows the real port |
| `suite --all-builtins` | Every built-in except `finish-session`. Add your own scenarios by naming files or a directory (`suite --all-builtins scenarios/` reads every `*.toml` directly inside) |
| `--retries 1` | Runs a failed scenario once more on a fresh station; a pass after a failure is reported as flaky and exits 0 |
| `--jobs 4` | Runs four scenarios at a time; each station gets its own id: `CP-1`, `CP-1-2`, `CP-1-3`, `CP-1-4` |
| `--github-annotations` | One `::error` line per failed scenario, shown on the run page and, with `file=`, on the file |
| Job summary | Inside GitHub Actions the suite appends a Markdown table to `$GITHUB_STEP_SUMMARY`; `--summary-md PATH` writes the same table to a file |
| `if: always()` | A failed step fails the job; the steps with `if: always()` still publish what exists |

Exact rules of these options: [Suite runs](scenarios.md#suite-runs).

The report steps use `mikepenz/action-junit-report`; any reporter that reads JUnit XML works, for example `dorny/test-reporter` with `reporter: java-junit`. Pin the action versions you use.

### Select scenarios by tag

Give scenario files a top-level `tags` list and pick them per job:

```toml
name = "quick-login"
tags = ["smoke"]

[[steps]]
action = "heartbeat"
```

```bash
# pull requests: the smoke set only; nightly: everything except the slow ones
kirby-ocpp --url ws://127.0.0.1:9000/ocpp suite scenarios/ --tag smoke
kirby-ocpp --url ws://127.0.0.1:9000/ocpp suite scenarios/ --skip-tag slow --skip 'wip-*'
```

`--filter` and `--skip` take globs over the scenario name; `--tag` needs every given tag, `--skip-tag` drops a scenario on any. A selection that matches nothing exits 2, so a typo in a tag fails the job instead of passing with no tests.

## Check your own central system

The [CSMS checks](scenarios.md#csms-checks) test the answers of your central system in a single `suite` step, with no script. Pass the tokens your central system knows as variables:

```bash
kirby-ocpp --url "$CSMS_URL" --id CP-CHECK --protocol ocpp2.0.1 --no-tui \
  suite conformance/csms/v201 --skip-tag variant --var valid_token="$VALID_TOKEN" --var blocked_token="$BLOCKED_TOKEN" \
  --var expired_token="$EXPIRED_TOKEN" --var invalid_token="$INVALID_TOKEN" \
  --junit csms-checks.xml --github-annotations
```

- The command runs only the files directly in `conformance/csms/v201`. Use `v21` for an OCPP 2.1 station and `v16` for OCPP 1.6; the variables of each set are in [CSMS checks](scenarios.md#csms-checks).
- `manual/` waits for an operator at the central system. In CI, pass `--on-manual-action` with a command that makes the central system send each call through its API (it gets the call and an example payload); see [Unattended manual actions](scenarios.md#unattended-manual-actions):

```bash
kirby-ocpp --url "$CSMS_URL" --id CP-CHECK --protocol ocpp2.0.1 --no-tui \
  suite conformance/csms/v201/manual --skip-tag variant --var valid_token="$VALID_TOKEN" \
  --on-manual-action ./ci/send-to-csms.sh --junit csms-manual.xml --github-annotations
```
- `registration/` needs a central system set up to answer the first boot of the station `Pending`; run it in its own step with its own `--id`.

## Station checks

The [station checks](scenarios.md#station-checks) test a charging station against Part 6 charging-station test cases in one `kirby-csms` step. The job below runs them against `kirby-ocpp`, so it works as it is; for your station, replace the `kirby-ocpp` line with the start or restart of your station (or its test bench), pointed at `ws://<runner>:9000/ocpp/CP-1`:

```yaml
  station-checks:
    runs-on: ubuntu-latest
    timeout-minutes: 15
    env:
      KIRBY_VERSION: 0.10.0       # the release whose checks and binaries run
    steps:
      - uses: actions/checkout@v7
        with:
          repository: archhaze24/kirby-ocpp
          ref: v${{ env.KIRBY_VERSION }}
          sparse-checkout: conformance/station

      - uses: actions/setup-node@v7
        with:
          node-version: 22

      - name: Install kirby-ocpp and kirby-csms
        run: npm install -g kirby-ocpp@$KIRBY_VERSION kirby-csms@$KIRBY_VERSION

      - name: Run the station checks
        run: |
          kirby-csms --listen 127.0.0.1:9000 --no-tui --script conformance/station/v201 \
            --var station=CP-1 --skip-tag variant --timeout 300 --junit station-checks.xml --report station-checks.json \
            --summary-md station-checks.md --github-annotations > csms.log 2>&1 &
          CSMS=$!
          for _ in $(seq 50); do
            grep -q '^listening on' csms.log && break
            sleep 0.2
          done
          kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --protocol ocpp2.0.1 --no-tui --no-persist \
            > station.log 2>&1 &
          STATION=$!
          status=0
          wait $CSMS || status=$?
          kill $STATION || true
          grep '^::' csms.log || true       # the annotations, from the log to the step output
          grep '^suite:' csms.log || true
          exit $status

      - name: Publish the test report
        if: always()
        uses: mikepenz/action-junit-report@v6
        with:
          report_paths: station-checks.xml

      - uses: actions/upload-artifact@v7
        if: always()
        with:
          name: station-checks
          path: |
            station-checks.xml
            station-checks.json
            station-checks.md
            csms.log
            station.log
```

- Check out the tag of the release you install: the checks and the script engine that runs them change together.
- A real station has to reach the runner: use a self-hosted runner on the station's network and `--listen 0.0.0.0:9000`. Start or restart the station right after the `listening on` line: the first check needs a BootNotification that this `kirby-csms` received and waits 30 s for it. For a slower boot, [increase the first step's timeout](scenarios.md#run-the-station-checks) as well as `--timeout`.
- `--skip-tag variant` leaves out checks that need a [different station setup](scenarios.md#check-prerequisites). Run each group separately with its station options.
- `--timeout 300` leaves room for the checks that reset the station. Pick checks for the station with `--filter` and `--skip` ([Select checks](scenarios.md#select-checks)) and set the variables it needs with `--var` ([Run the station checks](scenarios.md#run-the-station-checks)).
- `kirby-csms` writes its output, frames included, to `csms.log`; the workflow commands of `--github-annotations` are among those lines, so the step prints them again to put them on the run page. The Markdown summary goes to the job summary by itself (`GITHUB_STEP_SUMMARY`) and to `--summary-md`.
- For OCPP 2.1, use `conformance/station/v21` and `--protocol ocpp2.1` on `kirby-ocpp`. For [1.6J](OCPP_1.6J_CONFORMANCE.md#station-checks), use `conformance/station/v16` and `--protocol ocpp1.6`.

Your own scripts can ask for an action at the station with [`manual_action`](scenarios.md#manual-actions) steps, such as plugging in a cable. In CI, `--on-manual-action` carries them out. Against `kirby-ocpp`, start the station with its HTTP API and let `kirby-ocpp ctl step` run the `example` of each step on it:

```bash
kirby-csms --listen 127.0.0.1:9000 --no-tui --script checks/manual --var station=CP-1 --junit manual.xml \
  --on-manual-action 'kirby-ocpp ctl --url http://127.0.0.1:9200 step "$KIRBY_CSMS_ACTION_STATION" "$KIRBY_CSMS_ACTION_EXAMPLE"' \
  > csms.log 2>&1 &
CSMS=$!
for _ in $(seq 50); do
  grep -q '^listening on' csms.log && break
  sleep 0.2
done
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-1 --protocol ocpp2.0.1 --no-tui --no-persist \
  --api-listen 127.0.0.1:9200 > station.log 2>&1 &
STATION=$!
status=0
wait $CSMS || status=$?
kill $STATION || true
exit $status
```

For a real station, the command is a program of yours that drives the station or its test bench for each `example` it supports and exits non-zero for the others, so the step fails at once ([Manual actions](scenarios.md#manual-actions)).

## Conformance job

The scenarios of the [conformance family](scenarios.md#conformance-family) test the emulator's station against `kirby-csms` and its script, which sends the CSMS commands. A job in a checkout of the repository:

```yaml
  conformance:
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - uses: actions/checkout@v7

      - uses: actions/setup-node@v7
        with:
          node-version: 22

      - name: Install kirby-ocpp and kirby-csms
        run: npm install -g kirby-ocpp kirby-csms

      - name: Run the family
        run: |
          kirby-csms --listen 127.0.0.1:9000 --no-tui --script conformance/csms-script.toml \
            --timeout 180 --junit csms-junit.xml --report csms-report.json > csms.log 2>&1 &
          CSMS=$!
          for _ in $(seq 50); do
            grep -q '^listening on' csms.log && break
            sleep 0.2
          done
          kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-CONF --no-tui \
            suite conformance/scenarios --tag conformance \
            --junit junit.xml --report suite.json --github-annotations
          status=$?
          wait $CSMS || status=1
          exit $status

      - uses: actions/upload-artifact@v7
        if: always()
        with:
          name: conformance
          path: |
            junit.xml
            suite.json
            csms-junit.xml
            csms-report.json
```

- The emulator and the script each exit non-zero when something failed, so the step checks both exit codes.
- Run the whole family in one go with `--jobs 1` (the default) and no `--retries`: the script waits for the scenarios in file order.
- A failure shows up in `junit.xml` (scenario and step) or in `csms-junit.xml` (the answer the station gave).

The [OCPP 2.0.1 family](scenarios.md#ocpp-201-conformance-family) is a second job of the same shape, with its own script and scenario directory; the central system accepts only `ocpp2.0.1` and the station speaks it:

```yaml
  conformance-v201:
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - uses: actions/checkout@v7

      - uses: actions/setup-node@v7
        with:
          node-version: 22

      - name: Install kirby-ocpp and kirby-csms
        run: npm install -g kirby-ocpp kirby-csms

      - name: Run the OCPP 2.0.1 family
        run: |
          kirby-csms --listen 127.0.0.1:9000 --no-tui --subprotocol require:ocpp2.0.1 \
            --script conformance/v201/csms-script.toml \
            --timeout 180 --junit csms-junit.xml --report csms-report.json > csms.log 2>&1 &
          CSMS=$!
          for _ in $(seq 50); do
            grep -q '^listening on' csms.log && break
            sleep 0.2
          done
          kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-CONF --protocol ocpp2.0.1 --no-tui \
            suite conformance/v201/scenarios --tag conformance \
            --junit junit.xml --report suite.json --github-annotations
          status=$?
          wait $CSMS || status=1
          exit $status

      - uses: actions/upload-artifact@v7
        if: always()
        with:
          name: conformance-v201
          path: |
            junit.xml
            suite.json
            csms-junit.xml
            csms-report.json
```

Run the two families one after the other, each against its own `kirby-csms`: they use the same station id, and their scripts are ordered files. The 2.0.1 run takes about eight seconds; about four of them are the retry scenario waiting for the station's own retries.

## GitLab CI

```yaml
ocpp:
  image: node:22
  timeout: 15m
  before_script:
    - npm install -g kirby-ocpp kirby-csms
  script:
    - kirby-csms --listen 127.0.0.1:9000 --no-tui > csms.log 2>&1 &
    - |
      for i in $(seq 50); do
        grep -q '^listening on' csms.log && break
        sleep 0.2
      done
      grep -q '^listening on' csms.log
    - kirby-ocpp --url ws://127.0.0.1:9000/ocpp suite --all-builtins --timeout 30 --junit junit.xml --report suite.json
  artifacts:
    when: always
    paths: [junit.xml, suite.json, csms.log]
    reports:
      junit: junit.xml
```

GitLab shows the JUnit report on the pipeline's Tests tab and in merge requests. The shell is `sh`, so the snippet uses only POSIX syntax.

## Exit codes and timeouts

| Code | Meaning in CI |
| --- | --- |
| 0 | Everything passed |
| 1 | A test failed, timed out or could not connect, or a report file could not be written |
| 2 | The command is wrong (flag, scenario file): fix the pipeline, not the CSMS |
| 130 | Interrupted by SIGINT |

The full per-command table is in [configuration.md](configuration.md#exit-codes). Run the commands directly as a step so a non-zero code fails the job. Do not append `|| true`; to clean up after the run, use `if: always()` (GitHub) or `after_script` (GitLab).

Timeouts, from the inside out:

| Limit | Default | Covers |
| --- | --- | --- |
| `--call-timeout-ms` | 30000 | The station's wait for one answer from the CSMS |
| `timeout_ms` of a `wait_for` or `expect_call` step | 5000 | That step |
| `--timeout SECONDS` | 60 | A whole scenario, connecting included: `run`, and each scenario of a `suite`; a fleet run as a whole. For `kirby-csms --script`, the whole script |
| Job timeout (`timeout-minutes`, `timeout:`) | | The last guard |

- When `--timeout` expires, the running step fails with a reason that starts with `cancelled` (it may add whether the step's command was withdrawn or already sent, see [Actions](scenarios.md#actions)) and the rest are skipped.
- A CSMS that is down costs the full `--timeout` for every scenario of a `suite`: the station keeps retrying the connection until the timeout ends the scenario. In CI pass `--no-reconnect` and `--fail-fast`: a refused connection then fails the scenario at once (`reconnect stopped (automatic reconnect is disabled)`), and `--fail-fast` reports the remaining scenarios as `SKIP`. `--no-reconnect` also applies during a scenario: an unexpected disconnect fails the run instead of being retried.
- A run stopped by SIGINT or SIGTERM from the runner still writes the `suite` report; see the signal rules in [configuration.md](configuration.md#kirby-ocpp-suite).

## Reports

| File | Option | Use |
| --- | --- | --- |
| JUnit XML | `--junit PATH` | Feed it to the CI test report. One test case per step with a stable name; a suite has one `<testsuite>` per scenario |
| JSON report | `--report PATH` | Archive it and read it with `jq`; it carries the failing step's expected and actual values |
| CSMS event log | `--log-file PATH` | Every frame as JSON lines: what the CSMS under test saw and sent |

A fleet run with `--report out.json` writes one file per station (`out.CP-1.json`). Writing the files needs no TTY; `-q` keeps the console to the verdict lines and `-v` adds every frame. Formats and fields: [Reports](scenarios.md#reports).

## Read a failure

1. **Console.** A failed scenario prints `FAIL name: step N step-name: reason` (N counts the steps from 1); the suite summary then names every failed scenario.
2. **JSON report.** The evidence. The fields to read (full list: [report fields](scenarios.md#json---report)):

   | Field | Meaning |
   | --- | --- |
   | `status` | Of the run, a scenario or a step: `passed`, `failed`, `error` (the station never booted, or the run was cut short; the entry has an `error` text instead of `report`) or `skipped` |
   | `steps[].reason` | The failure message, for example `authorize: expected status Blocked, got Accepted` |
   | `steps[].label`, `action`, `index` | Which step; the label is stable across runs |
   | `steps[].params` | The step's resolved parameters, secrets redacted |
   | `steps[].expected`, `steps[].actual` | What the assertion wanted and what it saw (`actual` is clipped to about 200 characters) |

3. **Frames.** For the wire-level view, read the `--log-file` of the CSMS or run the emulator with `-v`.

Print every failed step of a suite report:

```bash
jq -r '.scenarios[] | select(.status != "passed") | .name as $n
  | (.report.steps // [])[] | select(.status == "failed")
  | "\($n): step \(.index) \(.label): \(.reason)"' suite.json
```

For a scenario with `status` `error`, print its `error` text instead:

```bash
jq -r '.scenarios[] | select(.status=="error") | "\(.name): \(.error)"' suite.json
```

The JUnit file holds the same data: a failed case has a `<failure>` with the reason and `action:`, `params:`, `expected:` and `actual:` lines, and a station that never booted is one errored `setup` case.

### Look at a run in the browser

To reproduce a failure by hand, start the same central system locally with its web UI (`kirby-csms --listen 127.0.0.1:9000 --web`, then open `http://127.0.0.1:9100/`), point the station or firmware at it and watch the frames on the Log tab. The CI examples above do not start it, and it needs no CI step. The web UI is part of the release archives, npm packages and the container image; a binary built from source without the UI shows a "Web UI not built" page, see [Web UI](csms.md#web-ui).

## Avoid flaky runs

- **Wait for readiness, not for time:** the `listening on` line for `kirby-csms`, an accepted BootNotification for the station (`run` and `suite` wait for it).
- **Generous timeouts:** set `--timeout` per scenario high enough for a cold CI machine (30 to 60 seconds). Raise `timeout_ms` of single `wait_for` and `expect_call` steps rather than adding `sleep` steps.
- **A fresh station per scenario:** `suite` gives one, and `run` is ephemeral by default (no state file). Do not combine `--persist` with CI runs.
- **Fixed ids:** use `--id` when the CSMS under test has an allow-list. With `--jobs N` the allow-list also needs `ID-2` to `ID-N`.
- **Track flaky scenarios:** a scenario that passed on a retry is listed under `FLAKY:` in the summary line, in `flaky_names` of the report, as a `::warning` with `--github-annotations` and as `flaky` in the JUnit file. Fix it rather than raising the retry count.
- **Log levels:** `-q` for logs you read often, `-v` when diagnosing; keep the CSMS `--log-file` as an artifact.
- **Fixed addresses:** fix the ports, and use `127.0.0.1` rather than `localhost`, which can resolve to IPv6 first.
- **One CSMS per job,** not shared between jobs, so state and transaction ids do not leak across runs.

## Related pages

[Cookbook](cookbook.md) · [Scenarios](scenarios.md) · [Configuration](configuration.md) · [Distribution](distribution.md) · [Docs index](README.md)
