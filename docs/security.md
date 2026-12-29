# Security

How to test connection security with `kirby-csms` and `kirby-ocpp`: security profiles 0 to 3, TLS and mutual TLS, Basic Auth keys, certificate management, security events, log upload and signed firmware (OCPP 1.6 Security Whitepaper edition 4 and the OCPP 2.x equivalents), and how the HTTP control APIs are protected. These are test tools: the station simulates uploads and firmware, and the CSMS signs certificates only with a test CA given on the command line ([Signing CA](csms.md#signing-ca)).

Contents: [Profiles](#profiles) · [Security checks](#security-checks) · [TLS and mTLS how-to](#tls-and-mtls-how-to) · [CSMS side](#csms-side) · [Emulator side](#emulator-side) · [Basic Auth and AuthorizationKey](#basic-auth-and-authorizationkey) · [Station certificate flow](#station-certificate-flow) · [Security events](#security-events) · [GetLog and signed firmware](#getlog-and-signed-firmware) · [Secrets storage](#secrets-storage) · [Redaction and --show-secrets](#redaction-and---show-secrets) · [Control APIs](#control-apis) · [Known deviations](#known-deviations) · [Related pages](#related-pages)

## Profiles

| Profile | Transport | Station identity | `kirby-csms` needs |
| --- | --- | --- | --- |
| 0 | `ws://`, or `wss://` with server authentication only | None | Nothing (the default) |
| 1 | `ws://` or `wss://` | HTTP Basic Auth: user = station id, password = the station's `AuthorizationKey` | At least one key (below) |
| 2 | `wss://` | Basic Auth as in 1 | The keys of profile 1 plus `--tls-cert` and `--tls-key` |
| 3 | `wss://` with a client certificate | The certificate's Common Name equals the station id | `--tls-cert`, `--tls-key` and `--tls-client-ca` |

Set the CSMS profile with `kirby-csms --security-profile N`. Keys come from `--auth-key ID=KEY` (repeatable), `--auth-keys-file FILE`, `--default-auth-key KEY`, `--default-auth-key-file FILE` or `auth_key_file` in a `[[station]]` block of the configuration file. Keys are accepted only with profiles 1 and 2 and `--tls-client-ca` only with profile 3; invalid combinations exit with code 2 before the server binds. Flags and variables: [configuration.md](configuration.md).

The emulator has no profile flag: it follows the configuration keys a CSMS sets, see [Emulator side](#emulator-side).

## TLS and mTLS how-to

In Bash, use OpenSSL to generate test certificates in an empty directory. The station ID is `CP-1`. The server certificate needs a SAN matching the host the station connects to.

```bash
# CA
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 \
  -subj "/CN=Test CA" -keyout ca.key -out ca.pem

# Server certificate (SAN = localhost)
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -subj "/CN=localhost" -keyout server.key -out server.csr
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 30 \
  -extfile <(printf "subjectAltName=DNS:localhost,IP:127.0.0.1") -out server.pem

# Client certificate for profile 3: CN must equal the station id
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -subj "/CN=CP-1" -keyout cp1.key -out cp1.csr
openssl x509 -req -in cp1.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 30 \
  -extfile <(printf "extendedKeyUsage=clientAuth") -out cp1.pem
```

Server authentication only (profile 0), and Basic Auth over TLS (profile 2):

```sh
kirby-csms --tls-cert server.pem --tls-key server.key
kirby-ocpp --url wss://localhost:9000/ocpp --id CP-1 --tls-ca ca.pem

kirby-csms --security-profile 2 --tls-cert server.pem --tls-key server.key --auth-key CP-1=0123456789abcdef
kirby-ocpp --url wss://CP-1:0123456789abcdef@localhost:9000/ocpp --id CP-1 --tls-ca ca.pem
```

Mutual TLS (profile 3):

```sh
kirby-csms --security-profile 3 --tls-cert server.pem --tls-key server.key --tls-client-ca ca.pem
kirby-ocpp --url wss://localhost:9000/ocpp --id CP-1 --tls-ca ca.pem --tls-cert cp1.pem --tls-key cp1.key
```

Notes:

- `kirby-ocpp` verifies the server with the OS trust store unless `--tls-ca` is given. Use `--tls-server-name` when the URL host differs from the certificate name, and `--tls-skip-verify` only against local self-signed servers. `--tls-cert` and `--tls-key` come as a pair.
- The station refuses a Central System certificate with `*` in a SAN DNS name or in the subject Common Name unless `AllowCentralSystemTLSWildcards` is `true`. It cannot speak TLS below 1.2.
- Once a Central System root is installed with `InstallCertificate`, it becomes the TLS trust anchor in addition to `--tls-ca`, and the system roots are no longer used until that root is deleted.
- The CSMS reads PEM files: a certificate chain (leaf first) and one private key (PKCS#8, PKCS#1 or SEC1). The key of `--signing-ca-key` must be PKCS#8 (`openssl pkcs8 -topk8 -nocrypt` converts the others).
- `kirby-ocpp check` tests a connection with the TLS flags and the URL credentials only (certificate verification, `--tls-ca`, `--tls-cert`/`--tls-key`, `--tls-skip-verify`; a wildcard certificate is refused as above). It prints the subject, issuer and expiry of the server certificate and never the password of the URL; see [Connection check](emulator.md#connection-check).

## CSMS side

**Keys.** `--auth-key` is visible in `ps` and shell history. Prefer `KIRBY_CSMS_AUTH_KEY` (`ID=KEY;ID=KEY`, used only when no `--auth-key` is given) or `--auth-keys-file` (lines `ID=KEY`, `#` comments). Keep key files `0600`: a startup warning is printed on Unix when group or others can read them. `--default-auth-key` covers stations without an entry; a station without any key is refused.

**Checks.**

- Profiles 1 and 2: the user name must equal the station id from the URL and the password must equal that station's key, compared byte for byte in constant time. In an OCPP 1.6J session a password equal to the bytes of a hexadecimal key is accepted too, see [Basic Auth and AuthorizationKey](#basic-auth-and-authorizationkey).
- Profile 3: TLS with a client certificate that chains to `--tls-client-ca` and whose subject Common Name equals the station id. A station without a valid certificate fails the TLS handshake.
- Refusals answer HTTP 401 with a `WWW-Authenticate: Basic` challenge for credentials, 403 for certificate problems and `TLS required` on a plain socket. The body never says why. Each refusal prints an `auth_failed` event with a fixed reason (`missing or malformed credentials`, `no key configured for the station`, `invalid credentials`, `TLS required`, `client certificate required`, `client certificate does not match the station id`); keys are never printed. A failed TLS handshake under profile 3 is reported with `"station":null`.
- The terminal UI shows a `security profile N` chip and an `N auth failures` chip in the header.

**Whitepaper messages.**

- The CSMS answers `SignCertificate` with `Accepted` and the three notifications (`SecurityEventNotification`, `LogStatusNotification`, `SignedFirmwareStatusNotification`) with `{}`.
- Each station's state keeps the last 100 security events, the last log and signed firmware status, the last CSR (with the 2.x `certificate_type` and the 2.1 `request_id`), and the last `GetInstalledCertificateIds` answer per certificate type (at most 64 hashes; 1.6 and 2.x).
- Typed commands in the terminal UI ([keys](csms.md#terminal-ui)): `CertificateSigned` (`X`), `InstallCertificate` (`I`), `DeleteCertificate` (`d`), `GetInstalledCertificateIds` (`L`), `ExtendedTriggerMessage` (`E`), `GetLog` (`l`) and `SignedUpdateFirmware` (`S`), and forms for the four certificate actions of OCPP 2.0.1 and 2.1. Over stdin, send them as raw `action` / `payload` commands.
- With `--signing-ca-cert` and `--signing-ca-key` the CSMS signs every CSR it answered `Accepted` and sends `CertificateSigned`, in OCPP 1.6 and 2.x. A charging station certificate must name the station (Common Name equal to the station id), so the station can use it for profile 3 against a server whose `--tls-client-ca` is the same CA. `sign_certificate` signs the last CSR again, optionally already expired. Rules and details: [Signing CA](csms.md#signing-ca). Without a signing CA, sign the CSR yourself ([Station certificate flow](#station-certificate-flow)) and send `CertificateSigned`.
- The CSMS does not validate firmware signatures and enforces no certificate checks beyond what rustls / webpki verify.

The CSMS keeps its keys in memory only. They come from flags, the environment or key files; keep those files private.

## Emulator side

There is no flag that sets the security profile. The station follows the configuration keys `SecurityProfile` and `AuthorizationKey`, which a CSMS sets with `ChangeConfiguration` as the whitepaper describes. `--security-profile-fallback` only controls the [fallback](#profile-fallback), and `--authorization-key-encoding` only how the key becomes the password.

- **Profile 1 or 2:** the station sends Basic Auth with user = charge point id and password = `AuthorizationKey` (as text or decoded from hex, see [Basic Auth and AuthorizationKey](#basic-auth-and-authorizationkey)), unless the `--url` already carries a password (`wss://user:pass@host/path`; the percent-decoded userinfo becomes the `Authorization` header and never appears in the request line, `Host` or error messages).
- **Profile 3:** the station presents the stored charge point certificate (from `CertificateSigned`) as the TLS client identity, unless `--tls-cert` / `--tls-key` are given.
- **Changing the profile.** `SecurityProfile` can only be raised. Exception: with `AllowSecurityProfileDowngrade` set to `true`, 3 may be lowered to 2. Lowering to 1 or 0 is never possible. Setting the current value is `Rejected` for 2 and 3 and a no-op `Accepted` for 0 and 1.
- **Prerequisites.** Profile 1 needs credentials (an `AuthorizationKey` or a URL password), 2 also a `wss://` URL, 3 additionally a client certificate (`--tls-cert` or a stored one).
- **Reconnects.** After an accepted change of `SecurityProfile` or of the `AuthorizationKey`, and after `CertificateSigned` `Accepted`, the station sends the reply, disconnects and reconnects at once with the new parameters (even with auto-reconnect off). Writes that cannot change the connection do not reconnect and queue no `ReconfigurationOfSecurityParameters` event: setting `SecurityProfile` to the value it already has (0 or 1), and writing the `AuthorizationKey` while profile 0 or 3 is in force, where the key is only stored.
- Transport settings are applied when a connection is opened, so other changes (for example `AllowCentralSystemTLSWildcards`) take effect at the next reconnect.
- Failed connection attempts raise [security events](#security-events).

### Profile fallback

`A05.FR.08` (SHOULD). After an accepted change of `SecurityProfile` the station remembers the profile that was in force (and the previous `AuthorizationKey` in the secrets file when the key changed in the meantime). If it then fails 3 times in a row to connect with the new profile before its first successful connection, it goes back to the previous profile (and key). It logs a warning, queues a `ReconfigurationOfSecurityParameters` security event whose `techInfo` names the fallback, and reconnects at once.

- Only evidence that the CSMS refused the credentials counts: an HTTP 401/403 upgrade answer or a TLS alert that rejects the client certificate.
- Never counted: server-certificate errors, generic TLS errors, closes, resets, timeouts, refused TCP and DNS errors. The reason is downgrade resistance: the CSMS may be offline, and a man in the middle or a broken proxy can forge all of those failures. Counting them would force a downgrade and overwrite the `AuthorizationKey` with the previous one.
- Any failure that does not count restarts the count, so the 3 are really in a row.
- The previous key is restored only when the target profile is 1 or 2, and a state file with a previous profile above 3 is dropped with a warning.
- The window ends when the WebSocket upgrade succeeds (that is "connected" for `A05.FR.09`), whether or not the boot is accepted; the previous key is then deleted from the secrets file. A successful connection with the new profile ends the window for good (`A05.FR.09`: the station never falls back later).
- A key change at profile 0 keeps no previous key (nothing uses it), and a stored previous key without a pending switch at profile 0 is dropped at startup. With the fallback off, a pending record found in the state file is dropped.
- The fallback reconnects at once even with automatic reconnect disabled; with few attempts allowed the count carries over manual connects and restarts.
- The record is persisted (state file format 9), so a restart in the middle does not lose it.
- `--security-profile-fallback false` (`OCPP_SECURITY_PROFILE_FALLBACK`) turns the fallback off: the station then keeps retrying with the new profile.

## Basic Auth and AuthorizationKey

- `AuthorizationKey` is a write-only configuration key: 16 to 40 printable ASCII characters. `GetConfiguration` lists it without a value.
- In OCPP 2.0.1 and 2.1, new values of `SecurityCtrlr.BasicAuthPassword` must contain 16 to 64 ASCII characters. Use letters, digits or `* - _ = : + | @ .`. On OCPP 2.1 the same rules apply to new per-slot passwords in `SetNetworkProfile` and `SetVariables`. Rejection leaves the previous password in place. The emulator still loads passwords saved by earlier versions. A password in the connection URL takes precedence over a new station password on that connection.
- [Basic authentication checks](#security-checks) use the narrower range of 16 to 40 characters in Part 6 A_01.
- OCPP-J 1.6 section 6.2.2 defines the Basic Auth password as the bytes the hexadecimal `AuthorizationKey` encodes: for the charge point `AL1000` and the key `0001020304050607FFFFFFFFFFFFFFFFFFFFFFFF` the header is `Authorization: Basic QUwxMDAwOgABAgMEBQYH////////////////`. OCPP 2.0.1 (A00.FR.205, A00.FR.304) sends the password as literal UTF-8 text instead.
- **Emulator.** `--authorization-key-encoding literal|hex` (`OCPP_AUTHORIZATION_KEY_ENCODING`, key `authorization_key_encoding` in the `[tls]` table of a configuration file) selects the form. `literal` is the default and sends the key text as the password, so it deviates from OCPP-J 1.6 for hexadecimal keys; use `hex` to interoperate with a Central System that follows the 1.6 text.
- With `hex` the configuration key accepts only an even number of hexadecimal digits (either case, 16 to 40 characters, so 8 to 20 bytes); any other value is `Rejected` for `ChangeConfiguration` and refused for the local `SetConfiguration`, and the old key stays. A stored key that is not valid hex (for example saved under `literal`) makes every connection attempt fail with an error that does not show the key, retried with the usual backoff; the secrets file is left unchanged. `hex` applies to the `AuthorizationKey` of OCPP 1.6J only, never to a password written in the URL.
- The key is percent-encoded when it is placed into the connection URL, so a `%` in the charge point id or the key reaches the wire as typed. A password in the `--url` userinfo is different: it is percent-decoded, so write a literal `%` as `%25` there, and `%XX` gives one raw byte.
- **CSMS.** It accepts both forms for OCPP 1.6J sessions, without a switch: the password equal to the configured key text, or equal to the bytes of that key when it is nonempty, even-length hexadecimal text. Sessions of other OCPP versions accept only the literal text. Both comparisons are byte for byte and constant time.
- Changing the key with `ChangeConfiguration` under profile 1 or 2 reconnects the station, so the CSMS-side key must be updated in step with it.
- After a restart the key comes from the station's secrets file, see [Secrets storage](#secrets-storage). With `--no-persist` it is not kept.

## Security checks

Use a test station and an isolated CSMS. Keep signing keys and passwords out of scripts, reports and shell history. Use test credentials and leave `--show-secrets` off. Run one case at a time with its own prerequisites.

### Basic authentication on loopback

In two terminals, set `TEST_PASSWORD` to the same temporary value through your secret manager. For this example use 16 to 40 ASCII letters or digits so the password needs no URL escaping. Profile 1 sends credentials over an unencrypted connection. Keep this example on loopback.

Start the station check in the first terminal.

```bash
KIRBY_CSMS_DEFAULT_AUTH_KEY="$TEST_PASSWORD" kirby-csms --listen 127.0.0.1:9000 \
  --security-profile 1 --subprotocol require:ocpp2.0.1 \
  --script conformance/station/v201/security/TC_A_01_CS.toml --report station-auth.json
```

Once the listener starts, connect one idle station in the second terminal.

```bash
OCPP_URL="ws://CP-1:${TEST_PASSWORD}@127.0.0.1:9000/ocpp" kirby-ocpp \
  --id CP-1 --protocol ocpp2.0.1 --no-tui --no-persist
```

The check requires a fresh authenticated boot, an available connector and a startup security event. When the check exits, stop the emulator with Ctrl+C.

To test a CSMS instead, configure it to require Basic authentication for CP-1. Set `OCPP_URL` to its connection URL with the same station ID and URL-encoded password. Run the following command.

```bash
kirby-ocpp --id CP-1 --protocol ocpp2.0.1 --no-tui run \
  --scenario conformance/csms/v201/security/TC_A_01_CSMS.toml --report csms-auth.json
```

This checks that the station sent Basic credentials and the server acknowledged the boot and the status of EVSE 1, connector 1. A pass cannot tell you whether the server would reject other credentials. Use profile 2 with server verification for TLS. For 2.1, replace `v201` with `v21` and `ocpp2.0.1` with `ocpp2.1`.

### Changing a test password

Use a fresh listener and one disposable station with one connector. Both endpoints must use loopback IP addresses such as `127.0.0.1` or `[::1]`. This check can leave the station using the new password even if the script times out.

To run `TC_A_09_CS`, repeat the [two-terminal example](#basic-authentication-on-loopback) with these changes.

1. In the first terminal, set `NEXT_PASSWORD` through your secret manager. Use a different temporary password of 16 to 40 ASCII letters or digits. Start the listener with the new key scoped to CP-1.

   ```bash
   KIRBY_CSMS_DEFAULT_AUTH_KEY="$TEST_PASSWORD" KIRBY_CSMS_NEXT_AUTH_KEY="CP-1=$NEXT_PASSWORD" \
     kirby-csms --listen 127.0.0.1:9000 --security-profile 1 --subprotocol require:ocpp2.0.1 \
     --script conformance/station/v201/security/TC_A_09_CS.toml --report station-change.json
   ```

2. In the second terminal, add `--bootstrap-basic-auth` to the emulator command. Keep the original URL password. The emulator copies it into memory once and removes the credentials from its connection URL. Later connections use the current station password. A simulated power cycle keeps that password. Exiting discards it.

The CSMS sends one `SetVariables` request for `SecurityCtrlr.BasicAuthPassword`. On `Accepted` or `RebootRequired` it switches to the replacement for CP-1. The check requires a fresh authenticated connection. With `RebootRequired`, it also requires an accepted boot and an acknowledged status for EVSE 1, connector 1. Run each update on a new listener with profile 1 or 2, no proxy and `--show-secrets` off.

If the check is cancelled before a valid reply arrives, the listener keeps the original password. The station can still apply an update it received before cancellation. Restart both test processes before retrying. Authentication checks require the WebSocket subprotocol that matches `--protocol`.

To check a CSMS, use the same initial URL and run `kirby-ocpp --id CP-1 --protocol ocpp2.0.1 --no-tui --bootstrap-basic-auth run --scenario conformance/csms/v201/security/manual/TC_A_09_CSMS.toml`. When prompted, have the CSMS send the replacement and switch to it on acceptance. The emulator checks that it can reconnect with the new password and complete a fresh boot. The check cannot establish whether the CSMS still accepts the old password. Keep the password out of `--var` and hook output.

### Other OCPP 2.x checks

The station scripts are in `conformance/station/v201/security/` and `v21/security/`. Start the listener first and run one case at a time.

- On lab hardware, select `TC_A_01_CS`, `TC_A_10_CS`, `TC_A_11_CS`, `TC_A_12_CS`, `TC_A_14_CS`, `TC_A_15_CS` or `TC_A_23_CS` with the matching setup. Make sure you can restore the original credentials and certificates.
- Use a fresh simulator for scripts tagged `simulator`. With `kirby-ocpp`, use `--no-persist` and stop it after each run. These checks can change a password, a network slot or the certificate store.

| Case | What to set up and what to expect |
| --- | --- |
| `TC_A_09_CS` | [Change a test password](#changing-a-test-password) and verify that the station reconnects. |
| `TC_A_10_CS` | On profile 1 or 2, the station must reject an empty password, reconnect with its old one and boot after a reset. Use a provisioned station password. A URL password can take precedence over a stored one. |
| `TC_A_11_CS` | Use a test station on profile 3. Configure a [signing CA](csms.md#signing-ca) trusted by both peers. The station must accept the signed certificate and present that exact leaf on a new mutual TLS connection. If it stays connected for three seconds, the CSMS closes the original connection to let the station reconnect. |
| `TC_A_12_CS` | Use a V2G signing CA trusted by the station. The script [reads the full inventory](scenarios.md#checking-certificate-requests) and checks renewal for every `ISO15118Ctrlr.SeccId`. With `kirby-ocpp`, set a nonempty `SeccId` before the run. |
| `TC_A_14_CS` | Use profile 3 without automatic signing. The station must reject the invalid test chain and report `InvalidChargingStationCertificate`. On 2.1 the script echoes `requestId` when the station supplies it. |
| `TC_A_15_CS` | Use [mutual TLS](#tls-and-mtls-how-to) with profile 3 and no renewal in progress. The server triggers a signing request, rejects the request and clears its response rule. |
| `TC_A_20_CS`, `TC_A_21_CS` | Use profile 1 and a second TLS listener at `secondary_url`. Start with only `primary_slot` in the priority list and a free `spare_slot`. A_20 needs no installed CSMS root or custom CA. A_21 needs that listener's CSMS root and no client certificate. The station must refuse to activate the spare slot. |
| `TC_A_22_CS` | Start on profile 3 with a free `slot` and a second test listener at `secondary_url`. The station must reject a profile 1 configuration and stay on profile 3. |
| `TC_A_23_CS` | Use the same setup as A_11. The script sets the signing retry interval to one second with one doubling, checks both retries and delivers all three certificates. The station must accept at least one. Cleanup restores the retry settings. |
| `TC_B_45_CS`, `TC_B_46_CS`, `TC_B_49_CS` | Use a fresh profile 2 simulator with `--no-persist --bootstrap-basic-auth --reconnect-initial-ms 1000`, a trusted `--tls-ca` and one idle EVSE. Start on slot 0 with priority `0` at `wss://127.0.0.1:9000/ocpp`. Match the listener port. Disable proxying and secret logging. Each [profile change](scenarios.md#checking-a-network-profile-change) overwrites slot 1. B_46 sets two attempts per slot. B_49 sets one and disables jitter and doubling. |
| `TC_B_100_CS`, `TC_B_105_CS`, `TC_B_107_CS` | On 2.1, use a fresh profile 2 simulator on a loopback IP with `--no-persist` and `--bootstrap-basic-auth`. Disable secret logging and proxying. Start with only slot 0 active and priority `0`. Each check [generates a password](scenarios.md#checking-the-device-inventory) and overwrites slot 1 in memory. `spare_port` defaults to 9001. B_100 checks every advertised slot. B_105 and B_107 require at least nine reads per request and ten or nine writes respectively. B_107 restores priority. Restart the simulator after each check. |
| `TC_B_108_CS`, `TC_B_112_CS`, `TC_B_113_CS` | On 2.1, [prepare the network slots](#prepare-the-network-slots) on a fresh profile 3 simulator. B_108 protects both slots in the priority list. B_112 and B_113 test a lower security profile on a spare slot. |
| `TC_M_09_CS` | Use profile 2 or 3 with `--additional-root-certificate-check`. Start with only the test CSMS root from `TC_M_01_CS`. The station must reject an unrelated replacement and keep the original root. |
| `TC_M_15_CS` | Use one station-wide SECC and a V2G signing chain with one to four intermediate CAs followed by the self-signed root. The script sets `ISO15118Ctrlr.SeccId` to `secc_id` (default `TEST-SECC`), verifies the renewed chain in the inventory and restores the ID. The certificate stays installed. |
| `TC_M_23_CS` | Use a fresh profile 3 simulator on direct loopback with a test signing CA trusted by the listener. Disable proxying and secret logging. The check installs the signing root if the CSMS root store is empty. It renews the station certificate and tries to delete only that new leaf. The station must refuse. |
| `TC_M_101_CS` | On 2.1, start a simulator with an empty inventory and ISO 15118-20 support. The script installs an OEM root, checks its type and hash, removes it and requires an empty inventory again. |

#### Prepare the network slots

For B_108, use the [test certificates](#tls-and-mtls-how-to) and start these commands in separate terminals. The setup script checks that only slot 0 is in use and slot 1 has an empty URL and profile 0. It adds a mutual TLS fallback in slot 1 and sets priority to `0,1`. Both message timeouts must differ from 123 seconds.

```bash
kirby-csms --listen 127.0.0.1:9000 --security-profile 3 --subprotocol require:ocpp2.1 \
  --tls-cert server.pem --tls-key server.key --tls-client-ca ca.pem \
  --fail-fast --script conformance/setup/v21/seed-mtls-fallback.toml \
  --script conformance/station/v21/security/TC_B_108_CS.toml
```

```bash
kirby-ocpp --url wss://127.0.0.1:9000/ocpp --id CP-1 --protocol ocpp2.1 --no-tui \
  --tls-server-name localhost --tls-ca ca.pem --tls-cert cp1.pem --tls-key cp1.key --no-persist
```

For B_112 or B_113, omit the entire `--fail-fast --script conformance/setup/v21/seed-mtls-fallback.toml` line and replace `TC_B_108_CS` with the case ID. Restart the emulator for each run. Its defaults leave slot 1 spare, priority at `0` and downgrades disabled. B_112 uses `secondary_url`, which defaults to `wss://127.0.0.1:9001/ocpp`. B_113 writes only the security profile of slot 1.

#### Prepare the CSMS root

For M_09, use the [test certificates](#tls-and-mtls-how-to) to start the listener and emulator in separate terminals. The first script installs the public test root only on an empty simulator. For OCPP 2.1, replace `v201` with `v21` in both paths and `ocpp2.0.1` with `ocpp2.1` in both commands.

```bash
kirby-csms --listen 127.0.0.1:9000 --security-profile 3 --subprotocol require:ocpp2.0.1 \
  --tls-cert server.pem --tls-key server.key --tls-client-ca ca.pem \
  --fail-fast --script conformance/setup/v201/seed-csms-root.toml \
  --script conformance/station/v201/security/TC_M_09_CS.toml
```

```bash
kirby-ocpp --url wss://127.0.0.1:9000/ocpp --id CP-1 --protocol ocpp2.0.1 --no-tui \
  --tls-server-name localhost --tls-ca ca.pem --tls-cert cp1.pem --tls-key cp1.key \
  --no-persist --additional-root-certificate-check
```

#### Check certificates

Leave frame history enabled and run one signing request at a time. Use separate runs for checks that require different CA settings. The scripts validate the CSR signature and key and match the response to the request. [Certificate checks in scripts](scenarios.md#checking-certificate-requests) lists the supported keys.

#### Check a CSMS

The other CSMS security scenarios are in `conformance/csms/v201/security/manual/` and `v21/security/manual/`. Start a fresh emulator for each. Use the prompts or [an operator hook](scenarios.md#unattended-manual-actions).

- `TC_A_09_CSMS` needs a fresh loopback station with `--bootstrap-basic-auth`. Follow [Changing a test password](#changing-a-test-password).
- `TC_A_10_CSMS` needs the same setup as `TC_A_01_CSMS` with one connector. Send only the requested `SetVariables` call. The emulator rejects that update, checks a heartbeat and reconnects with its original password. The CSMS must acknowledge the new boot and status.
- `TC_A_11_CSMS` needs mutual TLS on profile 3. Supply the public CSMS test root as `--var csms_root_certificate="$CSMS_ROOT_PEM"`. Start with a client certificate supplied through TLS settings, no stored station certificates and no renewal in progress. Have the CSMS install the root and sign the requested key. The station must reconnect with that leaf and receive a heartbeat reply.
- `TC_A_12_CSMS` needs an ISO 15118 test backend. Supply its public V2G test root as `--var v2g_root_certificate="$V2G_ROOT_PEM"`, including both PEM delimiters. Have the CSMS install that root and sign the requested key with it or a subordinate CA. Set `secc_id`, `country` and `organization` to match the test setup. The check waits for the station to install the returned chain. Allow `--timeout 120`.
- `TC_A_14_CSMS` needs a CSMS that can send a deliberately invalid test chain. Disable automatic signing. The station must report the rejected certificate and the CSMS must acknowledge the event.

### OCPP 1.6J checks

Use `--tag security` with `kirby-csms --script DIR` or `kirby-ocpp suite DIR`. Each command reads only the selected directory. The report names the check and lists the Security Whitepaper requirements it exercises.

| Directory under `conformance/` | Prerequisites |
| --- | --- |
| `station/v16/` | No manufacturer roots, at least one free certificate slot and no log upload in progress. The station rejects a malformed certificate and reports its idle log status. |
| `station/v16/manual/` | Enable automatic reconnect and simulate a tamper event while offline. |
| `csms/v16/` | Isolate alerts. The emulator sends a simulated maintenance login event. |
| `csms/v16/manual/` | Trigger a log status report while idle. |
| `station/v16/simulator/`, `csms/v16/manual/simulator/` | Use only simulators that never transfer files or install firmware. The checks use reserved `.invalid` addresses for a simulated log upload and a firmware rejection. |

## Station certificate flow

Charge point certificate (profile 3, or any time a CSMS wants a new one):

1. **Request.** The station creates an ECDSA P-256 key and a CSR (`CN` = charge point id, `O` = `CpoName` or `kirby-ocpp`) and sends `SignCertificate`. Triggers: the emulator's Station tab action `C` ("Request certificate"), `Command::RequestCertificate`, or the CSMS command `ExtendedTriggerMessage` with `SignChargePointCertificate`.
2. **Sign.** `kirby-csms` records the CSR and answers `Accepted`. With `--signing-ca-cert` and `--signing-ca-key` it normally signs the CSR at once and sends `CertificateSigned` itself (step 3), see [Signing CA](csms.md#signing-ca). Otherwise sign it externally, for example `openssl x509 -req -in csr.pem -CA ca.pem -CAkey ca.key -CAcreateserial -days 30 -out cp1.pem`, and keep the CN equal to the station id if profile 3 will be used.
3. **Install.** Send `CertificateSigned` (`X` in the CSMS terminal UI, PEM chain; `sign_certificate` with a signing CA). The station answers `Accepted` only if a request is pending, the chain parses, fits `CertificateSignedMaxChainSize` (default 10 000 bytes), is linked (each certificate signed by the next), every certificate is currently valid and the leaf carries the pending public key. Otherwise it answers `Rejected` and raises an `InvalidChargePointCertificate` security event. Chain trust and the leaf Common Name are not verified.
4. **Use.** After `Accepted` the station reconnects and, under profile 3, presents the new certificate.
5. **Back-off.** If no `CertificateSigned` arrives within `CertSigningWaitMinimum` seconds the same CSR is sent again, then after twice, four times, ... that wait. `CertSigningRepeatTimes` counts the doublings, so `CertSigningRepeatTimes + 1` repeats are sent (with 1: after the wait and after twice the wait), then the station gives up until a new request. The series is runtime state and a restart forgets it.
6. **Renewal.** The old chain and key are kept.
   - Under profile 3 the new certificate is tried first; a failed attempt switches to the other certificate, alternating without end (`A02.FR.28`). The client certificate and the Central System root each switch only on failures of their own kind (a server-certificate error never flips the client certificate): at once after a refusal (TLS client-certificate alert, HTTP 401/403 upgrade answer, connection closed or reset right after the TLS handshake), and after 3 failed attempts in a row for anything else (timeout, refused TCP, DNS), so a short outage does not flip the choice constantly.
   - The first successful connection with the new certificate discards the other one. A success with the old one discards the new certificate (and queues `DiscardedRenewedClientCertificate`) only if the new one was refused at least once (a runtime flag); after a plain outage both are kept and the next attempt tries the new one again.

Root certificates:

- `InstallCertificate` (`I`): `CentralSystemRootCertificate` or `ManufacturerRootCertificate`, one PEM per call, at most 5500 characters, at most `CertificateStoreMaxLength` (default 8) in total. Only currently valid self-signed roots are accepted; anything else is `Rejected`, including a full store. Installing the same root twice is `Accepted` and changes nothing.
- `GetInstalledCertificateIds` (`L`): answers SHA-256 hash data (OCSP CertID rules: hash of the issuer name DER and of the issuer key bits, serial in lowercase hex).
- `DeleteCertificate` (`d`): accepts SHA-256/384/512 hash data. With `SecurityProfile` 2 or 3 the last Central System root cannot be deleted (`Failed`); this follows `M04.FR.06` and keeps a station from locking itself out of TLS.
- `--additional-root-certificate-check` (emulator; read-only key `AdditionalRootCertificateCheck` in 1.6, `SecurityCtrlr` variable in 2.x): a new Central System root must then be signed by the installed one; the old root stays as fallback until a TLS connection with the new one succeeds.
- Response rules on the emulator can target the four certificate commands (`reject` answers `Rejected`, `Failed`, `NotFound` and `Rejected` respectively).

### OCPP 2.x certificates

The 2.0.1 and 2.1 station follows the same flow with the 2.x messages; the full rules are in [OCPP 2.0.1 conformance](OCPP_2.0.1_CONFORMANCE.md#certificates).

- Requests come from `TriggerMessage` (`SignChargingStationCertificate`, `SignV2GCertificate`, `SignCombinedCertificate`), the `request_certificate` step (optional `certificate_type`) and a client certificate that expires within 30 days. The CSR of the charging station certificate has the station id as Common Name and `SecurityCtrlr.OrganizationName` as organization, so a `kirby-csms` [signing CA](csms.md#signing-ca) signs it. A V2G request needs `ISO15118Ctrlr.SeccId`.
- The back-off is the 1.6 one, with `SecurityCtrlr.CertSigningWaitMinimum` and `CertSigningRepeatTimes`.
- `CertificateSigned` must match a pending key; with a `CSMSRootCertificate` (or, for the V2G certificate, a `V2GRootCertificate`) installed the chain must lead to it. On 2.1 the `requestId` must be one the station sent.
- On `wss` the stored certificate is the client certificate and takes precedence over `--tls-cert`; a new one is used at once (the station reconnects and keeps its registration). The old/new alternation and `DiscardedRenewedClientCertificate` work as in 1.6.
- `InstallCertificate` takes the five 2.x root kinds (`OEMRootCertificate` on 2.1 only), at most 8 in total; the installed `CSMSRootCertificate`s are TLS trust anchors next to `--tls-ca`. `DeleteCertificate` may delete the last CSMS root (the OCPP 2.x remark), never the charging station or V2G certificate.
- Keys are in `<id>.station2.secrets.json` only; the certificates in the state file.

## Security events

- The emulator sends `SecurityEventNotification` once registered, queues events while offline (at most 100, persisted, oldest dropped) and re-sends them in order after the next accepted boot. An error answer from the CSMS drops the event.
- Emitted automatically: `StartupOfTheDevice`, `ResetOrReboot`, `ReconfigurationOfSecurityParameters`, `InvalidChargePointCertificate`, `FailedToAuthenticateAtCentralSystem` (HTTP 401/403 on the upgrade), `InvalidCentralSystemCertificate`, `InvalidTLSVersion`, `InvalidTLSCipherSuite`, `DiscardedRenewedClientCertificate`, `InvalidFirmwareSignature`, `InvalidFirmwareSigningCertificate` and `FirmwareUpdated`. The four connection-failure events are queued once per series of failed attempts.
- `SettingSystemTime`, `MaintenanceLoginAccepted` and `MaintenanceLoginFailed` are never emitted automatically (no clock changes, no local maintenance interface). Any of the 21 whitepaper event types can be sent by hand: the `S` action on the emulator's Station tab (pick a type, optional techInfo) or `Command::SendSecurityEvent`.
- On the CSMS, `e` shows the last 100 events of the selected station; `techInfo` control characters are replaced.

## GetLog and signed firmware

Both are simulated on the emulator: nothing is uploaded or downloaded.

- **`GetLog`:** `remoteLocation` must be an absolute URL with a host and scheme ftp, ftps, http, https or sftp, else `Rejected`. `Accepted` carries a generated `filename`. The reply comes first, then `LogStatusNotification` `Uploading` and `Uploaded` (100 ms apart) with the `requestId`. A diagnostics-failure knob selects `UploadFailure`, with at most 5 retries. A `GetLog` while an upload runs is `AcceptedCanceled`.
- **`SignedUpdateFirmware`:** `location` must be an ftp/ftps/http/https/sftp URL, else `Rejected`; `signingCertificate` must parse and be currently valid, else `InvalidCertificate` (plus an `InvalidFirmwareSigningCertificate` event).
  - If a `ManufacturerRootCertificate` is installed, a certificate of the PEM must be that root or name it as issuer (name comparison only, no signature check).
  - The reply is followed by `SignedFirmwareStatusNotification`: `[DownloadScheduled]`, `Downloading`, `Downloaded`, `SignatureVerified`, `[InstallScheduled]`, `Installing`, `InstallRebooting`, `Installed`.
  - The firmware outcome knob selects failures (`DownloadFailed`, `InstallationFailed`, `InvalidSignature`, `InstallVerificationFailed`). The signature is never verified for real and the emulator does not restart on `InstallRebooting`.
- Response rules on the emulator can target `GetLog`, `ExtendedTriggerMessage` and `SignedUpdateFirmware` (`reject` answers `Rejected`).
- The CSMS shows the reported statuses per station (Station pane, `l` / `S` results).

## Secrets storage

The emulator keeps secrets out of its main state file `<state dir>/<id>.station.json`. They live next to it in `<id>.station.secrets.json`, mode `0600` on Unix:

- the private key of the charge point certificate, the key of the previous certificate and the key of a pending certificate request;
- the `AuthorizationKey`.

The 2.x station keeps its secrets in `<id>.station2.secrets.json` the same way: `SecurityCtrlr.BasicAuthPassword`, the certificate keys, the 2.1 `WebPaymentsCtrlr.SharedSecret` and the Basic Auth passwords of the network profiles (the profiles themselves, with URLs stripped of credentials, are in the state file).

Certificates (public) are in the main file. The secrets file is never part of logs or snapshots (the snapshot shows `********`). `--no-persist` disables both loading and saving; `--state-dir` moves both files. The file format changes only together with a `STORE_VERSION` bump (9 now). Persistence details: [emulator.md](emulator.md).

## Redaction and --show-secrets

- **`AuthorizationKey`.** The value of a `ChangeConfiguration` CALL for `AuthorizationKey` is replaced by `***` in recorded frames on both tools: terminal UI logs, `--json`, `--log-file`, history, and scenario and script matching. Reply payloads and CALLERROR details get the same recursive redaction, including `GetConfiguration` results that echo the key: a `value` beside a case-insensitive `key = AuthorizationKey` is masked, unrelated values are kept. The wire is unaffected. Other CALL actions (for example `DataTransfer`) are recorded as received.
- **OCPP 2.x device-model secrets** get the same treatment: the values of the `BasicAuthPassword` variables of the `SecurityCtrlr` and `NetworkConfiguration` components, of `NetworkConfiguration.VpnPassword`, `VpnKey`, `SimPin` and `ApnPassword`, and of `WebPaymentsCtrlr.SharedSecret` are replaced by `***` in `SetVariables` requests (`attributeValue`), `GetVariables` results (`attributeValue`) and `NotifyReport` requests (`value` of every attribute type: Actual, Target, MinSet, MaxSet). Component and variable names match case-insensitively; component and variable instances and the EVSE qualifier are ignored. In a batch only the secret entries are masked. The same rule covers `NotifyEvent.actualValue`, any variable named `AuthorizationKey` and individual `WriteOnly` values in a report. The secret fields of `SetNetworkProfile.connectionData` (`apn.apnPassword`, `apn.simPin`, `vpn.password`, `vpn.key` and, on OCPP 2.1, `basicAuthPassword`) are masked the same way. Schema diagnostics for a payload that holds such a value report the path and keyword only, never the value.
- **Recordings** written by `--record` (either tool) are redacted by the recorder, whatever `--show-secrets` says: the same `AuthorizationKey` masking applies to every frame and command in the file, and the password of any `scheme://user:password@host` URL in a payload string becomes `***`, wherever the URL sits in the string (a bare value, `key=value` text, several URLs, a long string). The file is created `0600` and never overwritten without `--record-overwrite`. `replay` never sends a payload that holds a masked value; `kirby-csms --replay` refuses the whole recording when a CALL it would send holds one, and never sends a recorded transaction id. A recording still holds idTags, station ids and the content of other payloads, so treat it like the `--log-file`.
- **Malformed frames** use the same recursive masking when their text is valid JSON. Invalid JSON is replaced by `<redacted: invalid JSON>` unless `--show-secrets` is set.
- **`--show-secrets`** (`OCPP_SHOW_SECRETS` / `KIRBY_CSMS_SHOW_SECRETS`) keeps the real value in those places, except in recordings. Use it only for debugging; logs then contain the key.
- Schema errors for `AuthorizationKey` never quote the value, and `Debug` output of the configuration registry and the CSMS security policy masks keys.
- `kirby-csms --auth-key` is not hidden from the process list. Use the environment or a key file instead.

## Control APIs

The HTTP control APIs of `kirby-csms` and `kirby-ocpp` (`--api-listen`, `--web`) have their own listener and certificate, separate from the station listener and from the security profiles above. Both use the same model:

- Without a token the API listens on loopback only and refuses browser-like requests (`Origin`, `Sec-Fetch-Site: cross-site`, a non-loopback `Host`), except the web UI's own page.
- `--api-token` or `--api-token-file` requires `Authorization: Bearer TOKEN` on every request.
- `--api-tls-cert` and `--api-tls-key` serve HTTPS (TLS 1.2 and 1.3); `--api-tls-client-ca` also requires a client certificate from every API client.
- A non-loopback `--api-listen` needs a token and TLS; otherwise the process exits with code 2 before binding.
- Failed or silent TLS handshakes are dropped without a log line, limited to 5 s each and 64 at a time. The permissions of the API TLS key file are not checked; keep it `0600`.

Rules, the start matrix and examples: [Auth model](api.md#auth-model) and [TLS](api.md#tls); the emulator API: [emulator-api.md](emulator-api.md).

## Known deviations

Intentional or open points; see [OCPP_1.6J_CONFORMANCE.md](OCPP_1.6J_CONFORMANCE.md) for the complete list.

| Item | Behavior |
| --- | --- |
| OCPP-J 1.6 section 6.2.2 hex key | The emulator sends the `AuthorizationKey` text as the password by default (the OCPP 2.0.1 form) and non-hex printable keys are accepted; `--authorization-key-encoding hex` sends the decoded bytes the 1.6 text defines |
| A05.FR.03 | An installed Central System root is not required for profile 2 or 3 (public CA setups are legitimate) |
| Leaf CN | No Common Name check on the `CertificateSigned` leaf (the whitepaper CN is the serial number, the CSR uses the station id) |
| A02.FR.28 and neighbors | Old/new certificate alternation: refusals switch at once, other failures after 3 in a row; a server that accepts both certificates keeps both until the new one is refused once; the refusal flag is not persisted, so after a restart a success with the old certificate keeps both |
| Store full | `InstallCertificate` answers `Rejected` (as OCPP 2.0.1); the whitepaper text is ambiguous |
| Last root | `DeleteCertificate` of the last Central System root is `Failed` only under profile 2 or 3 |
| Profile 2 | The station does not require TLS verification to be on (`--tls-skip-verify` still works) |
| CSMS keys | No eviction of station records (`forget()` only); the default listener is unauthenticated (profile 0), so a peer can replace a live station by connecting with the same id; `--auth-key` is visible in `ps` |
| Firmware and logs | Simulated; signatures are not verified, no `RevokedCertificate`, a canceled signed update sends no further status |

## Related pages

- [csms.md](csms.md): the central system
- [emulator.md](emulator.md): the charge point
- [api.md](api.md): the HTTP control API and its auth model
- [configuration.md](configuration.md): flags and environment variables
- [OCPP_1.6J_CONFORMANCE.md](OCPP_1.6J_CONFORMANCE.md): full conformance notes
- [architecture.md](architecture.md): where the security code lives
