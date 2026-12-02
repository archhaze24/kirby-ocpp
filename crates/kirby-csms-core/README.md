# kirby-csms-core

The UI-free engine of the [`kirby-csms`](https://crates.io/crates/kirby-csms) central system for OCPP 1.6J, 2.0.1 and 2.1. Use it to run a CSMS inside Rust tests or tools that exercise charge point firmware. It builds on `kirby-ocpp-core` (frames, schemas, WebSocket layer).

To use the central system itself, install the binary:

```bash
cargo install kirby-csms    # or: npm install -g kirby-csms
```

## What it contains

- A multi-station WebSocket server: the station id is the last URL path segment; bounded frame history per station.
- A per-station protocol read model (`StationState`: boot info, connectors, transactions with meter readings) and an event stream (`CsmsEvent`).
- Typed, schema-checked CSMS commands (`reset`, `remote_start_transaction`, ...) plus raw `call`.
- Response rules and fault injection (`respond`, `inject`).
- Security profiles 1 to 3: Basic Auth, TLS, mTLS with the certificate CN as the station id.

It has no UI or CLI and is not a billing or backend system.

## Usage

`CsmsServer::start(CsmsConfig)` returns a `CsmsHandle`: `call`, `call_typed`, `state`, `stations`, `history`, `subscribe`, `shutdown`.

```rust,no_run
use kirby_csms_core::{CsmsConfig, CsmsError, CsmsEvent, CsmsServer};
use serde_json::json;

# async fn run() -> Result<(), CsmsError> {
let csms = CsmsServer::start(CsmsConfig::new("0.0.0.0:9000".parse().unwrap())).await?;
let mut events = csms.subscribe();
while let Ok(event) = events.recv().await {
    if let CsmsEvent::Connected { station, .. } = event {
        let reply = csms
            .call(&station, "ChangeConfiguration", json!({ "key": "HeartbeatInterval", "value": "60" }))
            .await?;
        println!("{station}: {}", reply.to_json_string());
    }
}
csms.shutdown().await;
# Ok(())
# }
```

Pre-1.0: the API may change between minor versions.

## Docs

- [Architecture](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/architecture.md)
- [CSMS guide](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/csms.md), [security profiles](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/security.md)
- [HTTP control API](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/api.md) of the `kirby-csms` binary
- API reference: <https://docs.rs/kirby-csms-core>

## License

MIT. The bundled OCPP JSON schemas belong to the Open Charge Alliance and are used under CC BY-ND 4.0, see the `kirby-ocpp-core` crate.
