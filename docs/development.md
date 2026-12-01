# Development

Toolchain, commands, conventions and recipes for changing the code. Read [Architecture](architecture.md) first for the crate map and contracts.

Contents: [Toolchain](#toolchain) · [Build and test](#build-and-test) · [Web UI](#web-ui) · [Definition of done](#definition-of-done) · [Code conventions](#code-conventions) · [Commits](#commits) · [Store version](#store-version) · [Recipes](#recipes) · [Keeping docs in step with code](#keeping-docs-in-step-with-code) · [Related pages](#related-pages)

## Toolchain

* Rust edition 2024. MSRV: `rust-version = "1.88"` in `Cargo.toml`; do not use newer language or std features without raising it.
* `rust-toolchain.toml` pins `stable` with `clippy` and `rustfmt`.
* Workspace: 7 crates under `crates/` (see [Architecture](architecture.md#crate-map)); `kirby-ocpp-testkit` is not in `default-members` and is not published. The web UI crates `kirby-csms-web` and `kirby-ocpp-web` are outside this workspace, see [Web UI](#web-ui).
* Dependency updates: Dependabot (`.github/dependabot.yml`) opens weekly pull requests for Cargo crates, GitHub Actions and the Docker base images; minor and patch updates are grouped per ecosystem. Check that a crate update keeps the MSRV before merging it.

## Build and test

```bash
cargo build --workspace
cargo run -p kirby-ocpp -- --url ws://localhost:9000/ocpp
cargo run -p kirby-csms -- --listen 127.0.0.1:9000
cargo nextest run --workspace && cargo test --workspace --doc   # fast loop
cargo test --workspace                                          # what CI runs
```

* The dev profile uses `debug = "line-tables-only"`; test binaries are linked once per crate, which keeps builds quick.
* Set `CARGO_TARGET_DIR` to a directory outside the source tree if you build several checkouts, and `CARGO_INCREMENTAL=0` to save disk.
* Details of test layout and rules: [Testing](testing.md).
* Manual pages come from the clap commands (`clap_mangen`). Regenerate them with `KIRBY_OCPP_MAN_DIR=man/man1 KIRBY_CSMS_MAN_DIR=man/man1 cargo test -p kirby-ocpp -p kirby-csms --bin kirby-ocpp --bin kirby-csms man_page`, then `man -l man/man1/kirby-ocpp.1`. The same tests fail when a visible flag or subcommand is missing from a page; the release workflow uses them to build the pages that go into the archives.

## Web UI

The browser UI of `kirby-csms --web` is the crate `crates/kirby-csms-web`, and the one of `kirby-ocpp --web` is `crates/kirby-ocpp-web`: Leptos (client-side rendered, Rust compiled to WebAssembly). Each is a separate cargo workspace with its own `Cargo.lock`, excluded from the main one, so `cargo build`, `cargo clippy --workspace` and the MSRV job never see them and a plain build needs no wasm tools. Without a built UI `--web` serves a "Web UI not built" page at `/`; the `/v1` API is unaffected. The two UIs share the design tokens and the small widgets by copy, not by a crate.

One-time setup: `rustup target add wasm32-unknown-unknown` and `cargo install --locked trunk` (or `brew install trunk`; trunk downloads `wasm-bindgen` and `wasm-opt` itself).

```bash
cd crates/kirby-csms-web
trunk build --release                  # writes crates/kirby-csms/web/dist/ (git-ignored)
cargo build -p kirby-csms              # build.rs embeds dist/ into the binary
cargo run -p kirby-csms -- --web       # http://127.0.0.1:9100/

cd ../kirby-ocpp-web
trunk build --release                  # writes crates/kirby-ocpp/web/dist/ (git-ignored)
cargo build -p kirby-ocpp
cargo run -p kirby-ocpp -- --url ws://127.0.0.1:9000/ocpp --web    # http://127.0.0.1:9200/
```

* The binary embeds `dist/` at compile time. After a UI change run `trunk build` (a debug build without `--release` is faster and bigger), then `cargo build -p kirby-csms` (or `-p kirby-ocpp`), restart the program and reload the page. `trunk serve` is not set up: the API only accepts the page from the origin that served it.
* Checks for a web crate, run in its directory: `cargo fmt --check`, `cargo clippy --target wasm32-unknown-unknown -- -D warnings`, `cargo test` (the pure logic runs on the host) and `trunk build --release`. CI runs them for both crates in the `web UI` job.
* `kirby-ocpp-web` layout: `fleet/` (station list), `station/` (page, header actions, connector and EVSE cards in `cards.rs`, the quick actions as scenario steps in `quick.rs`, the state reader in `model.rs`, the station-level 2.x state under the cards read in `features.rs` and shown by `details.rs`), `steps/` (the static step table of each protocol in `table.rs`, form-to-JSON rules in `form.rs`, the runner and its results in `runner.rs`), `log/` (live frames and lines, `model.rs` reads events and pairs a CALL with its answer), `tree/` (the state tree), `api.rs`, `store.rs` (stations, log rings, token, the event stream with resume), `route.rs` and `ui/`. A new step or field of the scenario grammar goes into `steps/table.rs`; its test compares the table with the grammar differences of 1.6 and 2.x.
* Layout: one module per screen (`fleet/`, `stations/`, `log/`, `commands/`, `rules/`, `transactions/`), `api.rs` (the `/v1` shapes, fetch helpers and the event stream over `fetch`), `store.rs` (state shared by the screens: stations, frame ring, token, reconnecting stream, quick-action prefill), `route.rs` (the `#/...` addresses) and `ui/` (shared components, icons, text and time formatting). Styles sit next to the screens and are listed in `index.html`; trunk copies each into `dist/`.
* The page is served with a strict CSP (`script-src 'self' 'wasm-unsafe-eval'`, `style-src 'self'`): no inline script, no `style` attribute, no external resource. `Trunk.toml` turns script injection off and `boot.js` loads the module. Use CSS classes, never `style=` attributes; show everything that comes from a station as text.
* The forms of the Commands tab are generated from `GET /v1/actions` and follow the rules of the terminal UI forms (`commands/form.rs`): a dotted field name is a nested key, an empty optional field is left out, timestamps go out as UTC whole seconds. A new field type in the action table needs a branch in `field_value` and in the field component.
* Release builds make `dist/` once and every binary build downloads it, see [RELEASING.md](../RELEASING.md).

## Definition of done

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

CI runs this on Linux, macOS and Windows with `RUSTFLAGS=-D warnings`. Before pushing, also run the [Windows emulation](testing.md#windows-trap-and-emulation) if you touched `cfg(unix)` code. New or changed async tests must be looped several times.

## Code conventions

* `unsafe` is forbidden (`unsafe_code = "forbid"`). `todo!` and `dbg!` are denied. `unused_must_use` is denied.
* Clippy `pedantic` is on (warn, so `-D warnings` fails on it). Opt-outs live in the workspace `[workspace.lints.clippy]`; do not add `#[allow]` without a reason in a comment.
* No `unwrap`, `expect` or direct indexing on external data (frames, payloads, files, CLI input). Station ids and payloads are attacker-controlled: sanitize before printing to a terminal or file name (escape control characters, escape ids for file names).
* Secrets: `AuthorizationKey` values are redacted in logs and history unless `--show-secrets`. New secret-bearing fields must go through `redact_secrets` and be kept out of the main state file (`<id>.station.secrets.json`).
* Spec behavior wins over parity with the old TypeScript tool. Intentional deviations are listed in [OCPP_1.6J_CONFORMANCE.md](OCPP_1.6J_CONFORMANCE.md).
* Outbound CALLs are serialized; every inbound CALL gets exactly one reply (`Responder` is consume-on-use). See [Invariants](architecture.md#invariants).
* UIs and runners use `StationHandle` / `CsmsHandle` only, never station internals. UI crates depend on core crates, never the reverse.
* Keep public shapes (docs, scenario engine, control surfaces) free of 1.6J-only assumptions where that is cheap.

## Commits

Short English messages in the style of `git log`, one layer per commit:

| Prefix | Use |
| --- | --- |
| `feat:` | New behavior |
| `fix:` | Bug fix |
| `docs:` | Documentation only |
| `refactor:` | No behavior change |
| `ci:` | Workflows |
| `chore:` | Versions, tooling, housekeeping |
| `test:` | Tests only |
| `release:` | Release commit (maintainer) |

User-visible changes also get a line under `## [Unreleased]` in [CHANGELOG.md](../CHANGELOG.md); release notes are taken from it. Tags, GitHub releases, crates.io and npm publishing are done by the maintainer: [RELEASING.md](../RELEASING.md).

## Store version

The station state file is versioned: `STORE_VERSION` in `crates/kirby-ocpp-core/src/store.rs` (now 9). Any change to the persisted format needs a bump of that constant and a CHANGELOG note; new fields get `#[serde(default)]` so older files still load (there is no migration step); a file with a newer version is refused untouched. Files that are corrupt or belong to another charge point are moved to `.bak`. Add a persistence test in `tests/it/station_persistence.rs`.

## Recipes

Start from the table in [Architecture](architecture.md#where-each-concern-lives). Each recipe lists files in order.

### Add an OCPP message

1. Add the JSON schema file(s) to `crates/kirby-ocpp-core/schemas/` and register them in `ocpp/schema.rs`.
2. Add the request/response types in `crates/kirby-ocpp-core/src/ocpp/messages/` and implement `Action` (name, request, response); export from the module.
3. CSMS-originated command the station handles: add a handler in `station/handlers/` and route it; honor `response_rules.rs` (the rule action list) and the config keys it depends on (`config_registry.rs`).
4. Station-originated call: add a `Command` (below) and send it through the serialized CALL queue.
5. CSMS side: add the typed command in `kirby-csms-core/src/typed.rs` and its canned reply (also used by the testkit).
6. Tests: handler test in `kirby-ocpp-core/tests/it/station_*.rs`, schema round trip, CSMS test in `kirby-csms-core/tests/it/engine.rs`.
7. Docs: message counts in [Architecture](architecture.md), [OCPP_1.6J_CONFORMANCE.md](OCPP_1.6J_CONFORMANCE.md), [CHANGELOG.md](../CHANGELOG.md).

### Add an emulator command

1. Add a variant to `Command` in `station/command.rs` (plain serde data) and, if useful, a typed helper on `StationHandle`.
2. Execute it in `station/commands.rs`; put pure logic in its own module with unit tests. Classify it in `Command::awaits_call` (`station/command.rs`; `Command2::awaits_call` for a 2.x command): `true` when its answer can wait on a CALL, so a ticketed send defers it until the CALL queue is idle and a timed-out step can still withdraw it.
3. If the UI needs new state, add it to `station/snapshot.rs` (and `views.rs`); bump `STORE_VERSION` if it is persisted.
4. Add a scenario action in `scenario/model.rs` / `runner.rs` if scripts should reach it.
5. Test in `kirby-ocpp-core/tests/it/`.

### Add a TUI action

1. Define the action and its availability in `kirby-ocpp-tui/src/actions.rs`; the command palette picks it up from there.
2. If it needs input, add a form in `forms.rs`; add a key in `keys.rs` if it has an accelerator.
3. Handle the `Msg` in the pure `update` and return an `Effect` that sends the `Command`.
4. The help popup reads the catalogue (the "This tab" section lists the actions of the open tab); a key that is not an action goes into `help_everywhere` (`kirby-ocpp-tui/src/ui/overlays.rs`) or, for the CSMS, `kirby-csms-tui/src/help.rs`.
5. Add `update` and `TestBackend` tests; update the keys table in [Emulator](emulator.md). For the CSMS UI the files are `kirby-csms-tui/src/{form,keys,actions}.rs` and [CSMS](csms.md).

### Add a CSMS action

An action the central system sends (for example another 1.6 command) touches these places; the tests below fail when one is forgotten.

1. Add the typed message in `kirby-ocpp-core` (see "Add an OCPP message") and, for a typed wrapper, a method in `kirby-csms-core/src/typed.rs`.
2. Register it: add an `action(...)` entry (name, group, title, summary, `FieldSpec`s with the JSON key, label, type, choices, default, required) to `CSMS_ACTIONS` in `kirby-csms-core/src/registry/ocpp16.rs`. The unit test `covers_every_action_the_typed_layer_knows` and the choices test point at what is missing. A new protocol gets its own `registry/<protocol>.rs` and an entry in `PROTOCOLS` in `registry/mod.rs`; lookups always take the protocol.
3. Palette and form (optional, `Raw call` and stdin reach every action): an `ocpp(ActionId::..., "ActionName", Some('k'))` entry in `CATALOG` of `kirby-csms-tui/src/actions.rs` (the registry supplies title and description), a `Form` constructor in `form.rs` whose field labels equal the spec labels, and a branch in `run_action`. Add the action to `form_of` and `sample` in `kirby-csms-tui/src/registry_tests.rs`; without a form, list it in `NO_FORM` or `NO_PALETTE` there.
4. Stdin lines, scripts and the HTTP API need nothing: they send any action name and the engine validates the payload against the schema. A station-sent action (for rules and faults) goes into `STATION_ACTIONS` of the table.
5. Update [CSMS](csms.md) (keys table) and, for station-sent actions, [API](api.md).

### Add a CLI flag

1. Add the field in `crates/kirby-ocpp/src/cli.rs` (or `crates/kirby-csms/src/cli.rs`) with `long`, `env = "..."`, `value_name`, a `value_parser` that enforces the range (strict `BoolishValueParser` for booleans) and a doc comment (it becomes the `--help` text).
2. Apply it in `main.rs` / the config builder (`StationConfig` validation in `kirby-ocpp-core/src/config.rs` or `CsmsConfig`).
3. Env names: emulator `OCPP_*` for connection options and `KIRBY_OCPP_*` for tool options; CSMS always `KIRBY_CSMS_*`.
4. Add a CLI test that spawns the binary: default, env, flag over env, invalid value (exit 2).
5. A station flag also needs a configuration file key: add it to `SCHEMA` in `crates/kirby-ocpp/src/settings.rs` (table of its `--help` heading, name = long flag with `_`) and to `Cli::config_toml`; the key must hold a value the flag accepts, and a flag that carries a secret takes a `*_file` variant instead of an inline key.
6. Update [Configuration](configuration.md) (flag tables and the key table of [Configuration file](configuration.md#configuration-file)), the README options table if the flag is there, and CHANGELOG.

## Keeping docs in step with code

* Flag and environment tables in [Configuration](configuration.md) and the README must match `--help` exactly (flag, env name, default, range). After changing a `cli.rs`, build the binaries and diff `kirby-ocpp --help`, `kirby-ocpp run --help`, `kirby-ocpp scenarios --help` and `kirby-csms --help` against the tables, and for `kirby-csms ctl` its `--help` and the help of every command (`ctl call --help`, `ctl rules set --help`, ...) against the [ctl tables](configuration.md#kirby-csms-ctl).
* Counts in docs (messages, built-in scenarios, tabs, keys) change with the code: grep for the old number.
* Behavior changes go into [CHANGELOG.md](../CHANGELOG.md) and, if they are deviations from the spec, [OCPP_1.6J_CONFORMANCE.md](OCPP_1.6J_CONFORMANCE.md).
* Structural changes (new crate, new module, moved contract) update [Architecture](architecture.md) in the same commit.
* Docs use relative links; new pages are added to the [docs index](README.md).

## Related pages

[Architecture](architecture.md) · [Testing](testing.md) · [Configuration](configuration.md) · [Releasing](../RELEASING.md) · [Docs index](README.md)
