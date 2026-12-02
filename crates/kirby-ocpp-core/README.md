# kirby-ocpp-core

The UI-free engine of the [`kirby-ocpp`](https://crates.io/crates/kirby-ocpp) charge point emulator for OCPP 1.6J, 2.0.1 and 2.1. Use it to embed emulated stations in Rust tests or tools. It is the base of the whole workspace: `kirby-csms-core` reuses its frames, schemas and WebSocket layer.

To use the emulator itself, install the binaries:

```bash
cargo install kirby-ocpp kirby-csms    # or: npm install -g kirby-ocpp kirby-csms
```

## What it contains

- Typed OCPP 1.6J frames and 39 messages (the core profiles plus the Security Whitepaper set) and typed OCPP 2.0.1 messages (with the OCPP 2.1 enum values), checked against the embedded official JSON schemas of each version; the OCPP 2.1 message types CALLRESULTERROR and SEND.
- A single `StationActor` that owns all station state: transactions, metering, smart charging, local list, reservations, configuration, certificates, security events.
- `Station2`, the OCPP 2.0.1 and 2.1 station: EVSEs, `TransactionEvent` with its offline queue, authorization cache, device model.
- A WebSocket connection layer: rustls TLS including mTLS, a serialized CALL queue, a ping watchdog.
- TOML scenarios with a runner and a JUnit renderer, a fleet runner (`fleet::Fleet`) and an atomic, versioned state store.

It has no UI, CLI or central system (see `kirby-csms-core`), and no ratatui or clap dependency.

## Usage

`Station::spawn` returns a `StationHandle`, the only way in: `send(Command)`, `snapshot()` / `watch_snapshot()`, `subscribe()` (`Event`).

```rust,no_run
use std::sync::Arc;
use kirby_ocpp_core::station::{Command, Station};
use kirby_ocpp_core::{StationConfig, SystemClock};

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let config = StationConfig::new("ws://localhost:9000/ocpp").with_connectors(2);
config.validate()?;
let (station, join) = Station::spawn(config, Arc::new(SystemClock));
station.send(Command::Connect).await?; // the station never connects by itself
println!("{:?}", station.snapshot().connectors.len());
station.shutdown().await?;
join.await?;
# Ok(())
# }
```

Pre-1.0: the API may change between minor versions.

## Docs

- [Architecture](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/architecture.md): crate map, layer contracts, invariants
- [Emulator guide](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/emulator.md), [scenarios](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/scenarios.md)
- Conformance: [1.6J](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/OCPP_1.6J_CONFORMANCE.md), [2.0.1](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/OCPP_2.0.1_CONFORMANCE.md), [2.1](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/OCPP_2.1_CONFORMANCE.md)
- API reference: <https://docs.rs/kirby-ocpp-core>

## License

MIT. The bundled OCPP JSON schemas belong to the Open Charge Alliance and are used under CC BY-ND 4.0, see `schemas/README.md`.
