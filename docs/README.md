# Documentation

Find the page for your task. The project landing page with install and quick start is the [README](../README.md).

Contents: [By task](#by-task) · [By reader](#by-reader) · [Pages](#pages)

## By task

| Task | Page |
| --- | --- |
| Install either tool | [README](../README.md#install), every channel in [distribution.md](distribution.md) |
| See both tools talk to each other | [README quick start](../README.md#quick-start), [Cookbook: first run](cookbook.md#first-run) |
| Check a CSMS with ready-made scenarios | [Cookbook](cookbook.md#check-a-csms-with-the-built-in-scenarios), [Built-in scenarios](scenarios.md#built-in-scenarios) |
| Write a scenario or a CSMS script | [Scenarios](scenarios.md) |
| Test charge point firmware | [CSMS](csms.md), [Cookbook: script the central system](cookbook.md#script-the-central-system) |
| Check a charging station with the 1.6J scripts or 2.x Part 6 test cases | [Station checks](scenarios.md#station-checks), [Station checks in CI](ci.md#station-checks) |
| Run checks in GitHub Actions or GitLab CI | [CI](ci.md), [Exit codes](configuration.md#exit-codes) |
| Read a JSON or JUnit report | [Reports](scenarios.md#reports) |
| Debug a station that does not connect | [Cookbook: debug a connection](cookbook.md#debug-a-connection), [Connection errors](emulator.md#connection-errors) |
| Watch the traffic between a real station and a real CSMS | [Relay to an upstream CSMS](csms.md#relay-to-an-upstream-csms) |
| Load test a CSMS | [Fleet mode](emulator.md#fleet-mode), [Fleet runs](scenarios.md#fleet-runs) |
| Test TLS, Basic Auth or certificates | [Security](security.md) |
| Drive a running tool from a program, a script or an LLM client | [CSMS HTTP API](api.md), [Emulator HTTP API](emulator-api.md) |
| Look up a flag, environment variable, configuration key or exit code | [Configuration](configuration.md) |
| Check what the tools implement of the spec | [1.6J](OCPP_1.6J_CONFORMANCE.md), [2.0.1](OCPP_2.0.1_CONFORMANCE.md), [2.1](OCPP_2.1_CONFORMANCE.md) conformance |
| See which Part 6 CSMS test cases the CSMS checks follow | [CSMS check coverage](csms-coverage.md) |
| See which Part 6 charging-station test cases the station checks follow | [Station check coverage](station-coverage.md) |
| Change the code | [Architecture](architecture.md), [Development](development.md), [Testing](testing.md) |

## By reader

| You are | Read in this order |
| --- | --- |
| New to the tools | [README](../README.md) quick start, then the [Cookbook](cookbook.md) |
| Running the tools in CI | [CI](ci.md), [Suite runs](scenarios.md#suite-runs), [Exit codes](configuration.md#exit-codes) |
| A user of the emulator (`kirby-ocpp`) | [Emulator](emulator.md), [Scenarios](scenarios.md), [Emulator HTTP API](emulator-api.md), [Configuration](configuration.md) |
| A user of the CSMS (`kirby-csms`) | [CSMS](csms.md), [CSMS HTTP API](api.md), [Scenarios](scenarios.md#csms-scripts) (scripts), [Security](security.md), [Configuration](configuration.md) |
| A contributor | [Architecture](architecture.md), [Development](development.md), [Testing](testing.md), then the page of the topic you change |
| Cutting a release | [Releasing](../RELEASING.md), [Changelog](../CHANGELOG.md) |

## Pages

**Guides**

| Page | Content |
| --- | --- |
| [cookbook.md](cookbook.md) | Short recipes: task, commands, expected output |
| [ci.md](ci.md) | GitHub Actions and GitLab CI workflows, station checks in CI, exit codes, timeouts, reports, reading failures |
| [emulator.md](emulator.md) | The charge point emulator: terminal UI, headless mode, fleet, recording, OCPP 2.0.1 and 2.1 stations, state |
| [csms.md](csms.md) | The central system: terminal UI, web UI, stdin commands, response rules, fault injection, relay, recording and replay |
| [security.md](security.md) | Security profiles 0 to 3, TLS and mutual TLS, certificates, security events |
| [distribution.md](distribution.md) | Install channels per platform and how the packages are built |

**Reference**

| Page | Content |
| --- | --- |
| [configuration.md](configuration.md) | Every flag and environment variable of both tools, configuration files, id templates, `--rule`, state files, exit codes |
| [scenarios.md](scenarios.md) | TOML scenarios and CSMS scripts, built-in scenarios, CSMS checks and station checks, suites, JSON and JUnit reports |
| [api.md](api.md) | HTTP control API of `kirby-csms`: endpoints, auth, event stream, history and metrics; `kirby-csms ctl` and its MCP server |
| [emulator-api.md](emulator-api.md) | HTTP control API of `kirby-ocpp`: stations, scenario steps, the step catalog, log and events; `kirby-ocpp ctl` and its MCP server |
| [OCPP_1.6J_CONFORMANCE.md](OCPP_1.6J_CONFORMANCE.md) | OCPP 1.6J coverage and intentional deviations |
| [OCPP_2.0.1_CONFORMANCE.md](OCPP_2.0.1_CONFORMANCE.md) | OCPP 2.0.1 coverage of the station and the CSMS, device model, known deviations |
| [OCPP_2.1_CONFORMANCE.md](OCPP_2.1_CONFORMANCE.md) | What OCPP 2.1 changes over 2.0.1: catalog, message types 5 and 6, station and CSMS behavior |
| [csms-coverage.md](csms-coverage.md) | Every CSMS test case of OCPP Part 6 (2.0.1 and 2.1) with its requirement ids and the CSMS check that follows it, or why there is none |
| [station-coverage.md](station-coverage.md) | Every charging-station test case of OCPP Part 6 (2.0.1 and 2.1) with its requirement ids and the station check that follows it, or why there is none |

**Development**

| Page | Content |
| --- | --- |
| [architecture.md](architecture.md) | Crate map, layer contracts, data flow, invariants, where each concern lives, test layout |
| [development.md](development.md) | Toolchain, commands, conventions, commit style, store version, recipes for adding messages, commands, actions and flags |
| [testing.md](testing.md) | Test layout, mock CSMS, rules for async tests, nextest, Windows trap, CI |
| [../RELEASING.md](../RELEASING.md) | Release runbook: tag, GitHub release, crates.io, npm, packaging |
| [../CHANGELOG.md](../CHANGELOG.md) | Release history; the `Unreleased` section collects the next release |
