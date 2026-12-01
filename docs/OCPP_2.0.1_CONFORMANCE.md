# OCPP 2.0.1 conformance notes

Coverage of `kirby-ocpp --protocol ocpp2.0.1` (the station) and of `kirby-csms` for OCPP 2.0.1 sessions. For OCPP 1.6J see [OCPP_1.6J_CONFORMANCE.md](OCPP_1.6J_CONFORMANCE.md).
- The station is an emulator for testing a CSMS, not a certified charge station; it is not OCA-certified and deliberately simulates hardware (no real metering, firmware or file transfer).
- Where the specification and the 1.6 emulator differ, the 2.0.1 station follows the specification; deviations are listed in [Known deviations](#known-deviations).

Summary: the catalog holds 64 actions (24 only the station sends, 39 only the CSMS sends, `DataTransfer` in both directions). Of these 29 are fully implemented, 5 partly, 1 is simulated and 29 are not implemented. The two tables below list 65 rows because `DataTransfer` appears in both directions; it is counted once, as full.

Legend: **full** = implemented as specified for emulator purposes; **partial** = implemented for common cases, see notes; **simulated** = the messages are real, the underlying action (power flow, connector lock) is not; **not implemented** = the station never sends the message, or answers the CSMS CALL with `NotSupported`.

Validation: the 128 official 2.0.1 schemas (JSON Schema draft-06) are embedded in the build. Outgoing and incoming CALL and CALLRESULT payloads are validated against them. An incoming CALL that fails validation, or that is schema-valid but does not decode into the typed request, gets a CALLERROR (`OccurrenceConstraintViolation`, `TypeConstraintViolation`, `PropertyConstraintViolation` or `FormatViolation`, the 2.0.1 spelling). Behavior is covered by the unit and integration tests in `crates/kirby-ocpp-core` and `crates/kirby-ocpp/tests`, driven by the in-process mock CSMS in `crates/kirby-ocpp-testkit`.

Contents: [Profiles](#profiles) · [Station to CSMS](#station-to-csms) · [CSMS to station](#csms-to-station) · [Device model](#device-model) · [Transactions](#transactions) · [Testing aids](#testing-aids-deliberate-non-conformance) · [Known deviations](#known-deviations) · [Known limits](#known-limits) · [Conformance scenarios](#conformance-scenarios) · [CSMS side](#csms-side-kirby-csms)

## Profiles

Functional blocks of OCPP 2.0.1 Part 2 (the numbers are the use-case letters):

| Block | Status |
| --- | --- |
| A Security | partial: Basic Auth (profile 1) and TLS (profiles 2 and 3) at the transport; certificate requests and `CertificateSigned` (A02, A03, with the key rotation and the `SignCertificate` back-off), the security events of A04 with a persisted outbox; no security profile change (A05) and no security log (A04.FR.04), see [Certificates](#certificates) |
| M Certificate Management | partial: `InstallCertificate`, `DeleteCertificate`, `GetInstalledCertificateIds` (M03 to M05), `GetCertificateStatus` for the V2G chain (M06), `Get15118EVCertificate` on command (M01, M02); see [Certificates](#certificates) |
| B Provisioning | full for boot, `GetVariables`, `SetVariables`, `GetBaseReport`, `GetReport` (B08), `Reset` (station level) |
| C Authorization | full for `Authorize`, the cache and the Local Authorization List (C13, C14) |
| D Local Authorization List Management | full: `SendLocalList` (full and differential), `GetLocalListVersion`, `LocalAuthListCtrlr`; the list survives a restart |
| E Transactions | full for `TransactionEvent`, offline queue and `GetTransactionStatus` (see deviations) |
| F Remote Control | `RequestStartTransaction`, `RequestStopTransaction`, `TriggerMessage` (partial), `UnlockConnector` (simulated) |
| G Availability | full for `ChangeAvailability`; connector status through `StatusNotification` |
| H Reservation | full: `ReserveNow` (H01, a specific EVSE or any EVSE), `CancelReservation` (H02), use of a reserved EVSE (H03), `ReservationStatusUpdate` `Expired` and `Removed` (H04); `ReservationCtrlr`; reservations survive a restart |
| I TariffAndCost, J MeterValues | `MeterValues` and the metering inside `TransactionEvent`; no tariff and cost messages |
| K Smart Charging | partial: `SetChargingProfile` (K01), `ClearChargingProfile` (K10), `GetChargingProfiles` (K09), `GetCompositeSchedule` (K08), a `TxProfile` in `RequestStartTransaction` (K05), external limits (K11 to K13, driven by the `set_external_limit` and `clear_external_limit` commands and the scenario steps `external_limit` and `clear_external_limit`); `SmartChargingCtrlr`; profiles survive a restart. `ChargingRateChanged` events for external limits (K11.FR.04, K13.FR.03). Not implemented: ISO 15118 (K15 to K17), `ChargingRateChanged` events for other rate changes (K01.FR.61, a MAY), no offline-specific behavior beyond the stored profiles (K06, K07), see [Smart charging](#smart-charging) |
| L Firmware Management, M ISO 15118, N Diagnostics, O Display Message, P DataTransfer | `DataTransfer` only; the rest is not implemented |

## Station to CSMS

| Action | Status | Notes |
| --- | --- | --- |
| Authorize | full | Online; offline decision order: `AuthCtrlr.LocalAuthorizeOffline` with the cache, then `OfflineTxForUnknownIdEnabled`. Tokens of type `Central` and `NoAuthorization` need no `Authorize`. |
| BootNotification | full | Sent at power-up and after a reset, not after every reconnect. `Pending` and `Rejected` are repeated after the interval of the answer (or after `max(1 s, HeartbeatInterval)` when that is 0). The reason is `PowerUp`, `RemoteReset`, `ScheduledReset`, `Triggered`, `Unknown` (the `boot` command) or the reason of the last boot that was not accepted. |
| ClearedChargingLimit | full | `chargingLimitSource` `EMS` (and `evseId` above 0) when the simulated external system releases its limit (`clear_external_limit`), see [Smart charging](#smart-charging). |
| DataTransfer | full | Free-form payload. |
| FirmwareStatusNotification | partial | Sent only with status `Idle`, as the answer to `TriggerMessage`. |
| Heartbeat | full | Fixed period (see deviations); the interval of an accepted boot replaces `HeartbeatInterval` when positive (B01.FR.04). |
| LogStatusNotification | partial | Sent only with status `Idle`, as the answer to `TriggerMessage`. |
| MeterValues | full (simulated meter) | Sent outside a transaction on `TriggerMessage` (`AlignedDataCtrlr.Measurands`) and when the meter is advanced by command; never queued offline. Values inside a transaction travel in `TransactionEvent`. |
| NotifyChargingLimit | full | `chargingLimitSource` `EMS` when the simulated external system sets a limit (`set_external_limit`); carries the schedule while `SmartChargingCtrlr.NotifyChargingLimitWithSchedules` is `true`, and `evseId` for an EVSE above 0. |
| NotifyReport | full | Chunked answer to `GetBaseReport` and `GetReport`, one chunk per `ItemsPerMessage`/`BytesPerMessage` limit; a failed chunk abandons the report. |
| ReportChargingProfiles | full | The answer to `GetChargingProfiles`: one message per EVSE and limit source, `tbc` on all but the last; the profiles are the ones that were set, unchanged. A failed message abandons the rest of the report. |
| ReservationStatusUpdate | full | `Expired` at the expiry of a reservation, `Removed` when its EVSE becomes `Faulted` or `Unavailable`; an end while offline is reported after the next accepted boot or reconnect. |
| SecurityEventNotification | full | Sent on command, and by the station itself (A04.FR.01): `StartupOfTheDevice` once per station start and `ResetOrReboot` after every reboot caused by a `Reset`, each after the boot was accepted; and the certificate events `InvalidChargingStationCertificate`, `DiscardedRenewedClientCertificate`, `InvalidCsmsCertificate`, `FailedToAuthenticateAtCsms`, `InvalidTLSVersion` and `InvalidTLSCipherSuite` with a `techInfo` (the connection events once per series of failed attempts). A plain reconnect raises none. An event stays in the outbox until the CSMS answered it (A04.FR.02); one cut short by a closed link is sent again after the reconnect, so the CSMS may see it twice. The outbox (at most 100 events, the oldest dropped) is kept in the state file; an event whose CALL timed out or was answered with an error is dropped. |
| SignCertificate | partial | A02, A03: on `TriggerMessage`, on command and when the client certificate expires within 30 days. A `Rejected` or failed `SignCertificate` is resent like an accepted one (see [Known deviations](#known-deviations)). See [Certificates](#certificates). |
| GetCertificateStatus | partial | M06 for the certificates of the V2G chain that name an OCSP responder, after a V2G certificate was accepted, every seven days and on command; the answer is cached. Not for other certificates. |
| Get15118EVCertificate | partial | M01, M02 on command (`ev_certificate`) with an EXI request given by the user; the station has no ISO 15118 link to an EV. |
| StatusNotification | full | One per connector; all connectors after an accepted boot, and after a reconnect without a boot (all of them when the offline period exceeded `OfflineThreshold`, otherwise those that changed). |
| TransactionEvent | partial | Start and stop points, `seqNo`, offline queue and retries, see [Transactions](#transactions). |
| the other 7 | not implemented | `NotifyCustomerInformation`, `NotifyDisplayMessages`, `NotifyEVChargingNeeds`, `NotifyEVChargingSchedule`, `NotifyEvent`, `NotifyMonitoringReport`, `PublishFirmwareStatusNotification` |

## CSMS to station

Every CALL is answered exactly once. An action without a handler gets CALLERROR `NotSupported`; a name that 2.0.1 does not define gets `NotImplemented`. While the CSMS has rejected the boot, every CALL gets `SecurityError` (B03.FR.08); while the registration is `Pending` the station accepts every action it implements.

| Action | Status | Notes |
| --- | --- | --- |
| CancelReservation | full | `Accepted` removes the reservation and frees its EVSE; an unknown id is `Rejected`. |
| ChangeAvailability | full | Station, EVSE or connector scope; `Scheduled` while a transaction runs on an affected EVSE, applied when it ends; a waiting `Inoperative` at any scope (and its cancellation by `Operative`) is kept in the state file and applied after a restart too; EVSE 0 with a connector id is `Rejected`. |
| ClearCache | full | `Rejected` while `AuthCacheCtrlr.Enabled` is `false`. |
| ClearChargingProfile | full | By `chargingProfileId`, by the criteria `evseId`, `chargingProfilePurpose` and `stackLevel` (all of them must match), or without a selection (every profile). `Unknown` when nothing matches. Constraints of an external system are never cleared (K10.FR.04, FR.08, FR.09). |
| CostUpdated | full | Answered with an empty confirmation. The `totalCost` of an ongoing transaction is kept, as is `totalCost` in a `TransactionEventResponse`; an unknown transaction id changes nothing. |
| DataTransfer | full | Data for the station's own vendor id is accepted and echoed (`messageId` is not interpreted); other vendor ids get `UnknownVendorId`. |
| GetBaseReport | full | `FullInventory`, `ConfigurationInventory` and `SummaryInventory` (the `AvailabilityState` variables only). A second report request (`GetBaseReport` or `GetReport`) while parts of a report are still to be sent is `Rejected`; once the last `NotifyReport` is queued, the next request is accepted without waiting for its answer. |
| GetChargingProfiles | full | The criteria `evseId` (0 is the station's own profiles), `chargingProfilePurpose`, `stackLevel`, `chargingProfileId` and `chargingLimitSource` combine with AND. `Accepted` is followed by `ReportChargingProfiles`; `NoProfiles` (reason `NotFound`) when nothing matches, or (reason `Unspecified`) while parts of an earlier report are still to be sent (once its last `ReportChargingProfiles` is queued, the next request is served). |
| GetCompositeSchedule | full | See [Smart charging](#smart-charging). `Rejected` for an unknown EVSE (`UnknownEVSE`), a rate unit that `SmartChargingCtrlr.RateUnit` does not list (`UnsupportedRateUnit`) or a duration of 0 or less. |
| GetLocalListVersion | full | `0` while no list was sent or while `LocalAuthListCtrlr.Enabled` is `false` (D02.FR.03). |
| GetTransactionStatus | full | With an id: `ongoingIndicator` and `messagesInQueue` for that transaction (an unknown id is not ongoing); without an id only `messagesInQueue`, for the whole queue (E14). |
| GetReport | full | B08: `componentCriteria` (`Active`, `Available`, `Enabled`, `Problem`; one of them must hold) and `componentVariable` both limit the report. A `componentVariable` field that is left out matches everything at its level (B08.FR.20-25): without a variable, every variable of the component; without a variable instance, every instance; without `evse`, the component at every level; an `evse` without `connectorId`, the EVSE and each of its connectors. `Accepted` with the report in `NotifyReport` chunks of `DeviceDataCtrlr.ItemsPerMessage` (GetReport); `EmptyResultSet` when nothing matches; `Rejected` while another report is being sent; more `componentVariable` entries than `ItemsPerMessage` get CALLERROR `OccurrenceConstraintViolation`. |
| GetVariables | full | `Actual` attribute only (`NotSupportedAttributeType` otherwise); `UnknownComponent`, `UnknownVariable`; a write-only variable is `Rejected` with reason `WriteOnly`. More entries than `DeviceDataCtrlr.ItemsPerMessage` (GetVariables) get CALLERROR `OccurrenceConstraintViolation`. |
| RequestStartTransaction | full | Authorizes the token first when `AuthCtrlr.AuthorizeRemoteStart` is `true` (F01.FR.01). The `idToken` is used as received, `additionalInfo` included, in that `Authorize` and in the `TransactionEvent`s of the transaction. A `chargingProfile` must be a valid `TxProfile` without a `transactionId` (K05.FR.02, FR.05: otherwise `Rejected`, reason `InvalidProfile`, `InvalidSchedule` and so on); it is installed for the transaction that the request starts. With `SmartChargingCtrlr.Enabled` `false` the profile is ignored (K05.FR.04). An unknown, unavailable or faulted EVSE is `Rejected`. |
| RequestStopTransaction | full | An unknown transaction id is `Rejected` with reason `UnknownTransaction`. |
| ReserveNow | full | A specific EVSE or any EVSE, with `connectorType` `cType2` when given; a known reservation id is replaced. `Accepted`, or `Occupied`, `Faulted`, `Unavailable` by the state of the targeted EVSEs; `Rejected` while `ReservationCtrlr.Enabled` is `false`, for an unknown EVSE, another connector type or an expiry in the past. The connectors of a held EVSE report `Reserved`; only the reserving `idToken` or its `groupIdToken` starts there, and the first `TransactionEvent` carries the `reservationId`. Reservations are kept in the state file. |
| Reset | partial | `Immediate` and `OnIdle` at station level, see [Reset](#reset). A request with an `evseId` is `Rejected` with reason `UnsupportedParam`. |
| SetChargingProfile | full | See [Smart charging](#smart-charging) for the rules and the reason codes. |
| SendLocalList | full | `Full` and `Differential`. A version of 0 or less, a request over 1000 entries or 262144 bytes, a full update with an entry without `idTokenInfo` or a list over 1000 tokens is `Failed`; a differential update whose version is not above the current one is `VersionMismatch`. A refused update leaves the list unchanged. The list is kept in the state file. |
| SetVariables | full | Type, range and value-list validation; read-only variables are `Rejected` with reason `ReadOnly`. Limit as for `GetVariables`. |
| TriggerMessage | partial | `BootNotification` (`Rejected` once the boot is accepted), `Heartbeat`, `StatusNotification` (needs an EVSE and a connector), `MeterValues`, `TransactionEvent` (`Rejected` without a running transaction), `FirmwareStatusNotification` and `LogStatusNotification` (status `Idle`), `SignChargingStationCertificate`, `SignV2GCertificate` (`Rejected` without `ISO15118Ctrlr.SeccId`, a two-letter `CountryName` or with `V2GCertificateInstallationEnabled` `false`) and `SignCombinedCertificate` (A02, see [Certificates](#certificates)). `PublishFirmwareStatusNotification` is `NotImplemented`; an unknown EVSE is `Rejected`. |
| UnlockConnector | simulated | `Unlocked`, `UnknownConnector`, or `OngoingAuthorizedTransaction` while an authorized transaction runs; no hardware, no transaction is stopped. |
| CertificateSigned | full | A02, A03; see [Certificates](#certificates). |
| DeleteCertificate | full | M04; see [Certificates](#certificates). |
| GetInstalledCertificateIds | full | M03; see [Certificates](#certificates). |
| InstallCertificate | full | M05; see [Certificates](#certificates). |
| SetNetworkProfile | partial | B09; see [Network profiles](#network-profiles). APN and VPN data are `Rejected`. |
| the other 13 | not implemented | `NotSupported`: `ClearDisplayMessage`, `ClearVariableMonitoring`, `CustomerInformation`, `GetDisplayMessages`, `GetLog`, `GetMonitoringReport`, `PublishFirmware`, `SetDisplayMessage`, `SetMonitoringBase`, `SetMonitoringLevel`, `SetVariableMonitoring`, `UnpublishFirmware`, `UpdateFirmware` |

### Smart charging

The CSMS shapes the power with charging profiles. The limit math is the one of the 1.6 emulator ([OCPP_1.6J_CONFORMANCE.md](OCPP_1.6J_CONFORMANCE.md)); a 2.x profile is converted to it for evaluation. The raw profile is kept and reported back unchanged, so fields the station does not evaluate survive.

`SetChargingProfile` is `Accepted` or `Rejected` with a `reasonCode`; the first rule that fails decides.

| Rule | `reasonCode` |
| --- | --- |
| The EVSE does not exist (EVSE 0 is the station) | `UnknownEVSE` |
| Purpose `PriorityCharging` or `LocalGeneration` that `SmartChargingCtrlr.SupportedAdditionalPurposes` does not list (2.1, K01.FR.120) | `UnsupportedPurpose` |
| Purpose `ChargingStationExternalConstraints`: only an external system sets it (K01.FR.22) | `InvalidProfile` |
| Kind `Dynamic` (2.1) | `UnsupportedKind` |
| `ChargingStationMaxProfile` on an EVSE above 0, or `Relative` (K01.FR.38); `TxProfile` on EVSE 0 (K01.FR.16) | `InvalidProfile` |
| `dynUpdateInterval` or `dynUpdateTime` without a `Dynamic` profile | `InvalidProfile` |
| `operationMode` other than `ChargingOnly`, except `ExternalLimits` in external constraints, local generation and a `Dynamic` `TxProfile` or `TxDefaultProfile` (2.1, K01.FR.111 to FR.114, K29.FR.03) | `InvalidOperationMode` |
| An OCPP 2.1 field that is not implemented: `limitAtSoC`, `useLocalTime` true, `randomizedDelay` above 0, `evseSleep` true, a period without `limit` | `InvalidSchedule` |
| `limit_L2` or `limit_L3` (2.1) | `PhaseConflict` |
| `maxOfflineDuration`, `invalidAfterOfflineDuration`, the discharge, setpoint and V2X fields (2.1) | `UnsupportedParam` |
| Not exactly one `chargingSchedule` (K01.FR.34; no ISO 15118) | `InvalidSchedule` |
| `stackLevel` below 0 or above `SmartChargingCtrlr.ProfileStackLevel` | `InvalidStackLevel` |
| More periods than `SmartChargingCtrlr.PeriodsPerSchedule` | `TooManyElements` |
| The first period does not start at 0, starts do not strictly increase, a limit is below 0, `duration` is 0 or less (K01.FR.31, FR.35) | `InvalidSchedule` |
| `Absolute` or `Recurring` without `startSchedule`, `Relative` with one (K01.FR.40, FR.41) | `InvalidSchedule` |
| `Recurring` without `recurrencyKind` (K01.FR.60) | `InvalidProfile` |
| A `chargingRateUnit` that `SmartChargingCtrlr.RateUnit` does not list (K01.FR.26) | `UnsupportedRateUnit` |
| `phaseToUse` (the station cannot switch phases, K01.FR.48), or `numberPhases` above the station's phases or below 1 (K01.FR.43) | `InvalidSchedule` |
| A `TxProfile` without `transactionId` | `InvalidProfile` |
| A `TxProfile` of a transaction that does not run on the EVSE (K01.FR.09, FR.33) | `TxNotFound` |
| An id of a profile of an external system (K01.FR.05) | `InvalidProfileId` |
| A `TxDefaultProfile` whose stack level another id holds on EVSE 0 or on an EVSE (K01.FR.52, FR.53) | `DuplicateProfile` |
| More than 10 profiles after the replacements (`SmartChargingCtrlr.Entries`); the `TxProfile` of an accepted `RequestStartTransaction` holds its place until its transaction starts or the start fails | `TooManyElements` |
| A profile larger than 64 KiB of JSON | `TooLarge` |

- A profile replaces the one with the same id, on any EVSE (K01.FR.05), and the one with the same EVSE, purpose and stack level and another id. A `validTo` in the past is accepted and the profile is dropped at the next request.
- Profiles survive a restart (K01.FR.27), except `TxProfile`s: a `TxProfile` ends with its transaction, and a restored transaction ends at once. Constraints of an external system are kept. Profiles stored by the station under the other 2.x version (2.0.1 or 2.1) are not restored.
- `SmartChargingCtrlr.Enabled` `false` answers the four CSMS requests with CALLERROR `NotSupported` (K01.FR.29) and makes every profile inert.
- Evaluation: the highest stack level wins within a purpose; a `TxProfile` of the running transaction wins over the `TxDefaultProfile`; a `TxDefaultProfile` of EVSE 0 applies to every EVSE; the result is capped by `ChargingStationMaxProfile` and `ChargingStationExternalConstraints`. `validFrom` is inclusive, `validTo` exclusive (K01.FR.36, FR.37). The simulated meter converts `A` to `W` with the station's voltage and phases; the energy register and the `Power.Active.Import` and `Power.Offered` samples follow the limit.
- `GetCompositeSchedule` starts at the whole second of the request, as the 1.6 composite does. It answers for EVSE 0 (the profiles of the station itself, not a sum over the EVSEs) and for every EVSE as if the TxDefault profiles applied (K08.FR.06). Without a profile it is one period at the nominal power (K08, TC_K_39), in the requested unit, or `W`. Without a requested unit, the unit of the highest-priority profile that applies anywhere in the window is used. Profiles and external limits are compared in watts, the way the meter converts them (the period's phases and the nominal voltage), so all applicable profiles take part; each period carries the limit and phase count of the lowest-power source, converted to the answer's unit (one decimal). A duration above 7 days (604800 s) or a schedule of more than 1000 periods is `Rejected` with `UnsupportedRequest`.
- External limits: `set_external_limit` (an EVSE and a `ChargingScheduleType`, or a whole profile; the scenario step `external_limit`) installs a `ChargingStationExternalConstraints` profile with source `EMS` and a negative id that no other profile uses (an explicit id of a CSMS profile is refused), and sends `NotifyChargingLimit` (while `NotifyChargingLimitWithSchedules` is `true`, with the schedules of every external constraint of the EVSE, the new one first); `clear_external_limit` removes the profiles of an EVSE and sends `ClearedChargingLimit`. They need `SmartChargingCtrlr.ExternalControlSignalsEnabled` (default `true`); a limit that is not a valid charging profile is refused. The profile is installed even when the notification fails. When installing or clearing it changes the power limit of a running transaction by more than `SmartChargingCtrlr.LimitChangeSignificance` percent, the station also sends `TransactionEvent` `Updated` with trigger reason `ChargingRateChanged` (K11.FR.04, K13.FR.03); `NotifyChargingLimit` and `ClearedChargingLimit` are sent whatever the size of the change.
- Not implemented: `TransactionEvent` with `ChargingRateChanged` for rate changes other than external limits (K01.FR.61, a MAY), ISO 15118 (K15 to K17), the ACPhaseSwitching variables beyond `ACPhaseSwitchingSupported` (`false`).

### Reset

`Reset` replies first; the work follows on a timer.
- `Immediate`: every running transaction ends with trigger `ResetCommand` and reason `ImmediateReset` (B12.FR.04). The `Ended` events get the call timeout to reach the CSMS; after that they stay queued and go out after the reboot (B12.FR.05).
- `OnIdle`: answered `Scheduled` while a transaction runs (`Accepted` otherwise); the reset continues once the last transaction has ended on its own (B12.FR.03).
- The simulated reboot closes the link and opens it again; the next `BootNotification` carries `RemoteReset`, or `ScheduledReset` when the reset was answered `Scheduled`. Once that boot is accepted the station sends the security event `ResetOrReboot`. A request that arrives while a reset is in progress joins it.

### Network profiles

B09, B10 and the security profile rules of A05. The same rules apply on 2.1, which adds the `NetworkConfiguration` component ([OCPP_2.1_CONFORMANCE.md](OCPP_2.1_CONFORMANCE.md#network-profiles)).

- Slots: three, `0`, `1` and `2` (the `valuesList` of `OCPPCommCtrlr.NetworkConfigurationPriority`, a `SequenceList`, default `0`). Slot 0 is the command line (`--url`, the TLS flags, `SecurityCtrlr.BasicAuthPassword`) until the CSMS writes it; slots 1 and 2 start empty.
- `SetNetworkProfile`, first match: a `configurationSlot` outside `0..=2` is `Rejected` with `InvalidConfSlot` (FR.05); a `securityProfile` below the one in use is `Rejected` with `NoSecurityDowngrade` (FR.04; `AllowSecurityProfileDowngrade` is not implemented); APN or VPN data, a transport other than `JSON`, an `ocppVersion` other than `OCPP20`, a `messageTimeout` below 1, a URL that does not parse, carries credentials or does not fit the profile (`ws` for 0 and 1, `wss` for 2 and 3), profile 3 without a client certificate (`--tls-cert` or a stored one), and profile 1 or 2 while the station has no Basic Auth password to send are `Rejected` with `InvalidNetworkConf` and the reason in `additionalInfo` (FR.02); otherwise the slot is stored and `Accepted` (FR.01). A change to the slot in use applies at the next connect. `Failed` (FR.03) is never sent.
- Basic Auth over a written slot with profile 1 or 2: the password of the slot (2.1), else `SecurityCtrlr.BasicAuthPassword`, else the password of `--url` (B09.FR.16). The user is the identity of the slot (2.1), else the user of `--url` (slot 0 written from the command line), else the station id; the URL path always ends in the identity or the station id.
- `NetworkConfigurationPriority`: every slot of the new value must be configured and valid, else `Rejected` with `InvalidNetworkConf` (B10.FR.02); a slot with a lower security profile than the one in use is `Rejected` with `NoSecurityDowngrade` (A05.FR.10). A value that only removes entries is `Accepted`, any other change `RebootRequired` (B10.FR.01).
- Connecting: after a reset, a manual connect and a lost link the station starts at the first priority entry (B10.FR.04); after `NetworkProfileConnectionAttempts` failed attempts (at least one) it moves to the next entry and cycles through the list (B10.FR.03, FR.08, FR.09) for as long as the `--reconnect-*` policy allows. A connection over another slot than the one of the accepted registration sends a `BootNotification` (B10.FR.10); a reconnect over the same slot does not. `OCPPCommCtrlr.ActiveNetworkProfile` (read-only) is the slot of the last successful connection. A connection with a higher security profile than the one before removes the entries with a lower profile from the priority list (A05.FR.06); the profile of the last connection is kept in the state file, so this also holds across restarts.
- Storage: the URLs (never with credentials) and the other fields in the state file, passwords in the secrets file. Restored slots are kept as stored, complete or not, and checked when they enter the priority list; a stored URL with credentials drops its slot and an identity the station cannot send is cleared, each with a warning.

## Device model

Components and variables the station reports and accepts. Only the `Actual` attribute exists. A variable is station scoped, EVSE scoped or connector scoped (each EVSE has one connector); the EVSE and connector variables exist once per EVSE. Values that differ from the default persist in the state file.

| Component | Variables | Notes |
| --- | --- | --- |
| `ChargingStation` | `AvailabilityState`, `Available`, `SupplyPhases` | Availability is live; `SupplyPhases` defaults to `--phases` |
| `EVSE` | `AvailabilityState`, `Available`, `Power`, `SupplyPhases`, `AllowReset` | `Power` is live (W); `AllowReset` is `false` |
| `Connector` | `AvailabilityState`, `Available`, `ConnectorType`, `SupplyPhases` | `ConnectorType` is `cType2` |
| `ClockCtrlr` | `DateTime` (live), `TimeSource` | |
| `OCPPCommCtrlr` | `HeartbeatInterval`, `MessageTimeout` (`Default`), `MessageAttempts` and `MessageAttemptInterval` (`TransactionEvent`), `OfflineThreshold`, `WebSocketPingInterval`, `ResetRetries`, `UnlockOnEVSideDisconnect`, `FileTransferProtocols`, `NetworkConfigurationPriority`, `NetworkProfileConnectionAttempts`, `ActiveNetworkProfile` (live), `QueueAllMessages` | `MessageTimeout` is read-only and follows `--call-timeout-ms`; `ResetRetries`, `UnlockOnEVSideDisconnect` and `QueueAllMessages` are stored and reported without further effect; the network variables follow [Network profiles](#network-profiles) |
| `AuthCtrlr` | `Enabled`, `AuthorizeRemoteStart`, `LocalAuthorizeOffline`, `LocalPreAuthorize`, `OfflineTxForUnknownIdEnabled` | |
| `SmartChargingCtrlr` | `Enabled`, `Available`, `Entries` (`ChargingProfiles`, live), `LimitChangeSignificance`, `PeriodsPerSchedule`, `ProfileStackLevel`, `RateUnit`, `ExternalControlSignalsEnabled`, `NotifyChargingLimitWithSchedules`, `ACPhaseSwitchingSupported` | `Available`, `Entries` and `ACPhaseSwitchingSupported` (`false`) are read-only. Defaults: `ProfileStackLevel` 10, `PeriodsPerSchedule` 24, `RateUnit` `A,W`, at most 10 `Entries`. `LimitChangeSignificance` decides when an external limit sends `ChargingRateChanged` |
| `AuthCacheCtrlr` | `Enabled`, `LifeTime`, `Storage` | `Storage` is read-only |
| `TxCtrlr` | `TxStartPoint`, `TxStopPoint`, `EVConnectionTimeOut`, `StopTxOnEVSideDisconnect`, `StopTxOnInvalidId` | |
| `SampledDataCtrlr` | `Enabled`, `TxStartedMeasurands`, `TxUpdatedMeasurands`, `TxEndedMeasurands`, `TxUpdatedInterval`, `TxEndedInterval` | Measurands: `Energy.Active.Import.Register`, `Power.Active.Import`, `Current.Import`, `Voltage` |
| `AlignedDataCtrlr` | `Measurands`, `Interval`, `TxEndedMeasurands`, `TxEndedInterval` | `Interval` drives clock-aligned values; the `TxEnded` pair adds clock-aligned samples to the `Ended` event |
| `DeviceDataCtrlr` | `ItemsPerMessage` and `BytesPerMessage` for `GetReport`, `GetVariables`, `SetVariables` | Read-only; the limits for `GetVariables` and `SetVariables` are enforced |
| `SecurityCtrlr` | `SecurityProfile`, `OrganizationName`, `CertificateEntries` (live), `BasicAuthPassword`, `MaxCertificateChainSize`, `CertSigningWaitMinimum`, `CertSigningRepeatTimes`, `AdditionalRootCertificateCheck` | `SecurityProfile`, `CertificateEntries` (the installed roots, `maxLimit` 8), `MaxCertificateChainSize` (10000) and `AdditionalRootCertificateCheck` (from `--additional-root-certificate-check`) are read-only. Defaults: `CertSigningWaitMinimum` 20 s (at least 1), `CertSigningRepeatTimes` 5 |
| `ISO15118Ctrlr` | `SeccId`, `CountryName`, `OrganizationName`, `PnCEnabled`, `V2GCertificateInstallationEnabled`, `ContractCertificateInstallationEnabled` | Station level only. The subject of the V2G certificate request; `PnCEnabled` is stored without further effect. Defaults: empty `SeccId`, `NL`, `kirby-ocpp`, `false`, `true`, `true` |

- `BasicAuthPassword` is write-only: a read answers `Rejected` with reason `WriteOnly`, and it never appears in a report, a snapshot, a log or the state file (it is kept in the separate secrets file). A new value set by the CSMS (`SetVariables`) is put to use at once when the URL carries no password (A01): after the answer the station closes the link and connects with the new password, keeping its registration (no new `BootNotification`, queued messages kept). A value set locally (terminal UI, scenario step) applies at the next connect. A value below 16 characters is accepted with a warning (see deviations); the longest accepted value is 64 characters.
- `HeartbeatInterval` takes effect at once on a running timer.
- The other variables are read when the next transaction, queue delivery or message needs them (for example `TxUpdatedInterval` arms the periodic timer when a transaction starts).

## Certificates

Blocks A and M. The installed certificates are kept in the state file and listed in the station state (`certificates`: kind, subject, serial number, expiry, SHA-256 hash data); the private keys are kept in the secrets file only and never appear in the state, a log line, a frame or the state file.

- **Requests (A02, A03).** `TriggerMessage` with `SignChargingStationCertificate`, `SignV2GCertificate` or `SignCombinedCertificate`, the `request_certificate` command and step, and a client certificate that expires within 30 days (checked after every accepted registration and once a day, A03.FR.02) make a P-256 key pair and a CSR and send `SignCertificate`. The charging station certificate has `CN` = the station id and `O` = `SecurityCtrlr.OrganizationName` (A02.FR.02, A02.FR.03); the V2G certificate `CN` = `ISO15118Ctrlr.SeccId`, `O` = `ISO15118Ctrlr.OrganizationName` and `C` = `ISO15118Ctrlr.CountryName`; a combined request has the charging station subject and no `certificateType`.
- **Back-off (A02.FR.17 to A02.FR.19).** Without a `CertificateSigned`, the same CSR is sent again after `CertSigningWaitMinimum` seconds, each wait twice the one before. `CertSigningRepeatTimes` counts the doublings, so `CertSigningRepeatTimes + 1` resends are made (`TC_A_23`); then the station waits for a new request: after that, and after a rejected `CertificateSigned` of the charging station certificate, the expiry check starts no new request until a `TriggerMessage`, a `request_certificate` command or a newly stored certificate (A03.FR.19). A `Rejected` or failed `SignCertificate` is resent the same way; while the registration is not accepted the resend waits without being counted. A new request of the same kind replaces the series (a new key pair). The keys of the last four requests are kept, so a late `CertificateSigned` still matches.
- **`CertificateSigned`.** The leaf must carry the public key of a pending request of a compatible kind (an answer without `certificateType` matches any), the chain must parse, be valid now, fit `MaxCertificateChainSize` (A02.FR.16), have at most four sub-CA certificates and each certificate must be signed by the next one. When a `CSMSRootCertificate` (for the charging station certificate) or a `V2GRootCertificate` (for the V2G certificate) is installed, the last certificate of the chain must be such a root or be signed by one. Accepted: the certificate is stored and the series ends (A02.FR.08); otherwise `Rejected` with a `statusInfo`, `InvalidChargingStationCertificate` with the reason as `techInfo` (A02.FR.07) and the series ends (A02.FR.20). Only the newest V2G certificate is kept (A02.FR.15).
- **Using the certificate.** On `wss` a stored charging station certificate is the client certificate and the security profile is 3; it takes precedence over `--tls-cert`. A new one is put to use at once: after the answer the station reconnects, keeping its registration. The certificate it replaced is kept until the new one connected; while it waits, failed attempts alternate between the two (at once after a refusal, otherwise after three failures, A02.FR.28), and when only the previous one connects the new one is discarded and `DiscardedRenewedClientCertificate` is reported (A02.FR.29).
- **Roots (M05).** `InstallCertificate` takes a self-signed certificate of any kind; at most 8 roots (`CertificateEntries`); the text may have 5500 characters. Invalid (not a certificate, not one certificate, expired, not self-signed) or a full store: `Rejected` (M05.FR.06, M05.FR.07); a certificate that is installed already: `Accepted`, nothing changes (M05.FR.17). With `--additional-root-certificate-check` a new `CSMSRootCertificate` must be signed by the installed one (M05.FR.09 to FR.11); the old one stays as the fallback (M05.FR.12) until a connection succeeded with the new one (M05.FR.13): after a refused CSMS certificate the next attempt trusts the fallback, the one after that the new root again (M05.FR.14). The installed `CSMSRootCertificate`s are the trust anchors of `wss` next to `--tls-ca`.
- **Listing (M03).** One entry per root (SHA-256, the certificate as its own issuer). `V2GCertificateChain` lists the V2G leaf, with the next certificate of the chain as its issuer, and its sub-CA certificates as children (M03.FR.05). A self-signed certificate at the end of a signed chain is not part of the chain (for listing, deleting, OCSP and the four sub-CA limit), only the issuer of the certificate before it; a root is listed and deleted as a root. The charging station certificate has no type in `GetCertificateIdUseEnumType` and is not listed.
- **Deleting (M04).** Any root, compared with the hash algorithm of the request (SHA-256, SHA-384 or SHA-512), also the last `CSMSRootCertificate` (the remark of M04). The charging station certificate and the V2G leaf are `Failed` (M04.FR.06); a V2G sub-CA certificate is deleted with the V2G chain below it (M04.FR.08). Children of a deleted root stay.
- **OCSP (M06).** After a V2G certificate was accepted (M06.FR.07) and every seven days (M06.FR.10), `GetCertificateStatus` for every certificate of the V2G chain whose Authority Information Access names an OCSP responder; the last certificate of the chain is described as self-issued. An `Accepted` answer is cached (at most 8 answers, in the state file); `Failed` keeps the old one. After a restart, and when the refresh came due while offline, the next accepted registration asks at once if the oldest cached answer is a week old or none is cached.
- **Contract certificates (M01, M02).** The `ev_certificate` command sends `Get15118EVCertificate` with the given EXI request, schema version (default `urn:iso:15118:2:2013:MsgDef`) and action; refused while `ISO15118Ctrlr.ContractCertificateInstallationEnabled` is `false`. The station does not decode EXI.
- **Connection events.** `InvalidCsmsCertificate` (A00.FR.310), `FailedToAuthenticateAtCsms` (HTTP 401 or 403), `InvalidTLSVersion` and `InvalidTLSCipherSuite` once per series of failed attempts; the series ends with the next successful connection.

## Transactions

- Each EVSE has at most one transaction. `TxCtrlr.TxStartPoint` (default `PowerPathClosed`) and `TxStopPoint` (default `EVConnected,Authorized`) decide when it starts and ends; the values are `Authorized`, `EVConnected`, `PowerPathClosed` and `EnergyTransfer`.
- Transaction ids are UUID v4. `seqNo` counts from 0 per transaction and is assigned when the event is generated. Optional fields follow the merge rule of Part 2 section E.1.5: `evse` goes out once after the EV connected, `idToken` once when the transaction is authorized (and once more when authorization ends by a token), `remoteStartId` once.
- When a trigger also lets the energy offer start, the trigger event reports the state before the offer (`EVConnected`) and a separate `Updated` event with `ChargingStateChanged` and `Charging` follows (E03.FR.12).
- Stop events: unplugging the cable ends the transaction with `StopTxOnEVSideDisconnect=true` or when a stop point is lost (`EVCommunicationLost`, reason `EVDisconnected`), otherwise an `Updated` event follows (`EVCommunicationLost`, charging state `SuspendedEV`). A second token ends it only when a stop point ends on authorization (`StopAuthorized`, reason `Local`), otherwise an `Updated` event with `StopAuthorized` follows. `Ended` reports `chargingState` `Idle` (EV gone) or `EVConnected`. Other reasons in use: `Remote`, `DeAuthorized`, `Timeout` (`EVConnectionTimeOut`), `ImmediateReset`, `PowerLoss`, `StoppedByEV`, `Other`.
- Metering: a charging EVSE draws its nominal power, or the limit of the charging profiles in force when that is lower ([Smart charging](#smart-charging)); the energy register per EVSE is the integral of that power over monotonic time and also counts outside transactions.
  - `Transaction.Begin` sample (`TxStartedMeasurands`): taken at start, carried to the CSMS in the `Ended` event (or earlier in an `Updated` event when the transaction starts before the EV connects).
  - `Sample.Periodic`: an `Updated` event with trigger `MeterValuePeriodic` every `TxUpdatedInterval` seconds (`TxUpdatedMeasurands`). A changed interval re-arms the timer of a running transaction.
  - `Sample.Clock`: an `Updated` event with trigger `MeterValueClock` for every running transaction when `AlignedDataCtrlr.Interval` is above 0.
  - `Ended` event (J02.FR.10): a `Transaction.Begin` and a `Transaction.End` sample of `TxEndedMeasurands`, one `Sample.Periodic` sample per `SampledDataCtrlr.TxEndedInterval` and one `Sample.Clock` sample per `AlignedDataCtrlr.TxEndedInterval` (`TxEndedMeasurands` of that component), merged by time. At most 120 intermediate samples of each kind are kept: when the list is full, every second one is dropped and the spacing doubles. An empty `TxEndedMeasurands` sends no sampled values.
  - `SampleMeter` command: takes a periodic sample on request (an `Updated` event with `MeterValuePeriodic`, or `MeterValues` outside a transaction).
  - The energy register of each EVSE survives a restart.
- Queue: events go out in generation order, one at a time; only the head is sent, so a stalled head blocks the events behind it.
  - A failed delivery with the link up (CALLERROR, timeout, invalid answer) counts as an attempt: the head waits attempt number times `MessageAttemptInterval` and is sent again unchanged, up to `MessageAttempts` times, then it is discarded (E13). An event that fails the request schema of the connection is never sent: it is discarded at once and the next one goes.
  - A closed link is not a failed attempt. Events created or still waiting while the link is down are flagged `offline: true` (E11.FR.07) and delivered, in order, after the boot or reconnect has been accepted.
  - The queue holds 4096 events. When it is full, every second `Updated` event is dropped (E12.FR.04, E12.FR.05); `Started` and `Ended` events, and an `Updated` event that carries a once-only field, are kept. Close to twice that (8192 events, less the two a new transaction adds) nothing can be thinned any more: `RequestStartTransaction` answers `Rejected` and a local start does not start a transaction until the CSMS takes events again; events of running transactions keep being queued.
  - The queue survives a restart.
- A transaction that was running when the process stopped ends with reason `PowerLoss` and trigger `AbnormalCondition` after the next accepted boot; its `seqNo` continues from the stored value.
- Authorization: the `idTokenInfo` of a `TransactionEventResponse` updates the cache. A token that is no longer accepted ends the transaction when `StopTxOnInvalidId` is `true` (default); with `false` the transaction continues with charging state `SuspendedEVSE` (C15.FR.06). The cache holds at most 1000 entries (entries that are not `Accepted` go first, then the oldest, C10.FR.07); an entry expires at the earlier of the CSMS `cacheExpiryDateTime` and `LifeTime` after its last update (C10.FR.10; `LifeTime` 0 adds no limit). With `LocalPreAuthorize` the transaction starts from the cache and the CSMS is asked in parallel.

## Testing aids (deliberate non-conformance)

| Aid | Effect |
| --- | --- |
| `--ws-subprotocol` | Offers a WebSocket subprotocol different from `ocpp2.0.1`; the messages still follow `--protocol` and the station prints a `note:` |
| Station id | An id that is longer than 48 characters, has a colon or characters outside `identifierString` prints a `note:` and is used as given |
| `send_raw` command | Sends any action with any JSON payload; validation can be switched off |
| `set_variable` command | Sets a device-model variable locally, without a CSMS request; read-only variables are refused |
| `--show-secrets` | Shows secrets (`BasicAuthPassword`) in logs and recordings |
| `--tls-skip-verify` and the other TLS flags | As for 1.6, see [Security](security.md) |

## Known deviations

The specification wins over 1.6 parity. Each entry is either backed by a requirement or an explicit simplification.

| Area | Behavior | Reference |
| --- | --- | --- |
| Heartbeat | Sent on a fixed period; it does not restart when other messages are sent | B04 |
| Connector status | Reported by `StatusNotification` only; no `NotifyEvent` for `Connector.AvailabilityState` | G01 allows either |
| Boot | At power-up and after a reset only; a reconnect with an accepted registration re-sends the statuses and the queue instead (unlike the 1.6 emulator) | B01.FR.03, B04 |
| Reservation | All connectors are `cType2`, so another `connectorType` is `Rejected`. A token that does not match the reservation of an EVSE gets `NotAtThisLocation`. A remote start may claim a reservation through its token or, with an `evseId`, through its `groupIdToken` (H03.FR.04); when both differ from the reservation it is `Rejected` (F01.FR.22). A remote start whose token's group is known only from `Authorize` is checked against the reservation after `Authorize`, when the request was already answered `Accepted`. A used reservation whose cable never arrives within `EVConnectionTimeOut` ends: under 2.1 with `ReservationStatusUpdate` `NoTransaction` (H03.FR.11; sent after the next reconnect when offline, not kept across a restart), under 2.0.1 it returns to the EVSE without a report. `RebootRequired` is not used | H01, H03, H04 |
| Local Authorization List | At most 1000 tokens, 1000 entries and 262144 bytes per `SendLocalList`; a larger update is `Failed`. Entry expiry is honored (`SupportsExpiryDateTime` is `true`). With `LocalPreAuthorize` an entry that is not `Accepted` is sent to the CSMS, or refused locally when `DisablePostAuthorize` is `true` | C14.FR.03, D01 |
| EVSE reset | `Reset` with an `evseId` is `Rejected` (`EVSE.AllowReset` is `false`) | B11.FR.09 |
| `BasicAuthPassword` | Below 16 characters accepted with a warning | A00.FR.205, A00.FR.304 |
| Certificate requests | The CSR of the charging station certificate has the station id as `CN`, not the serial number; resends repeat the same CSR (A02.FR.17 allows it) | A00.FR.511, A02.FR.17 |
| `SignCertificate` back-off | A `Rejected` or failed `SignCertificate` is resent with the same back-off as an accepted one (as the 1.6 emulator does); the specification defines resends only after an `Accepted` answer | A02.FR.17, A03.FR.17 |
| Certificate renewal hold | After a charging station certificate request gave up or its `CertificateSigned` was rejected, the expiry check also resumes after a `request_certificate` command, a newly stored certificate or a process restart, not only after a `TriggerMessage` | A03.FR.19 |
| Certificate hash data | A certificate whose issuer is not at hand (a root, the last certificate of the V2G chain) is described as self-issued: its own subject and key stand in for the issuer's | M03, M06 |
| `CertificateSigned` | Without an installed root of the matching kind the chain is not checked against a trust anchor; a combined certificate is stored as the charging station certificate only | A02.FR.07 |
| `DeleteCertificate` | The V2G leaf is `Failed` like the charging station certificate; a V2G sub-CA takes the chain below it along | M04.FR.06, M04.FR.08 |
| `Get15118EVCertificate` | On command only, with the EXI request the user gives | M01, M02 |
| Unreadable frames | A CALL with the wrong number of elements or a non-string action, whose message id is readable, gets `RpcFrameworkError` (station and CSMS); other broken CALLs keep `FormatViolation`; a frame without a readable message id is dropped and logged instead of answered with message id `"-1"`, which the specification allows | OCPP-J 2.0.1 section 4.2.3 |
| Smart charging | A `TxProfile` of the CSMS needs its `transactionId`; a profile with the same EVSE, purpose and stack level as another id replaces it instead of being refused; `numberPhases` above the station's phases is `Rejected` instead of lowered; EVSE 0 in a composite schedule shows the station's own profiles; `ChargingRateChanged` events are sent for external limits only; the OCPP 2.1 profile features are refused, see [Smart charging](#smart-charging) | K01.FR.06, FR.43, FR.45, FR.61, K08.FR.03 |
| `GetReport` | The model has no `Active` or `Problem` variables: `Active` matches every component, `Problem` none. `BytesPerMessage` is not checked on the request. No monitoring, firmware or log operations; `SecurityProfile` is read-only | B08, Advanced Device Management |
| Network profiles | APN and VPN profiles are refused (`InvalidNetworkConf`). The per-profile `messageTimeout` is stored and reported, but CALLs keep `--call-timeout-ms`; the interface is stored only. The TLS flags (`--tls-ca`, `--tls-cert`, ...) apply to every `wss` profile. When every entry failed the station keeps cycling the whole list (B10.FR.08) rather than falling back to the profile of the last connection (B10.FR.07, the alternative). The station id of the state and secrets files stays the one of the command line. A local `set_variable` of `NetworkConfigurationPriority` (the command and the scenario step) skips the network checks; slots that are not configured are skipped at connect | B09.FR.02, B10.FR.07 |
| Reconnect back-off | `OCPPCommCtrlr.RetryBackOffWaitMinimum`, `RetryBackOffRandomRange` and `RetryBackOffRepeatTimes` are not in the device model; the back-off follows the `--reconnect-*` flags | B01, B02 |
| `MaxEnergyOnInvalidId` | Not modeled | C15 |
| Authorization cache | The lifetime counts from the last update of an entry | C10.FR.10 |
| `TxEndedInterval` | Intermediate `Ended` samples are capped at 120 per kind; past the cap the spacing doubles | J02.FR.10 |
| Transactions | The trigger event of a cable or an authorization reports the state before the energy offer; a separate `Updated` event carries `Charging`. `seqNo` counts per transaction from 0. A restored transaction ends with `PowerLoss` after the boot | E03.FR.12 |
| Transport | No `permessage-deflate` | Part 4 section 3.3 |

## Known limits

- The emulator's terminal UI browses only station-level device model variables and counts the security events it saw sent instead of listing them.
- The 1.6 response rules (`--rule`, `set_rule`, `clear_rules`) do not exist for 2.0.1.
- Not implemented in blocks A and M: the security log (A04.FR.04, `GetLog` is not implemented), the CSMS root certificate check of a security profile upgrade (A05.FR.02; the trust anchors of `--tls-ca` or the system may apply) and `AllowSecurityProfileDowngrade` (A05.FR.08/09), ISO 15118 itself (the V2G certificate is stored and listed but serves no link; `PnCEnabled` has no effect), `GetCertificateStatus` for other certificates than the V2G chain and an EXI decoder.
- No state is shared with 1.6: a station id used with both protocols keeps two independent file sets (`<id>.station2.json`, `<id>.station2.secrets.json`, own format version 5).
- OCPP 2.1 is covered in [OCPP_2.1_CONFORMANCE.md](OCPP_2.1_CONFORMANCE.md).
- Master pass (C16) has no transaction selection: a token of the `AuthCtrlr.MasterPassGroupId` group always ends all running transactions with `MasterPass`, also when it is presented at an EVSE whose transaction a token of the same group started. The group comes from the `Authorize` answer, the Local Authorization List entry or the authorization cache, in that order. A `RequestStartTransaction` for a token the list or the cache places in that group is `Rejected` (C16.FR.03).
- The hard limit of the `TransactionEvent` queue refuses new transactions only. `Updated` events that carry a once-only field are never thinned, so a long offline period with many local plug and unplug cycles on running transactions can still grow the queue past it.

## Conformance scenarios

The eighteen scenarios in `conformance/v201/` exercise the station through a scripted `kirby-csms`; how to run them is in [Scenarios](scenarios.md#ocpp-201-conformance-family). The table maps them to the test cases of OCPP 2.0.1 Part 6 (edition 4, the `_CS` cases for a charging station). The runs are not a certification: a scenario follows a test case where the station supports it and says in the last column where it does not.

| Scenario | Test cases | Covers | Differences from the test case |
| --- | --- | --- | --- |
| `boot-pending` | `TC_B_02_CS` | all steps | The connector state is checked through `StatusNotification` only (the station sends no `NotifyEvent` for it); the content of the report is not inspected |
| `boot-rejected` | `TC_B_03_CS`, `TC_B_30_CS` | all steps | That the station sends nothing while rejected is not asserted; the `SecurityError` code of the refused command is checked in the Rust test, the script checks that it is a CALLERROR |
| `reset` | `TC_B_20_CS`, `TC_B_21_CS`, `TC_B_22_CS` | all steps | The `Ended` event is checked for trigger, reason and charging state, not for the absence of `idToken`; the connector is `Occupied` after the immediate reset because the cable stays plugged in. For `TC_B_21_CS` the transaction is stopped locally once the CSMS script has seen `Scheduled`, and the station reports the connector through `StatusNotification` only |
| `remote-start-stop` | `TC_F_01_CS`, `TC_F_02_CS`, `TC_F_08_CS`, `TC_F_09_CS` | the remote start (cable first and remote start first), the remote stop and the rejected stop | The `EnergyTransferStarted` and `StopAuthorized` sub-steps of the reusable states are reduced to the `TransactionEvent` of the start (trigger `RemoteStart`) and of the stop (`Ended`, trigger `RemoteStop`, reason `Remote`); the charging state is not asserted |
| `unlock-connector` | `TC_F_06_CS`, `TC_F_07_CS`, `TC_F_10_CS` | all steps | None |
| `trigger-message` | `TC_F_11_CS`, `TC_F_13_CS`, `TC_F_20_CS`, `TC_F_23_CS`, `TC_F_24_CS`, `TC_F_26_CS`, `TC_F_27_CS` | all steps | The connector state is checked through `StatusNotification` only; the `meterValue` of the `TC_F_13_CS` event is not inspected |
| `device-model` | `TC_B_06_CS`, `TC_B_07_CS`, `TC_B_09_CS`, `TC_B_10_CS`, `TC_B_32_CS` to `TC_B_37_CS`, `TC_B_39_CS`, `TC_B_12_CS`, `TC_B_13_CS` | all steps for the variable cases; the base report cases only in part | A base report is checked for the answer and for the first `NotifyReport` of its `requestId`, not for its items |
| `change-availability` | `TC_G_03_CS`, `TC_G_04_CS`, `TC_G_05_CS`, `TC_G_07_CS`, `TC_G_09_CS`, `TC_G_11_CS`, `TC_G_14_CS`, and by title `TC_G_06_CS`, `TC_G_08_CS`, `TC_G_10_CS` | the commands, the answers and the `StatusNotification` of each change | The connector state is checked through `StatusNotification` only. With a transaction, the connector is reported `Unavailable` once the transaction ended; the later cable and parking states of `TC_G_11_CS` and `TC_G_14_CS` are not stepped through. With a cable plugged in the connector is `Occupied`, not `Available`, after the EVSE is operative again |
| `transaction-status` | `TC_E_28_CS`, `TC_E_30_CS`, `TC_E_32_CS`, `TC_E_34_CS`; `TC_E_29_CS`, `TC_E_31_CS`, `TC_E_33_CS` in part | all steps of the first four | The three cases with a queued message build the queue from a delivery the CSMS refuses with a CALLERROR (the event waits for its retry), not from a closed connection: the flags `ongoingIndicator` and `messagesInQueue` are checked, the `offline` flag and the delivery after reconnecting are not |
| `transaction-retry` | `TC_E_50_CS`, `TC_E_51_CS` | the number of attempts | The wait between attempts is not asserted (a scenario sees no timestamps); the station sends the event `MessageAttempts` times and no more, which the script proves by the unused refusal |
| `meter-values` | `TC_J_07_CS`, `TC_J_09_CS`, `TC_J_10_CS` | one sample per configured measurand with the contexts `Transaction.Begin`, `Sample.Periodic` and `Transaction.End` | The interval of the updates is not asserted; `TxEndedInterval` stays 0, so the periodic samples of the `Ended` event are not checked (a match compares arrays at their full length); no sample is checked for `location` |
| `scripted-replies` | none | the [`reply`](scenarios.md#reply) step | Scenario feature, not a test case |
| `local-list` | `TC_D_01_CS` to `TC_D_06_CS`, `TC_D_08_CS`, `TC_D_10_CS`, `TC_C_31_CS` | all steps | The lists use the `SendLocalList` schema: an empty list is sent without `localAuthorizationList`, as the schema requires at least one item. The versions start at 5 on a fresh station (the cases use a configured number). `TC_C_31_CS` lists the token as `Invalid` with `LocalPreAuthorize` on, starts the transaction on the `Accepted` answer of the CSMS and stops it; the energy transfer is not checked |
| `reservation` | `TC_H_01_CS` to `TC_H_04_CS`, `TC_H_06_CS`, `TC_H_08_CS` to `TC_H_10_CS`, `TC_H_12_CS`, `TC_H_14_CS` to `TC_H_19_CS`, `TC_H_21_CS` to `TC_H_24_CS` | all steps | The station has one EVSE: `TC_H_14_CS` and `TC_H_24_CS` run with one reservation that holds it. `TC_H_02_CS` runs the remote start branch only. The use of a reservation is checked on the `reservationId` of the `Started` event with the cable plugged in first, so the connector goes `Occupied`, not `Available`. Connector states are checked on `StatusNotification` only. `TC_H_22_CS` sets `ReservationCtrlr.Enabled` to `false` (`Available` is read-only). Expiry dates are fixed (2099). `ReservationStatusUpdate` `Removed` (`TC_H_21_CS`) is sent before the `StatusNotification`, and the scenario does not fix their order |
| `get-report` | `TC_B_16_CS`, `TC_B_17_CS`, `TC_B_18_CS`, `TC_B_54_CS`, `TC_B_55_CS`, `TC_B_56_CS` | all steps | `TC_B_16_CS` checks the answer, `requestId` and `seqNo`, not the items: the station reports every variable of a component that meets the criterion, the case lists only `Enabled`. `TC_B_18_CS` uses the criteria `Available` and `Problem` with the variable `EVSE.AvailabilityState` |
| `master-pass` | `TC_C_14_CS`, `TC_C_45_CS`, `TC_C_49_CS` | all steps | One EVSE. `TC_C_45_CS` shows that the master pass started no transaction by starting one with another token afterwards. `TC_C_14_CS` has the CSMS answer the confirming `Authorize` without a group, so only the cache can name it. The `Ended` event carries the master pass token |
| `local-list-auth` | `TC_D_07_CS`, `TC_C_29_CS`, `TC_C_30_CS`, `TC_C_40_CS`, `TC_C_43_CS` | all steps | The reboot of `TC_D_07_CS` is a `Reset`; the scenario station keeps no state file, so persistence on disk is not exercised here. `TC_C_43_CS` checks that an `Invalid` token of the group of the running transaction is answered `Invalid` and sends no event. The absence of an event is not asserted directly |
| `certificates` | `TC_M_01_CS` to `TC_M_04_CS`, `TC_M_07_CS`, `TC_M_12_CS`, `TC_M_18_CS`, `TC_M_19_CS`, `TC_M_20_CS`, `TC_M_22_CS`; `TC_A_14_CS` and `TC_A_15_CS` in part | install, list and delete of roots; the certificate request after a trigger; a refused `CertificateSigned` | The roots are fixed self-signed test certificates. The script has no signing CA, so `CertificateSigned` carries a certificate for another key (refused, `InvalidChargingStationCertificate` reported) instead of an expired one; an accepted certificate, the reconnect with it (`TC_A_11_CS`) and the back-off (`TC_A_23_CS`) are covered by the integration tests of the station only |

Test cases listed by title (`TC_G_06_CS`, `TC_G_08_CS`, `TC_G_10_CS`) follow the title only; the other cases were compared with their steps and validations.

Not in the family:

- `TC_E_41_CS`, `TC_E_42_CS`: the CSMS does not answer, so each attempt waits for the call timeout (30 s by default); `TC_E_50_CS` and `TC_E_51_CS` cover the same retry rule with CALLERROR answers.
- Authorization cache cases and the other Local Authorization List cases, `GetReport` case `TC_B_19_CS`, reservation cases `TC_H_07_CS` (the script cannot send a relative expiry) and `TC_H_13_CS` (`NonEvseSpecific` is true), and the master pass cases with a user interface (`TC_C_47_CS`, `TC_C_48_CS`): not in the family.
- Smart charging (part K): implemented, no scenario yet.
- Certificate cases that need a signing CA, a TLS connection or an ISO 15118 backend (`TC_A_11_CS`, `TC_A_12_CS`, `TC_A_23_CS`, `TC_M_15_CS`, `TC_M_24_CS` to `TC_M_29_CS`): implemented, not in the family.
- Firmware, monitoring and display messages: the station answers `NotSupported` or does not send the message.

## CSMS checks

The scenarios in `conformance/csms/v201/` (with `manual/` for the cases that need an operator and `registration/` for the boot cases) test a central system and are named after the CSMS test cases of Part 6; the ids and titles are those of OCPP 2.1 Edition 2 Part 6. How to run them is in [Scenarios](scenarios.md#csms-checks). Each one follows its test case; the differences:

| Test case | Differences from the test case |
| --- | --- |
| `TC_B_01_CSMS` | The station is already booted when the scenario starts; the checked BootNotification is a second one, with reason `Unknown` instead of `PowerUp`. Connector states are reported with `StatusNotification` only (no `NotifyEvent`) |
| `TC_C_02_CSMS`, `TC_C_06_CSMS`, `TC_C_07_CSMS` | The tokens come from variables; the type is `token_type` |
| `TC_E_03_CSMS`, `TC_E_04_CSMS` | The station sets `TxStartPoint` itself so that the transaction starts where the reusable states start it; the `Started` event of `TC_E_04_CSMS` has no `evse` (the cable is not plugged in yet) |
| `TC_E_07_CSMS`, `TC_E_15_CSMS` | The main steps are the same in both test cases; the scenarios differ in `TxStartPoint` and `TxStopPoint`. `<Configured Transaction Duration>` is not waited for |
| `TC_J_09_CSMS` | The three samples are sent one after another, not at the sampled-data interval; their timestamps are not compared |
| `TC_J_10_CSMS` | One periodic sample before the cable is unplugged; the intervals between timestamps are not compared |
| `TC_B_02_CSMS`, `TC_B_30_CSMS`, `TC_B_31_CSMS` | The central system is set up beforehand to answer the first boot `Pending` (`registration/`). The checked boot is the first one, with the reason the station boots with |
| `TC_B_31_CSMS` | The `Pending` variant only: a station that was answered `Rejected` answers every command of the central system with `SecurityError` (B03.FR.08), so the TriggerMessage cannot work |
| `TC_B_06_CSMS`, `TC_B_07_CSMS`, `TC_B_09_CSMS`, `TC_B_10_CSMS` | Whether the central system shows the values read or set is not checked |
| `TC_B_12_CSMS`, `TC_B_13_CSMS`, `TC_B_14_CSMS` | The answer to the last NotifyReport of the request is checked; whether the central system shows the report is not |
| `TC_B_20_CSMS`, `TC_B_21_CSMS`, `TC_B_22_CSMS` | Connector states after the reboot are reported with `StatusNotification` only (no `NotifyEvent`); `TC_B_21_CSMS` stops the transaction with the token (`Ended` with `StopAuthorized`) |
| `TC_D_01_CSMS`, `TC_D_02_CSMS` | The optional GetLocalListVersion is answered with version 1 by a `reply` step |
| `TC_F_04_CSMS` | `EVConnectionTimeOut` is set to 3 s; the station ends the transaction with an `Ended` event (trigger `EVConnectTimeout`) where the test case shows `Updated` |
| `TC_F_23_CSMS`, `TC_F_24_CSMS` | No `NotifyEvent` next to the StatusNotification |
| `TC_G_04_CSMS`, `TC_G_06_CSMS`, `TC_G_08_CSMS`, `TC_K_05_CSMS` | The starting state (inoperative, a profile on the station) is set by the operator in a first `manual_action` |
| `TC_H_08_CSMS` | No StatusNotification `Reserved` is checked for a reservation without an EVSE |
| `TC_K_01_CSMS` to `TC_K_60_CSMS` | Configured values (stack level, rate unit, durations) are checked for their type only, `validFrom` and `startSchedule` for being a date-time, not for being now; `TC_K_29_CSMS` checks the request only (the station has no profile to report) |
| manual cases | Each operator step waits for the command the operator triggers; what the central system shows the operator is not checked. The EVSE is 1 and the connector 1 |
| all | Answers to messages the test case does not validate are checked only for being a CALLRESULT valid against the response schema. Scenarios that start a transaction end it again |

Not in the set yet:

- `TC_B_58_CSMS` (subprotocol negotiation): a scenario cannot offer several subprotocols. `kirby-ocpp check --protocol ocpp2.0.1 --ws-subprotocol ocpp0.1` covers the refused offer.
- `TC_B_08_CSMS`: the station holds `DeviceDataCtrlr.ItemsPerMessage` read-only at 100, so the limit of 4 the test case needs cannot be set.
- Reset of a single EVSE and `ImmediateAndResume` (`TC_B_25_CSMS`, `TC_B_26_CSMS`, `TC_B_27_CSMS` and the 2.1-only reset cases), network profiles (`TC_B_42_CSMS`, `TC_B_44_CSMS`), clock-aligned and signed meter values, cost, ISO 15118 and the parts that the station does not implement.

## CSMS side (`kirby-csms`)

A 2.0.1 session is handled by the same listener as 1.6 (see [CSMS](csms.md#connecting-stations)).

| Topic | Behavior |
| --- | --- |
| Subprotocol | Chosen by the `--subprotocol` policy (default `require:ocpp1.6,ocpp2.0.1`); a session without a known subprotocol is handled as 1.6 |
| Station id | 1 to 48 characters from `a-z A-Z 0-9 * - _ = + | @ .` (OCPP-J section 3.1.1); another id is refused with HTTP 400, before the credentials are checked |
| Authentication | Basic Auth with the literal key only (no hex decoding); security profile 3 compares the certificate Common Name with the station id |
| Inbound validation | Station CALLs are validated against the 2.0.1 schemas; CALLERRORs use the 2.0.1 spelling. An action the station may not send gets `NotSupported` (defined) or `NotImplemented` (unknown name) |
| Replies | Canned replies for the 25 actions a station may send, valid against the response schemas; `Authorize` and `TransactionEvent` answer by token value (`BADTAG`, `EXPIREDAUTH` and so on), rules and faults can replace them |
| Registration | The boot answer is `Accepted` unless a rule or fault changes it. The registration gate applies (B02.FR.09, B03.FR.07): after a `Pending` answer every CALL other than `BootNotification`, `NotifyReport` and the messages a `TriggerMessage` of that window asked for gets `SecurityError`, after `Rejected` every CALL other than `BootNotification`; a fault on the action comes first (see [CSMS](csms.md#registration-gate)) |
| State | `state.v2` tracks EVSEs and connectors, transactions (keyed by the station-made id), the latest meter values and counters; a repeated `seqNo` is a duplicate; events may arrive late, and an event after `Ended` never reopens a transaction; device-model values from `NotifyReport` are not stored |
| Commands | Any 2.0.1 action can be sent with a raw payload (`call`); typed commands use the schemas of the station's protocol. The terminal and web UIs have forms for `InstallCertificate`, `GetInstalledCertificateIds`, `DeleteCertificate` and `CertificateSigned` |
| Certificates (A02, A03, M03-M05) | `SignCertificate` is answered `Accepted` and folded into `certificate_request` with its `certificateType`; the answer to `GetInstalledCertificateIds` is folded into `installed_certificates` per certificate type. With a [signing CA](csms.md#signing-ca) the CSMS signs the CSR and sends `CertificateSigned` with the leaf and the CA certificate and the request's `certificateType` (A02.FR.14); a `ChargingStationCertificate` or untyped CSR must have the station id as Common Name, otherwise nothing is sent. `sign_certificate` signs the last CSR again, also already expired (TC_A_14). The CSMS has no ISO 15118 backend: `Get15118EVCertificate` and `GetCertificateStatus` answer `Failed` |
| Rules and faults | A rule or fault with a `protocol` applies only to stations that negotiated it |
