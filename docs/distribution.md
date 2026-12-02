# Distribution

How to install `kirby-ocpp` (charge point emulator) and `kirby-csms` (central system) on each platform, and how the packages are built. Every channel ships both binaries with one shared version.

Contents: [Choose a channel](#choose-a-channel) · [Homebrew](#homebrew) · [Scoop](#scoop) · [npm](#npm) · [Cargo](#cargo) · [Release archives](#release-archives) · [Docker](#docker) · [Build from source](#build-from-source) · [Packaging files](#packaging-files) · [Related pages](#related-pages)

## Choose a channel

| Platform | Channels |
| --- | --- |
| macOS, Apple silicon and Intel | [Homebrew](#homebrew), [npm](#npm), [Cargo](#cargo), [release archive](#release-archives) |
| Linux x86_64 and aarch64 | [Homebrew](#homebrew), [npm](#npm), [Cargo](#cargo), [Docker](#docker), [release archive](#release-archives) (glibc, or static musl for Alpine and minimal containers) |
| Windows x64 | [Scoop](#scoop), [npm](#npm), [Cargo](#cargo), [release archive](#release-archives) (`.zip`) |

The prebuilt binaries (Homebrew, Scoop, npm, Docker and the release archives) and the published crates include the web UIs of `kirby-csms --web` and `kirby-ocpp --web`. A build from a source checkout includes them only when they were built first, see [Build from source](#build-from-source).

## Homebrew

```bash
brew install archhaze24/tap/kirby-ocpp
```

Installs both binaries and the manual pages (`man kirby-ocpp`, `man kirby-csms`) on macOS and Linux, arm64 and x64. The formula uses the static musl archives on Linux.

## Scoop

```powershell
scoop bucket add archhaze24 https://github.com/archhaze24/scoop-bucket
scoop install kirby-ocpp
```

Installs `kirby-ocpp.exe` and `kirby-csms.exe` on Windows x64.

## npm

```bash
npm install -g kirby-ocpp kirby-csms

# or run once without installing
npx kirby-ocpp --url ws://localhost:9000/ocpp --id CP-001
npx kirby-csms --listen 0.0.0.0:9000
```

Needs Node.js 18 or newer. `kirby-ocpp` and `kirby-csms` are launcher packages; each pulls in the platform package `@archhaze24/kirby-ocpp-<os>-<arch>[-musl]` with the prebuilt binaries:

| Platform | Package suffix |
| --- | --- |
| Linux x64, arm64 | `linux-x64`, `linux-arm64` (glibc) and `linux-x64-musl`, `linux-arm64-musl` (static) |
| macOS x64, arm64 | `darwin-x64`, `darwin-arm64` |
| Windows x64 | `win32-x64` |

On Linux the launcher tries the glibc package first and falls back to the static musl one when the glibc package is missing; on a musl system (Alpine) it tries the musl package first.

## Cargo

```bash
cargo install kirby-ocpp kirby-csms
```

Needs Rust 1.88 or newer.

## Release archives

The [GitHub releases](https://github.com/archhaze24/kirby-ocpp/releases) carry one archive per target, `kirby-ocpp-<tag>-<target>.tar.gz` (`.zip` on Windows), each with a `.sha256` file:

| Platform | Target |
| --- | --- |
| Linux x86_64 | `x86_64-unknown-linux-gnu`, static `x86_64-unknown-linux-musl` |
| Linux aarch64 | `aarch64-unknown-linux-gnu`, static `aarch64-unknown-linux-musl` |
| macOS Intel | `x86_64-apple-darwin` |
| macOS Apple silicon | `aarch64-apple-darwin` |
| Windows x64 | `x86_64-pc-windows-msvc` (`.zip`) |

The musl builds are fully static (Alpine, minimal containers). Each archive holds:

- both binaries;
- `LICENSE`, `THIRD_PARTY_NOTICES.md`, `THIRD_PARTY_NOTICES-kirby-csms.md` and the project `README.md`;
- `kirby-csms-openapi.json` and `kirby-ocpp-openapi.json`, the machine-readable contracts of the two HTTP control APIs (also standalone release assets);
- the manual pages in `man/man1/`: `kirby-ocpp.1`, `kirby-csms.1` and one page per `kirby-ocpp` subcommand, such as `kirby-ocpp-run.1` (the Windows zip carries them too). They are generated from the same definitions as `--help`. Read one in place with `man -l man/man1/kirby-ocpp.1`, or install them with `cp man/man1/*.1 /usr/local/share/man/man1/`.

Every archive has a build provenance attestation signed by the release workflow. Verify it with:

```bash
gh attestation verify kirby-ocpp-<tag>-<target>.tar.gz --repo archhaze24/kirby-ocpp
```

A manual run of the `Release` workflow creates no release; it uploads the OpenAPI files as the workflow artifact `openapi`.

## Docker

Image: `ghcr.io/archhaze24/kirby-ocpp`, multi-arch (`linux/amd64`, `linux/arm64`), built from the static musl binaries on every version tag.

| Property | Value |
| --- | --- |
| Tags | `X.Y.Z` always; `X.Y` and `latest` only when the release is the highest final version so far. Prereleases and re-tagged older versions get only `X.Y.Z`, so `latest` never moves backwards |
| Entrypoint | The emulator; `kirby-csms` as the first argument starts the central system (`--entrypoint kirby-csms` works too) |
| User | Non-root `kirby-ocpp` (uid 10001) |
| Emulator state | Volume `/data` (`KIRBY_OCPP_STATE_DIR=/data`) |
| Port | 9000 exposed |
| TLS roots | System CA roots for `wss://` |

```bash
# Central system on host port 9000 (profile 0, no TLS)
docker run --rm -p 9000:9000 ghcr.io/archhaze24/kirby-ocpp kirby-csms --listen 0.0.0.0:9000

# Emulator against it, state kept in a named volume
docker run --rm -v kirby-ocpp-state:/data ghcr.io/archhaze24/kirby-ocpp \
  --url ws://host.docker.internal:9000/ocpp --id CP-001 --no-tui

# The terminal UI needs -it
docker run --rm -it -v kirby-ocpp-state:/data ghcr.io/archhaze24/kirby-ocpp \
  --url ws://host.docker.internal:9000/ocpp --id CP-001

# Scenario run, exit code 0 on pass
docker run --rm ghcr.io/archhaze24/kirby-ocpp --url ws://host.docker.internal:9000/ocpp run --scenario charge-session

# Your own files, read-only (TLS material, scenarios, scripts)
docker run --rm -v "$PWD/certs:/certs:ro" -p 9000:9000 ghcr.io/archhaze24/kirby-ocpp \
  kirby-csms --listen 0.0.0.0:9000 --tls-cert /certs/server.pem --tls-key /certs/server.key
```

- **Listening.** Inside a container `kirby-csms` must listen on `0.0.0.0` (its default); publish the port with `-p HOST:9000`. Bind the host side to `127.0.0.1` (`-p 127.0.0.1:9000:9000`) unless other machines should reach it: at security profile 0 any peer can connect.
- **Reaching the host.** On Linux `host.docker.internal` needs `--add-host host.docker.internal:host-gateway`, or run the emulator with `--network host`.
- **HTTP control API.** A non-loopback `--api-listen` address, which includes `0.0.0.0` inside a container, needs a token and TLS. Mount the files (`-v "$PWD/certs:/certs:ro"`), pass `--api-listen 0.0.0.0:8080 --api-token-file /certs/api.token --api-tls-cert /certs/server.pem --api-tls-key /certs/server.key` and publish the port on loopback with `-p 127.0.0.1:8080:8080`. See [api.md](api.md#tls).
- **CI.** A GitHub `services:` container cannot take command arguments, so start the central system with `docker run -d --name csms -p 127.0.0.1:9000:9000 ghcr.io/archhaze24/kirby-ocpp kirby-csms --listen 0.0.0.0:9000`, wait for `listening on` in `docker logs csms`, and stop it with `docker rm -f csms`. The emulator can run from the same image when the container has a route to the CSMS (see above). Full workflows: [ci.md](ci.md).
- **State volume.** A named volume starts owned by `kirby-ocpp`. For a bind mount (`-v "$PWD/state:/data"`) the host directory must be writable by uid 10001. `--state-dir` and `--no-persist` behave as described in [configuration.md](configuration.md#state-directory-and-files).

## Build from source

```bash
cargo install --path crates/kirby-ocpp
cargo install --path crates/kirby-csms
```

The binaries embed the web UIs from `crates/kirby-ocpp/web/dist/` and `crates/kirby-csms/web/dist/` when those directories exist at build time. Build them first with `trunk build --release` in `crates/kirby-ocpp-web` and `crates/kirby-csms-web` ([development.md](development.md#web-ui)); without them `--web` serves a "Web UI not built" page and the API works as usual.

### Build the image from source

`Dockerfile.dev` compiles from a checkout with a `rust:alpine` builder (native musl, slow the first time). It includes the web UIs under the same condition as above.

```bash
docker build -f Dockerfile.dev -t kirby-ocpp:dev .
docker run --rm kirby-ocpp:dev --version
```

The release image (`Dockerfile`) copies prebuilt static musl binaries from `dist/linux-amd64/` or `dist/linux-arm64/`; `TARGETARCH` selects the directory, so a plain `docker build` on an arm64 host reads `dist/linux-arm64/`. `dist/` is git-ignored. To build it from your own binaries:

```bash
rustup target add x86_64-unknown-linux-musl     # needs musl-tools (musl-gcc)
CC_x86_64_unknown_linux_musl=musl-gcc cargo build --release --locked -p kirby-ocpp -p kirby-csms --target x86_64-unknown-linux-musl
mkdir -p dist/linux-amd64
cp target/x86_64-unknown-linux-musl/release/{kirby-ocpp,kirby-csms} dist/linux-amd64/
docker build -t kirby-ocpp:local .
```

## Packaging files

| File | Template | Published to |
| --- | --- | --- |
| Homebrew formula `Formula/kirby-ocpp.rb` | `packaging/homebrew/kirby-ocpp.rb.in` | Tap repo `archhaze24/homebrew-tap`, with each final release |
| Scoop manifest `bucket/kirby-ocpp.json` | `packaging/scoop/kirby-ocpp.json.in` | Bucket repo `archhaze24/scoop-bucket`, with each final release; `checkver` and `autoupdate` keep it current |

`.github/scripts/render-packaging.sh TAG [ASSET_DIR|- [OUT_DIR]]` renders both files from the release's `.sha256` assets, read from `ASSET_DIR` or downloaded from the public release URL when `ASSET_DIR` is omitted or `-`. The release workflow runs it and attaches the result as the workflow artifact `packaging` (not a release asset). The release steps are in [RELEASING.md](../RELEASING.md).

## Related pages

[README](../README.md) · [Run kirby-ocpp and kirby-csms in CI](ci.md) · [Configuration](configuration.md) · [CSMS](csms.md) · [Releasing](../RELEASING.md)
