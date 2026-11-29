# kirby-ocpp-http

The HTTP plumbing behind the local control APIs of [`kirby-csms`](https://crates.io/crates/kirby-csms) and [`kirby-ocpp`](https://crates.io/crates/kirby-ocpp). It is an internal building block of those tools, published so they can be installed from crates.io; its API follows their needs and may change in any release.

**Most users want the binaries**, not this library:

```
cargo install kirby-csms kirby-ocpp
```

## What it holds

- A hardened HTTP/HTTPS listener (axum over hyper) with head, body and write limits and graceful drain.
- Bearer-token and loopback checks, including the own-origin exception for an embedded web UI.
- Strict JSON body and query parsing, JSON error replies, `OPTIONS` and `405` handling from a route table.
- A bounded event ring with ids, resume and gap notes, served as Server-Sent Events.
- Serving an embedded static asset table.

The routes and the meaning of the events belong to each tool. The API contract is documented in [`docs/api.md`](https://github.com/archhaze24/kirby-ocpp/blob/main/docs/api.md).

## License

MIT
