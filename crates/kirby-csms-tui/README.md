# kirby-csms-tui

The terminal UI of the [`kirby-csms`](https://crates.io/crates/kirby-csms) central system, built on ratatui and crossterm: station list, station details, merged or per-station frame log, command forms, response rule and security forms. It is mainly an internal part of the tool.

To use the central system, install the binary:

```bash
cargo install kirby-csms    # or: npm install -g kirby-csms
```

## What it contains

- The CSMS UI. The model is a pure `update(&mut App, Msg) -> Vec<Effect>`; commands run as background tasks, so a slow station never blocks the screen.
- Access to the engine only through `kirby_csms_core::CsmsHandle`.
- Terminal pieces reused from `kirby-ocpp-tui`: terminal guard, log view, clipboard.

The server is `kirby-csms-core`; the CLI is the `kirby-csms` binary.

## Usage

`run(CsmsHandle, TuiOptions)` enters the terminal and runs until the user quits. It does not shut the server down; the caller does.

```rust,no_run
use kirby_csms_core::{CsmsConfig, CsmsServer};
use kirby_csms_tui::TuiOptions;

# async fn go() -> Result<(), Box<dyn std::error::Error>> {
let csms = CsmsServer::start(CsmsConfig::new("0.0.0.0:9000".parse()?)).await?;
kirby_csms_tui::run(csms.clone(), TuiOptions::default()).await?;
csms.shutdown().await;
# Ok(())
# }
```

Pre-1.0: the API may change between minor versions.

## Docs

- [Architecture](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/architecture.md)
- [CSMS guide](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/csms.md): keys and forms
- [HTTP control API](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/api.md)
- API reference: <https://docs.rs/kirby-csms-tui>

## License

MIT.
