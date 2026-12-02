# Security

How to test connection security with `kirby-csms` and `kirby-ocpp`: security profiles 0 to 3, TLS and mutual TLS, Basic Auth keys, certificate management, security events, log upload and signed firmware (OCPP 1.6 Security Whitepaper edition 4 and the OCPP 2.x equivalents), and how the HTTP control APIs are protected. These are test tools: the station simulates uploads and firmware, and the CSMS signs certificates only with a test CA given on the command line ([Signing CA](csms.md#signing-ca)).

Contents: [Profiles](#profiles) · [TLS and mTLS how-to](#tls-and-mtls-how-to) · [CSMS side](#csms-side) · [Emulator side](#emulator-side) · [Basic Auth and AuthorizationKey](#basic-auth-and-authorizationkey) · [Station certificate flow](#station-certificate-flow) · [Security events](#security-events) · [GetLog and signed firmware](#getlog-and-signed-firmware) · [Secrets storage](#secrets-storage) · [Redaction and --show-secrets](#redaction-and---show-secrets) · [Control APIs](#control-apis) · [Known deviations](#known-deviations) · [Related pages](#related-pages)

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

Generate a test PKI with openssl. The station id here is `CP-1`; the server certificate needs a SAN matching the host the station connects to.

```sh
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
- OCPP-J 1.6 section 6.2.2 defines the Basic Auth password as the bytes the hexadecimal `AuthorizationKey` encodes: for the charge point `AL1000` and the key `0001020304050607FFFFFFFFFFFFFFFFFFFFFFFF` the header is `Authorization: Basic QUwxMDAwOgABAgMEBQYH////////////////`. OCPP 2.0.1 (A00.FR.205, A00.FR.304) sends the password as literal UTF-8 text instead.
- **Emulator.** `--authorization-key-encoding literal|hex` (`OCPP_AUTHORIZATION_KEY_ENCODING`, key `authorization_key_encoding` in the `[tls]` table of a configuration file) selects the form. `literal` is the default and sends the key text as the password, so it deviates from OCPP-J 1.6 for hexadecimal keys; use `hex` to interoperate with a Central System that follows the 1.6 text.
- With `hex` the configuration key accepts only an even number of hexadecimal digits (either case, 16 to 40 characters, so 8 to 20 bytes); any other value is `Rejected` for `ChangeConfiguration` and refused for the local `SetConfiguration`, and the old key stays. A stored key that is not valid hex (for example saved under `literal`) makes every connection attempt fail with an error that does not show the key, retried with the usual backoff; the secrets file is left unchanged. `hex` applies to the `AuthorizationKey` of OCPP 1.6J only, never to a password written in the URL.
- The key is percent-encoded when it is placed into the connection URL, so a `%` in the charge point id or the key reaches the wire as typed. A password in the `--url` userinfo is different: it is percent-decoded, so write a literal `%` as `%25` there, and `%XX` gives one raw byte.
- **CSMS.** It accepts both forms for OCPP 1.6J sessions, without a switch: the password equal to the configured key text, or equal to the bytes of that key when it is nonempty, even-length hexadecimal text. Sessions of other OCPP versions accept only the literal text. Both comparisons are byte for byte and constant time.
- Changing the key with `ChangeConfiguration` under profile 1 or 2 reconnects the station, so the CSMS-side key must be updated in step with it.
- After a restart the key comes from the station's secrets file, see [Secrets storage](#secrets-storage). With `--no-persist` it is not kept.

## Station certificate flow

Charge point certificate (profile 3, or any time a CSMS wants a new one):

1. **Request.** The station creates an ECDSA P-256 key and a CSR (`CN` = charge point id, `O` = `CpoName` or `kirby-ocpp`) and sends `SignCertificate`. Triggers: the emulator's Station tab action `C` ("Request certificate"), `Command::RequestCertificate`, or the CSMS command `ExtendedTriggerMessage` with `SignChargePointCertificate`.
2. **Sign.** `kirby-csms` records the CSR and answers `Accepted`. With `--signing-ca-cert` and `--signing-ca-key` it signs the CSR at once and sends `CertificateSigned` itself (step 3), see [Signing CA](csms.md#signing-ca). Otherwise sign it externally, for example `openssl x509 -req -in csr.pem -CA ca.pem -CAkey ca.key -CAcreateserial -days 30 -out cp1.pem`, and keep the CN equal to the station id if profile 3 will be used.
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
- **OCPP 2.x device-model secrets** get the same treatment: the values of the `BasicAuthPassword` variables of the `SecurityCtrlr` and `NetworkConfiguration` components, of `NetworkConfiguration.VpnPassword`, `VpnKey` and `ApnPassword`, and of `WebPaymentsCtrlr.SharedSecret` are replaced by `***` in `SetVariables` requests (`attributeValue`), `GetVariables` results (`attributeValue`) and `NotifyReport` requests (`value` of every attribute type: Actual, Target, MinSet, MaxSet). Component and variable names match case-insensitively; component and variable instances and the EVSE qualifier are ignored. In a batch only the secret entries are masked. The secret fields of `SetNetworkProfile.connectionData` (`apn.apnPassword`, `apn.simPin`, `vpn.password`, `vpn.key` and, on OCPP 2.1, `basicAuthPassword`) are masked the same way. Schema diagnostics for a payload that holds such a value report the path and keyword only, never the value.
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
