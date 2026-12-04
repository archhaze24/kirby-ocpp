# kirby-ocpp

[![CI](https://github.com/archhaze24/kirby-ocpp/actions/workflows/rust.yml/badge.svg?branch=main)](https://github.com/archhaze24/kirby-ocpp/actions/workflows/rust.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/archhaze24/kirby-ocpp/blob/main/LICENSE)

Two command-line tools for testing OCPP 1.6J, 2.0.1 and 2.1: `kirby-ocpp` emulates charge points to test a central system (CSMS), and `kirby-csms` is a central system to test charge point firmware. They talk to each other or to your own backend and firmware. Each has a terminal UI, a headless mode with JSON and JUnit reports for CI, and a local HTTP API with a web UI and an MCP server.

**`kirby-ocpp`**, the charge point emulator:

- OCPP 1.6J by default, `--protocol ocpp2.0.1` or `--protocol ocpp2.1` for a 2.x station (EVSEs, `TransactionEvent`, device model).
- Built-in and custom scenarios, suites with pass/fail exit codes, JSON and JUnit reports.
- Fleets of up to 1000 stations in one process, session recording and replay, response rules that misbehave on purpose, state kept between runs.

**`kirby-csms`**, the central system:

- Any number of stations, OCPP 1.6J, 2.0.1 and 2.1 on one listener, answered with canned replies.
- Commands to stations, response rules and fault injection, TOML scripts for CI, JSON-line commands on stdin.
- Station checks: ready-made scripts that test a charging station against 115 of the OCPP 2.0.1 and 124 of the OCPP 2.1 Part 6 charging-station test cases, with JUnit reports ([station checks](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/scenarios.md#station-checks), [coverage](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/station-coverage.md)).
- Relay mode that sits between stations and a real CSMS and shows every frame.

Both validate payloads against the official OCPP JSON schemas, speak `ws://`, `wss://` and mutual TLS, and support security profiles 0 to 3 and the OCPP 1.6 Security Whitepaper. Protocol coverage and deviations: [1.6J](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/OCPP_1.6J_CONFORMANCE.md), [2.0.1](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/OCPP_2.0.1_CONFORMANCE.md), [2.1](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/OCPP_2.1_CONFORMANCE.md).

## Contents

- [Install](#install)
- [Quick start](#quick-start)
- [Find your task](#find-your-task)
- [Documentation](#documentation)
- [License](#license)

## Install

Each channel provides both tools.

```bash
# macOS and Linux (Homebrew)
brew install archhaze24/tap/kirby-ocpp

# Linux, macOS and Windows with Node.js 18 or newer: prebuilt binaries, no Rust needed
npm install -g kirby-ocpp kirby-csms

# Rust 1.88 or newer
cargo install kirby-ocpp kirby-csms

# Docker (linux/amd64, linux/arm64); `kirby-csms` as the first argument starts the CSMS
docker run --rm ghcr.io/archhaze24/kirby-ocpp --version
```

```powershell
# Windows (Scoop)
scoop bucket add archhaze24 https://github.com/archhaze24/scoop-bucket
scoop install kirby-ocpp
```

Release archives for Linux, macOS and Windows, checksums, the Docker details and building from source: [docs/distribution.md](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/distribution.md).

## Quick start

Run a central system and an emulated charge point on your machine, then check a charge session.

**1. Start the central system.**

```bash
kirby-csms --listen 127.0.0.1:9000 --web
```

It opens its terminal UI and serves a web UI at <http://127.0.0.1:9100/>. Press `?` for the keys.

**2. Run a charge session against it** (second terminal):

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-001 run --scenario charge-session
```

```text
scenario charge-session
  PASS  1 plug (0 ms)
  PASS  2 authorize (2 ms)
  PASS  3 start_tx (1 ms)
  PASS  4 meter (1 ms)
  PASS  5 expect_call (0 ms)
PASSED in 6 ms
```

The exit code is 0. The CSMS lists `CP-001` and every frame of the session.

**3. Run the built-in scenarios, with a JUnit report:**

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp suite --all-builtins --junit junit.xml
```

Each scenario runs on a fresh station and the run ends with `suite: 8/8 scenarios passed`. `--all-builtins` skips `finish-session`, which needs a transaction left by an earlier run. `kirby-ocpp scenarios list` describes the built-ins.

**4. Drive a station by hand.**

```bash
kirby-ocpp --url ws://127.0.0.1:9000/ocpp --id CP-001
```

The emulator's terminal UI opens: `?` lists the keys, `:` opens the action palette. Send the station a command from the CSMS UI, or from a third terminal through the CSMS API:

```bash
kirby-csms ctl call CP-001 Reset --payload '{"type":"Soft"}'
# {"ok":true,"outcome":"result","result":{"status":"Accepted"}}
```

**Next:**

- Test your own CSMS: replace the URL, for example `--url wss://csms.example.com/ocpp`. The station id is appended as the last path segment.
- Test your charge point firmware: start `kirby-csms` (it listens on `0.0.0.0:9000` by default) and point the firmware at `ws://HOST:9000/ocpp/STATION-ID`.
- Without a terminal, or with `--no-tui`, both tools print events to stdout instead of opening the terminal UI.

## Find your task

| Task | Start here |
| --- | --- |
| Check a CSMS with ready-made scenarios | [Cookbook: built-in scenarios](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/cookbook.md#check-a-csms-with-the-built-in-scenarios) |
| Write your own scenario | [Scenarios](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/scenarios.md) |
| Test charge point firmware against a scripted CSMS | [Cookbook: script the central system](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/cookbook.md#script-the-central-system) |
| Check a charging station against OCPP 2.0.1 or 2.1 Part 6 charging-station test cases | [Station checks](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/scenarios.md#station-checks) |
| Run the tools in GitHub Actions or GitLab CI | [CI](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/ci.md) |
| Find out why a station does not connect | [Cookbook: debug a connection](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/cookbook.md#debug-a-connection) |
| Watch the traffic between a real station and a real CSMS | [CSMS: relay](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/csms.md#relay-to-an-upstream-csms) |
| Load test a CSMS with many stations | [Cookbook: fleet](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/cookbook.md#load-test-with-a-fleet) |
| Test TLS, Basic Auth and certificates | [Security](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/security.md) |
| Drive the tools from a program or an LLM client | [CSMS API](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/api.md), [emulator API](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/emulator-api.md) |
| Look up a flag, environment variable or exit code | [Configuration](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/configuration.md) |

## Documentation

All pages, by task and by topic: [docs/README.md](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/README.md). The most used ones:

- [Cookbook](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/cookbook.md): short recipes, each with commands and the expected output.
- [Emulator](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/emulator.md) and [CSMS](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/csms.md): the terminal UIs, headless mode and every feature.
- [Configuration](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/configuration.md): every flag, environment variable, configuration file key and exit code.

The engines are also Rust libraries: `kirby-ocpp-core` (station) and `kirby-csms-core` (CSMS); see the [layer contracts](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/architecture.md#layer-contracts). To work on the code, start with [architecture.md](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/architecture.md) and [development.md](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/development.md).

## License

MIT, see [LICENSE](https://github.com/archhaze24/kirby-ocpp/blob/main/LICENSE). The bundled OCPP JSON schemas belong to the Open Charge Alliance; see [THIRD_PARTY_NOTICES.md](https://github.com/archhaze24/kirby-ocpp/blob/main/crates/kirby-ocpp/THIRD_PARTY_NOTICES.md) or run `kirby-ocpp --licenses`. Crate licenses are recorded in `Cargo.lock` and the crates' metadata.
