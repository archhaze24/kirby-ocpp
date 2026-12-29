# Station check coverage

Every charging-station test case of OCPP Part 6 (OCPP 2.0.1 Edition 4 and OCPP 2.1 Edition 2), with the station check that follows it. A station check is a [CSMS script](scenarios.md#csms-scripts) that `kirby-csms` runs against a charging station. The requirements are the functional requirement ids of Part 2 that the test case names (the use cases when it names none). A check that passes shows that the charging station answered as the test case expects in that run; it is not a certification.

This page is generated from [`conformance/station/test-cases.toml`](../conformance/station/test-cases.toml) (the test cases), [`conformance/station/coverage.toml`](../conformance/station/coverage.toml) (why a case has no check) and the checks; `crates/kirby-csms/tests/station_checks.rs` fails when it is out of date.

## Summary

Checked totals include partial checks. See the limits for [2.0.1](OCPP_2.0.1_CONFORMANCE.md#station-checks) and [2.1](OCPP_2.1_CONFORMANCE.md#station-checks).

| Block | 2.0.1 cases | 2.0.1 checked | 2.1 cases | 2.1 checked |
| --- | --- | --- | --- | --- |
| [A Security](#a-security) | 16 | 11 | 16 | 11 |
| [B Provisioning](#b-provisioning) | 48 | 46 | 61 | 56 |
| [C Authorization](#c-authorization) | 55 | 48 | 78 | 72 |
| [D Local authorization list management](#d-local-authorization-list-management) | 9 | 9 | 9 | 9 |
| [E Transactions](#e-transactions) | 47 | 46 | 61 | 60 |
| [F Remote control](#f-remote-control) | 24 | 22 | 25 | 22 |
| [G Availability](#g-availability) | 21 | 21 | 21 | 21 |
| [H Reservation](#h-reservation) | 21 | 21 | 21 | 21 |
| [I Tariff and cost](#i-tariff-and-cost) | 3 | 3 | 25 | 3 |
| [J Meter values](#j-meter-values) | 10 | 10 | 10 | 10 |
| [K Smart charging](#k-smart-charging) | 44 | 29 | 76 | 46 |
| [L Firmware management](#l-firmware-management) | 15 | 0 | 15 | 0 |
| [M ISO 15118 certificate management](#m-iso-15118-certificate-management) | 25 | 17 | 27 | 18 |
| [N Diagnostics](#n-diagnostics) | 52 | 0 | 61 | 0 |
| [O Display message](#o-display-message) | 31 | 0 | 33 | 0 |
| [P Data transfer](#p-data-transfer) | 3 | 3 | 3 | 3 |
| [Q Bidirectional power transfer](#q-bidirectional-power-transfer) | 0 | 0 | 25 | 0 |
| [R DER control](#r-der-control) | 0 | 0 | 8 | 0 |
| [S Battery swapping](#s-battery-swapping) | 0 | 0 | 3 | 0 |
| All | 424 | 286 | 578 | 352 |

## A Security

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_A_01_CS` | Basic Authentication - Valid username/password combination | A00.FR.202, A00.FR.203, A00.FR.204, A00.FR.205, A00.FR.301, A00.FR.302, A00.FR.304, B01.FR.01, B01.FR.05, B01.FR.09 | [2.0.1](../conformance/station/v201/security/TC_A_01_CS.toml), [2.1](../conformance/station/v21/security/TC_A_01_CS.toml) |
| `TC_A_04_CS` | TLS - server-side certificate - Valid certificate | A00.FR.309, A00.FR.312, A00.FR.313, A00.FR.319, A00.FR.321, A00.FR.412, A00.FR.422 | Not checked: The script cannot select and test each required TLS cipher suite separately. |
| `TC_A_05_CS` | TLS - server-side certificate - Invalid certificate | A00.FR.309, A00.FR.310, A00.FR.311, A00.FR.412, A00.FR.413, A00.FR.414 | Not checked: The script needs to change the TLS settings between connection attempts and verify a failed handshake. |
| `TC_A_06_CS` | TLS - server-side certificate - TLS version too low | A00.FR.314, A00.FR.316, A00.FR.416, A00.FR.417, A00.FR.419 | Not checked: The script needs to change the TLS settings between connection attempts and verify a failed handshake. |
| `TC_A_07_CS` | TLS - Client-side certificate - valid certificate | A00.FR.401, A00.FR.402, A00.FR.415, A00.FR.416, A00.FR.422, A00.FR.502, A00.FR.503, A00.FR.507, A00.FR.508, A00.FR.511 | Not checked: The script cannot select and test each required TLS cipher suite separately. |
| `TC_A_09_CS` | Update Charging Station Password for HTTP Basic Authentication - Accepted | A01.FR.01, A01.FR.11, A01.FR.12, B01.FR.01 | [2.0.1](../conformance/station/v201/security/TC_A_09_CS.toml), [2.1](../conformance/station/v21/security/TC_A_09_CS.toml) |
| `TC_A_10_CS` | Update Charging Station Password for HTTP Basic Authentication - Rejected | A01.FR.01, A01.FR.11, A01.FR.12 | [2.0.1](../conformance/station/v201/security/TC_A_10_CS.toml), [2.1](../conformance/station/v21/security/TC_A_10_CS.toml) |
| `TC_A_11_CS` | Update Charging Station Certificate by request of CSMS - Success - Charging Station Certificate | A02.FR.02, A02.FR.03, A02.FR.06, A02.FR.08, A02.FR.09, F06.FR.04, F06.FR.05, F06.FR.10 | [2.0.1](../conformance/station/v201/security/TC_A_11_CS.toml), [2.1](../conformance/station/v21/security/TC_A_11_CS.toml) |
| `TC_A_12_CS` | Update Charging Station Certificate by request of CSMS - Success - V2G Certificate | A02.FR.02, A02.FR.03, A02.FR.06, A02.FR.13, A02.FR.15, F06.FR.04, F06.FR.05, F06.FR.10 | [2.0.1](../conformance/station/v201/security/TC_A_12_CS.toml), [2.1](../conformance/station/v21/security/TC_A_12_CS.toml) |
| `TC_A_14_CS` | Update Charging Station Certificate by request of CSMS - Invalid certificate | A02.FR.07, A03.FR.07 | [2.0.1](../conformance/station/v201/security/TC_A_14_CS.toml), [2.1](../conformance/station/v21/security/TC_A_14_CS.toml) |
| `TC_A_15_CS` | Update Charging Station Certificate by request of CSMS - SignCertificateRequest Rejected | use case A02 | [2.0.1](../conformance/station/v201/security/TC_A_15_CS.toml), [2.1](../conformance/station/v21/security/TC_A_15_CS.toml) |
| `TC_A_19_CS` | Upgrade Charging Station Security Profile - Accepted | A05.FR.04, A05.FR.05, A05.FR.06 | Not checked: The check needs a listener that changes security profiles during the run and verifies the switch on the next connection. |
| `TC_A_20_CS` | Upgrade Charging Station Security Profile - No valid CSMSRootCertificate installed | A05.FR.02 | [2.0.1](../conformance/station/v201/security/TC_A_20_CS.toml), [2.1](../conformance/station/v21/security/TC_A_20_CS.toml) |
| `TC_A_21_CS` | Upgrade Charging Station Security Profile - No valid ChargingStationCertificate installed | A05.FR.03 | [2.0.1](../conformance/station/v201/security/TC_A_21_CS.toml), [2.1](../conformance/station/v21/security/TC_A_21_CS.toml) |
| `TC_A_22_CS` | Upgrade Charging Station Security Profile - Downgrade security profile - Rejected | B09.FR.04 | [2.0.1](../conformance/station/v201/security/TC_A_22_CS.toml), [2.1](../conformance/station/v21/security/TC_A_22_CS.toml) |
| `TC_A_23_CS` | Update Charging Station Certificate by request of CSMS - CertificateSignedRequest Timeout | A02.FR.17, A02.FR.18 | [2.0.1](../conformance/station/v201/security/TC_A_23_CS.toml), [2.1](../conformance/station/v21/security/TC_A_23_CS.toml) |

## B Provisioning

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_B_01_CS` | Cold Boot Charging Station - Accepted | B01.FR.01, B01.FR.05, B01.FR.09 | [2.0.1](../conformance/station/v201/TC_B_01_CS.toml), [2.1](../conformance/station/v21/TC_B_01_CS.toml) |
| `TC_B_02_CS` | Cold Boot Charging Station - Pending | B02.FR.01, B02.FR.02, B02.FR.04, B02.FR.05, B02.FR.06, B02.FR.08, F06.FR.17 | [2.0.1](../conformance/station/v201/boot/TC_B_02_CS.toml), [2.1](../conformance/station/v21/boot/TC_B_02_CS.toml) |
| `TC_B_03_CS` | Cold Boot Charging Station - Rejected | B03.FR.02, B03.FR.04, B03.FR.06 | [2.0.1](../conformance/station/v201/boot/TC_B_03_CS.toml), [2.1](../conformance/station/v21/boot/TC_B_03_CS.toml) |
| `TC_B_06_CS` | Get Variables - single value | B06.FR.01, B06.FR.02, B06.FR.03, B06.FR.04, B06.FR.10, B06.FR.11 | [2.0.1](../conformance/station/v201/TC_B_06_CS.toml), [2.1](../conformance/station/v21/TC_B_06_CS.toml) |
| `TC_B_07_CS` | Get Variables - multiple values | B06.FR.01, B06.FR.02, B06.FR.03, B06.FR.04, B06.FR.10 | [2.0.1](../conformance/station/v201/TC_B_07_CS.toml), [2.1](../conformance/station/v21/TC_B_07_CS.toml) |
| `TC_B_09_CS` | Set Variables - single value | B05.FR.01, B05.FR.02, B05.FR.03, B05.FR.10, B05.FR.12 | [2.0.1](../conformance/station/v201/TC_B_09_CS.toml), [2.1](../conformance/station/v21/TC_B_09_CS.toml) |
| `TC_B_10_CS` | Set Variables - multiple values | B05.FR.01, B05.FR.02, B05.FR.03, B05.FR.10, B05.FR.12 | [2.0.1](../conformance/station/v201/TC_B_10_CS.toml), [2.1](../conformance/station/v21/TC_B_10_CS.toml) |
| `TC_B_11_CS` | Set Variables - invalidly formatted values | B05.FR.07 | [2.0.1](../conformance/station/v201/TC_B_11_CS.toml), [2.1](../conformance/station/v21/TC_B_11_CS.toml) |
| `TC_B_12_CS` | Get Base Report - ConfigurationInventory | B07.FR.01, B07.FR.03, B07.FR.04, B07.FR.07, B07.FR.10, B07.FR.12 | [2.0.1](../conformance/station/v201/TC_B_12_CS.toml), [2.1](../conformance/station/v21/TC_B_12_CS.toml) |
| `TC_B_13_CS` | Get Base Report - FullInventory | B07.FR.01, B07.FR.03, B07.FR.04, B07.FR.08, B07.FR.10, B07.FR.12 | [2.0.1](../conformance/station/v201/TC_B_13_CS.toml), [2.1](../conformance/station/v21/TC_B_13_CS.toml) |
| `TC_B_14_CS` | Get Base Report - SummaryInventory | B07.FR.01, B07.FR.03, B07.FR.04, B07.FR.09, B07.FR.10, B07.FR.12 | [2.0.1](../conformance/station/v201/TC_B_14_CS.toml), [2.1](../conformance/station/v21/TC_B_14_CS.toml) |
| `TC_B_15_CS` | Get Base Report - Not Supported base report | B07.FR.02 | [2.0.1](../conformance/station/v201/TC_B_15_CS.toml), [2.1](../conformance/station/v21/TC_B_15_CS.toml) |
| `TC_B_16_CS` | Get Custom Report - with component criteria | B08.FR.01, B08.FR.03, B08.FR.04, B08.FR.07, B08.FR.09, B08.FR.10, B08.FR.12, B08.FR.13, B08.FR.14, B06.FR.09 | [2.0.1](../conformance/station/v201/TC_B_16_CS.toml), [2.1](../conformance/station/v21/TC_B_16_CS.toml) |
| `TC_B_17_CS` | Get Custom Report - with component/variable | B08.FR.01, B08.FR.03, B08.FR.04, B08.FR.11, B08.FR.12, B08.FR.14 | [2.0.1](../conformance/station/v201/TC_B_17_CS.toml), [2.1](../conformance/station/v21/TC_B_17_CS.toml) |
| `TC_B_18_CS` | Get Custom Report - with component criteria and component/variable | B08.FR.01, B08.FR.03, B08.FR.04, B08.FR.05, B08.FR.11, B08.FR.12, B08.FR.14, B08.FR.15 | [2.0.1](../conformance/station/v201/TC_B_18_CS.toml), [2.1](../conformance/station/v21/TC_B_18_CS.toml) |
| `TC_B_19_CS` | Get Custom Report - for unknown component criteria | B08.FR.02 | [2.0.1](../conformance/station/v201/TC_B_19_CS.toml), [2.1](../conformance/station/v21/TC_B_19_CS.toml) |
| `TC_B_20_CS` | Reset Charging Station - Without ongoing transaction - OnIdle | B11.FR.01, B11.FR.03, B11.FR.04, B01.FR.03 | [2.0.1](../conformance/station/v201/TC_B_20_CS.toml), [2.1](../conformance/station/v21/TC_B_20_CS.toml) |
| `TC_B_21_CS` | Reset Charging Station - With Ongoing Transaction - OnIdle | B12.FR.01, B12.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_B_21_CS.toml), [2.1](../conformance/station/v21/manual/TC_B_21_CS.toml) |
| `TC_B_22_CS` | Reset Charging Station - With Ongoing Transaction - Immediate | B12.FR.02, B12.FR.04, E07.FR.03, B01.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_B_22_CS.toml), [2.1](../conformance/station/v21/manual/TC_B_22_CS.toml) |
| `TC_B_23_CS` | Reset Charging Station - Unavailable persists reset | B11.FR.01, B11.FR.02, B11.FR.03, B11.FR.04, B01.FR.03 | [2.0.1](../conformance/station/v201/TC_B_23_CS.toml), [2.1](../conformance/station/v21/TC_B_23_CS.toml) |
| `TC_B_24_CS` | Reset Charging Station - Reserved persists reset | B11.FR.01, B11.FR.03, B11.FR.04, B11.FR.05, B01.FR.03 | [2.0.1](../conformance/station/v201/TC_B_24_CS.toml), [2.1](../conformance/station/v21/TC_B_24_CS.toml) |
| `TC_B_25_CS` | Reset EVSE - Without ongoing transaction | B11.FR.01, B11.FR.08, B11.FR.10 | [2.0.1](../conformance/station/v201/TC_B_25_CS.toml), [2.1](../conformance/station/v21/TC_B_25_CS.toml) |
| `TC_B_26_CS` | Reset EVSE - With Ongoing Transaction - OnIdle | B12.FR.01, B12.FR.07 | [2.0.1](../conformance/station/v201/manual/TC_B_26_CS.toml), [2.1](../conformance/station/v21/manual/TC_B_26_CS.toml) |
| `TC_B_27_CS` | Reset EVSE - With Ongoing Transaction - Immediate | B12.FR.02, B12.FR.08, E07.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_B_27_CS.toml), [2.1](../conformance/station/v21/manual/TC_B_27_CS.toml) |
| `TC_B_28_CS` | Reset EVSE - Not Supported | B11.FR.01, B11.FR.09, B12.FR.01, B12.FR.09 | [2.0.1](../conformance/station/v201/TC_B_28_CS.toml), [2.1](../conformance/station/v21/TC_B_28_CS.toml) |
| `TC_B_29_CS` | Reset EVSE - With ongoing transaction - Not Supported | B12.FR.01, B12.FR.09 | [2.0.1](../conformance/station/v201/manual/TC_B_29_CS.toml), [2.1](../conformance/station/v21/manual/TC_B_29_CS.toml) |
| `TC_B_30_CS` | Cold Boot Charging Station - Pending/Rejected - SecurityError | B03.FR.08 | [2.0.1](../conformance/station/v201/TC_B_30_CS.toml), [2.1](../conformance/station/v21/TC_B_30_CS.toml) |
| `TC_B_32_CS` | Get Variables - Unknown component | B06.FR.06 | [2.0.1](../conformance/station/v201/TC_B_32_CS.toml), [2.1](../conformance/station/v21/TC_B_32_CS.toml) |
| `TC_B_33_CS` | Get Variables - Unknown variable | B06.FR.07 | [2.0.1](../conformance/station/v201/TC_B_33_CS.toml), [2.1](../conformance/station/v21/TC_B_33_CS.toml) |
| `TC_B_34_CS` | Get Variables - Not supported attribute type | B06.FR.08 | [2.0.1](../conformance/station/v201/TC_B_34_CS.toml), [2.1](../conformance/station/v21/TC_B_34_CS.toml) |
| `TC_B_35_CS` | Set Variables - Unknown component | B05.FR.04 | [2.0.1](../conformance/station/v201/TC_B_35_CS.toml), [2.1](../conformance/station/v21/TC_B_35_CS.toml) |
| `TC_B_36_CS` | Set Variables - Unknown variable | B05.FR.05 | [2.0.1](../conformance/station/v201/TC_B_36_CS.toml), [2.1](../conformance/station/v21/TC_B_36_CS.toml) |
| `TC_B_37_CS` | Set Variables - Not supported attribute type | B05.FR.06 | [2.0.1](../conformance/station/v201/TC_B_37_CS.toml), [2.1](../conformance/station/v21/TC_B_37_CS.toml) |
| `TC_B_39_CS` | Set Variables - Read-only | B05.FR.09 | [2.0.1](../conformance/station/v201/TC_B_39_CS.toml), [2.1](../conformance/station/v21/TC_B_39_CS.toml) |
| `TC_B_41_CS` | Reset Charging Station - With multiple ongoing transactions - OnIdle | B12.FR.01, B12.FR.03, E07.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_B_41_CS.toml), [2.1](../conformance/station/v21/manual/TC_B_41_CS.toml) |
| `TC_B_43_CS` | Set new NetworkConnectionProfile - Rejected | B09.FR.02 | [2.0.1](../conformance/station/v201/TC_B_43_CS.toml), [2.1](../conformance/station/v21/TC_B_43_CS.toml) |
| `TC_B_45_CS` | Migrate to new ConnectionProfile - Success - Same CSMS Root | B09.FR.01, B10.FR.01, B10.FR.04, B10.FR.06 | [2.0.1](../conformance/station/v201/security/TC_B_45_CS.toml), [2.1](../conformance/station/v21/security/TC_B_45_CS.toml) |
| `TC_B_46_CS` | Migrate to new ConnectionProfile - Fallback mechanism - Same CSMS Root | B10.FR.03, B10.FR.04 | [2.0.1](../conformance/station/v201/security/TC_B_46_CS.toml), [2.1](../conformance/station/v21/security/TC_B_46_CS.toml) |
| `TC_B_47_CS` | Migrate to new ConnectionProfile - Fallback after NetworkProfileConnectionAttempts per NetworkConfigurationPriority failed - New CSMS Root - New CSMS | B10.FR.07, M05.FR.15, M05.FR.16 | Not checked: The profile check uses a single TLS listener. These cases need a second CSMS with a different root certificate. |
| `TC_B_49_CS` | Migrate to new ConnectionProfile - Fallback after NetworkProfileConnectionAttempts per NetworkConfigurationPriority failed - Same CSMS Root | B10.FR.03, B10.FR.07 | [2.0.1](../conformance/station/v201/security/TC_B_49_CS.toml), [2.1](../conformance/station/v21/security/TC_B_49_CS.toml) |
| `TC_B_50_CS` | Migrate to new ConnectionProfile - Success - New CSMS Root - New CSMS | M05.FR.13 | Not checked: The profile check uses a single TLS listener. These cases need a second CSMS with a different root certificate. |
| `TC_B_51_CS` | Status change during offline period - > Offline Threshold | B04.FR.01 | [2.0.1](../conformance/station/v201/manual/TC_B_51_CS.toml), [2.1](../conformance/station/v21/manual/TC_B_51_CS.toml) |
| `TC_B_52_CS` | Status change during offline period - < Offline Threshold | B04.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_B_52_CS.toml), [2.1](../conformance/station/v21/manual/TC_B_52_CS.toml) |
| `TC_B_53_CS` | Get Base Report - Test mandatory DM variables via FullInventory | use case B07 | [2.0.1](../conformance/station/v201/TC_B_53_CS.toml), [2.1](../conformance/station/v21/TC_B_53_CS.toml) |
| `TC_B_54_CS` | Get Custom Report - with component/variable, but no instance | B08.FR.01, B08.FR.03, B08.FR.04, B08.FR.11, B08.FR.12, B08.FR.14 | [2.0.1](../conformance/station/v201/TC_B_54_CS.toml), [2.1](../conformance/station/v21/TC_B_54_CS.toml) |
| `TC_B_55_CS` | Get Custom Report - with component/variable/instance | B08.FR.01, B08.FR.03, B08.FR.04, B08.FR.11, B08.FR.12, B08.FR.14 | [2.0.1](../conformance/station/v201/TC_B_55_CS.toml), [2.1](../conformance/station/v21/TC_B_55_CS.toml) |
| `TC_B_56_CS` | Get Custom Report - with component/variable, but no evseId | B08.FR.01, B08.FR.03, B08.FR.04, B08.FR.11, B08.FR.12, B08.FR.14 | [2.0.1](../conformance/station/v201/TC_B_56_CS.toml), [2.1](../conformance/station/v21/TC_B_56_CS.toml) |
| `TC_B_57_CS` | Network Reconnection - After connection loss | none named | [2.0.1](../conformance/station/v201/TC_B_57_CS.toml), [2.1](../conformance/station/v21/TC_B_57_CS.toml) |
| `TC_B_100_CS` (2.1 only) | Set new NetworkConnectionProfile - Identity and password | B09.FR.01, B09.FR.08, B09.FR.09, B09.FR.11, B09.FR.12 | [2.1](../conformance/station/v21/security/TC_B_100_CS.toml) |
| `TC_B_101_CS` (2.1 only) | Reset ImmediateAndResume - With Ongoing Transaction - TxResumptionTimeout 0 or <omitted> - Rejected | B13.FR.01 | [2.1](../conformance/station/v21/manual/TC_B_101_CS.toml) |
| `TC_B_102_CS` (2.1 only) | Reset ImmediateAndResume - With ongoing transaction - Energy Transfer Suspended | B13.FR.03, B13.FR.04, B13.FR.20, B13.FR.23, B13.FR.25, B13.FR.30 | [2.1](../conformance/station/v21/manual/TC_B_102_CS.toml) |
| `TC_B_103_CS` (2.1 only) | Reset ImmediateAndResume - With Ongoing Transaction - Resuming Energy Transfer | B13.FR.03, B13.FR.04, B13.FR.20, B13.FR.23, B13.FR.24, B13.FR.30 | [2.1](../conformance/station/v21/manual/TC_B_103_CS.toml) |
| `TC_B_104_CS` (2.1 only) | Reset ImmediateAndResume - Without ongoing transaction | B13.FR.02 | [2.1](../conformance/station/v21/TC_B_104_CS.toml) |
| `TC_B_105_CS` (2.1 only) | Set new NetworkConnectionProfile - Add new NetworkConfiguration using SetVariables | B09.FR.10, B09.FR.23 | [2.1](../conformance/station/v21/security/TC_B_105_CS.toml) |
| `TC_B_107_CS` (2.1 only) | Set new NetworkConnectionProfile - Add and remove slot from NetworkConfigurationPriority | B09.FR.20, B09.FR.33, B09.FR.34 | [2.1](../conformance/station/v21/security/TC_B_107_CS.toml) |
| `TC_B_108_CS` (2.1 only) | Set new NetworkConnectionProfile - Prevent overwriting configured Network Profile slot | B09.FR.22 | [2.1](../conformance/station/v21/security/TC_B_108_CS.toml) |
| `TC_B_109_CS` (2.1 only) | Set new NetworkConnectionProfile - When changing SecurityCtrlr.Identity/BasicAuthPassword the NetworkProfiles.Identity/BasicAuthPassword must be cleared | B09.FR.16, B09.FR.18, B09.FR.26, B09.FR.27 | Not checked: The emulator does not expose SecurityCtrlr.Identity or support switching the active station identity. |
| `TC_B_110_CS` (2.1 only) | Set new NetworkConnectionProfile - No security downgrade to profile #1 | B09.FR.31 | Not checked: The emulator does not support enabling SecurityCtrlr.AllowSecurityProfileDowngrade. |
| `TC_B_111_CS` (2.1 only) | Set new NetworkConnectionProfile - No security downgrade to profile #1 - DM | B09.FR.32 | Not checked: The emulator does not support enabling SecurityCtrlr.AllowSecurityProfileDowngrade. |
| `TC_B_112_CS` (2.1 only) | Set new NetworkConnectionProfile - AllowSecurityDowngrade is false | B09.FR.04 | [2.1](../conformance/station/v21/security/TC_B_112_CS.toml) |
| `TC_B_113_CS` (2.1 only) | Set new NetworkConnectionProfile - AllowSecurityDowngrade = false - DM | B09.FR.35 | [2.1](../conformance/station/v21/security/TC_B_113_CS.toml) |

## C Authorization

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_C_02_CS` | Local start transaction - Authorization Invalid/Unknown | C01.FR.02, C06.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_02_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_02_CS.toml) |
| `TC_C_04_CS` | Local Stop Transaction - Different idToken | C01.FR.02, C01.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_04_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_04_CS.toml) |
| `TC_C_05_CS` | Local start transaction - Authorization invalid - Cable lock | C01.FR.02, C06.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_05_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_05_CS.toml) |
| `TC_C_06_CS` | Local start transaction - Authorization Blocked | C01.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_06_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_06_CS.toml) |
| `TC_C_07_CS` | Local start transaction - Authorization Expired | C01.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_07_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_07_CS.toml) |
| `TC_C_08_CS` | Authorization through authorization cache - Accepted | C12.FR.02, C12.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_C_08_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_08_CS.toml) |
| `TC_C_09_CS` | Authorization through authorization cache - Invalid & Not Accepted | C12.FR.05, C10.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_09_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_09_CS.toml) |
| `TC_C_10_CS` | Authorization through authorization cache - Blocked | C12.FR.05, C10.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_10_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_10_CS.toml) |
| `TC_C_11_CS` | Authorization through authorization cache - Expired | C12.FR.05, C10.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_11_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_11_CS.toml) |
| `TC_C_12_CS` | Authorization through authorization cache - Invalid & Accepted | C12.FR.05, C10.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_12_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_12_CS.toml) |
| `TC_C_13_CS` | Authorization through authorization cache - Accepted but cable not connected yet. | C12.FR.02, C12.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_C_13_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_13_CS.toml) |
| `TC_C_14_CS` | Authorization through authorization cache - GroupID equal to MasterPassGroupId. | C16.FR.03, C12.FR.09 | [2.0.1](../conformance/station/v201/manual/TC_C_14_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_14_CS.toml) |
| `TC_C_15_CS` | Authorization through authorization cache - StopTxOnInvalidId = false, MaxEnergyOnInvalidId > 0 | C12.FR.02, C12.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_C_15_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_15_CS.toml) |
| `TC_C_16_CS` | Authorization through authorization cache - StopTxOnInvalidId = true | C12.FR.02, C12.FR.04, C15.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_C_16_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_16_CS.toml) |
| `TC_C_17_CS` | Authorization through authorization cache - StopTxOnInvalidId = false | C12.FR.02, C12.FR.04, C15.FR.06 | [2.0.1](../conformance/station/v201/manual/TC_C_17_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_17_CS.toml) |
| `TC_C_18_CS` | Authorization through authorization cache - StopTxOnInvalidId = true, MaxEnergyOnInvalidId > 0 | C12.FR.02, C12.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_C_18_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_18_CS.toml) |
| `TC_C_21_CS` | Offline authorization through local authorization list - Accepted | C13.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_21_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_21_CS.toml) |
| `TC_C_22_CS` | Offline authorization through local authorization list - Invalid | C13.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_22_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_22_CS.toml) |
| `TC_C_23_CS` | Offline authorization through local authorization list - Blocked | C13.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_23_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_23_CS.toml) |
| `TC_C_24_CS` | Offline authorization through local authorization list - Expired | C13.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_24_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_24_CS.toml) |
| `TC_C_25_CS` | Offline authorization through local authorization list - Local Authorization List > Authorization Cache | C13.FR.01, C14.FR.01 | [2.0.1](../conformance/station/v201/manual/TC_C_25_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_25_CS.toml) |
| `TC_C_26_CS` | Offline Authorization - Unknown Id | C15.FR.02, C15.FR.06, C15.FR.08, C13.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_C_26_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_26_CS.toml) |
| `TC_C_27_CS` | Online authorization through local authorization list - Accepted | C14.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_27_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_27_CS.toml) |
| `TC_C_28_CS` | Online authorization through local authorization list - Invalid & Not Accepted | C14.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_28_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_28_CS.toml) |
| `TC_C_29_CS` | Online authorization through local authorization list - Blocked | C14.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_29_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_29_CS.toml) |
| `TC_C_30_CS` | Online authorization through local authorization list - Expired | C14.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_30_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_30_CS.toml) |
| `TC_C_31_CS` | Online authorization through local authorization list - Invalid & Accepted | C14.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_31_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_31_CS.toml) |
| `TC_C_32_CS` | Store Authorization Data in the Authorization Cache - Persistent over reboot | C10.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_32_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_32_CS.toml) |
| `TC_C_33_CS` | Store Authorization Data in the Authorization Cache - Update on AuthorizeResponse | C10.FR.04, C12.FR.06 | [2.0.1](../conformance/station/v201/manual/TC_C_33_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_33_CS.toml) |
| `TC_C_34_CS` | Store Authorization Data in the Authorization Cache - Update on TransactionResponse | C12.FR.06, C10.FR.05 | [2.0.1](../conformance/station/v201/manual/TC_C_34_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_34_CS.toml) |
| `TC_C_36_CS` | Store Authorization Data in the Authorization Cache - AuthCacheCtrlr.LocalPreAuthorize = false | C10.FR.11 | [2.0.1](../conformance/station/v201/manual/TC_C_36_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_36_CS.toml) |
| `TC_C_37_CS` | Clear Authorization Data in Authorization Cache - Accepted | C11.FR.02, C11.FR.03, C11.FR.01 | [2.0.1](../conformance/station/v201/manual/TC_C_37_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_37_CS.toml) |
| `TC_C_38_CS` | Clear Authorization Data in Authorization Cache - Rejected | C11.FR.02, C11.FR.04, C11.FR.01 | [2.0.1](../conformance/station/v201/TC_C_38_CS.toml), [2.1](../conformance/station/v21/TC_C_38_CS.toml) |
| `TC_C_39_CS` | Authorization by GroupId - Success | C09.FR.02, C09.FR.03, C09.FR.05 | [2.0.1](../conformance/station/v201/manual/TC_C_39_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_39_CS.toml) |
| `TC_C_40_CS` | Authorization by GroupId - Success with Local Authorization List | C09.FR.02, C09.FR.03, C09.FR.07 | [2.0.1](../conformance/station/v201/manual/TC_C_40_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_40_CS.toml) |
| `TC_C_41_CS` | Authorization by GroupId - Success with Authorization Cache | C09.FR.02, C09.FR.03, C09.FR.07 | [2.0.1](../conformance/station/v201/manual/TC_C_41_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_41_CS.toml) |
| `TC_C_42_CS` | Authorization by GroupId - Not stopped by GroupId | C09.FR.11 | [2.0.1](../conformance/station/v201/manual/TC_C_42_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_42_CS.toml) |
| `TC_C_43_CS` | Authorization by GroupId - Invalid status with Local Authorization List | C09.FR.02, C09.FR.03, C09.FR.07 | [2.0.1](../conformance/station/v201/manual/TC_C_43_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_43_CS.toml) |
| `TC_C_44_CS` | Authorization by GroupId - Invalid status with Authorization Cache | C09.FR.02, C09.FR.03, C09.FR.07 | [2.0.1](../conformance/station/v201/manual/TC_C_44_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_44_CS.toml) |
| `TC_C_45_CS` | Authorization by GroupId - Master pass - Not able to start transaction + groupId | C16.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_45_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_45_CS.toml) |
| `TC_C_46_CS` | Store Authorization Data in the Authorization Cache - AuthCacheLifeTime | C10.FR.08 | [2.0.1](../conformance/station/v201/manual/TC_C_46_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_46_CS.toml) |
| `TC_C_47_CS` | Stop Transaction with a Master Pass - With UI - All transactions | C16.FR.01 | [2.0.1](../conformance/station/v201/manual/TC_C_47_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_47_CS.toml) |
| `TC_C_48_CS` | Stop Transaction with a Master Pass - With UI - With UI - Specific transactions | C16.FR.01 | [2.0.1](../conformance/station/v201/manual/TC_C_48_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_48_CS.toml) |
| `TC_C_49_CS` | Stop Transaction with a Master Pass - Without UI | C16.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_49_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_49_CS.toml) |
| `TC_C_50_CS` | Authorization using Contract Certificates 15118 - Online - Local contract certificate validation - Accepted | C07.FR.01, C07.FR.02 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_C_51_CS` | Authorization using Contract Certificates 15118 - Online - Local contract certificate validation - Rejected | C07.FR.01, C07.FR.02 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_C_52_CS` | Authorization using Contract Certificates 15118 - Online - Central contract certificate validation - Accepted | C07.FR.01, C07.FR.02, C07.FR.06 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_C_53_CS` | Authorization using Contract Certificates 15118 - Online - Central contract validation fails | use case C07 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_C_54_CS` | Authorization using Contract Certificates 15118 - Offline - ContractValidationOffline is true | C07.FR.08, C07.FR.09, C07.FR.10, C07.FR.11, C07.FR.12 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_C_55_CS` | Authorization using Contract Certificates 15118 - Offline - ContractValidationOffline is false | C07.FR.07 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_C_56_CS` | Local start transaction - Authorization Unknown | C01.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_C_56_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_56_CS.toml) |
| `TC_C_57_CS` | Authorization through authorization cache - AuthCacheDisablePostAuthorize | C12.FR.05, C10.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_57_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_57_CS.toml) |
| `TC_C_58_CS` | Online authorization through local authorization list - LocalAuthListDisablePostAuthorize | C14.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_C_58_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_58_CS.toml) |
| `TC_C_100_CS` | Local start transaction - Authorization first - Cable plugin timeout | C01.FR.26 | [2.0.1](../conformance/station/v201/manual/TC_C_100_CS.toml), [2.1](../conformance/station/v21/manual/TC_C_100_CS.toml) |
| `TC_C_103_CS` (2.1 only) | Authorization with prepaid card - success | C17.FR.04 | [2.1](../conformance/station/v21/manual/TC_C_103_CS.toml) |
| `TC_C_104_CS` (2.1 only) | Authorization with prepaid card - no credit | C17.FR.05 | [2.1](../conformance/station/v21/manual/TC_C_104_CS.toml) |
| `TC_C_105_CS` (2.1 only) | Integrated Payment Terminal - CSMS rejects authorization | C18.FR.01, C18.FR.02, C18.FR.04, C18.FR.07 | [2.1](../conformance/station/v21/manual/TC_C_105_CS.toml) |
| `TC_C_106_CS` (2.1 only) | Integrated Payment Terminal - Only Payment Terminal authorises | C18.FR.01, C18.FR.02, C18.FR.03, C18.FR.06 | [2.1](../conformance/station/v21/manual/TC_C_106_CS.toml) |
| `TC_C_107_CS` (2.1 only) | Integrated Payment Terminal - Payment Terminal and CSMS authorises | C18.FR.01, C18.FR.02, C18.FR.04, C18.FR.05, C18.FR.06 | [2.1](../conformance/station/v21/manual/TC_C_107_CS.toml) |
| `TC_C_108_CS` (2.1 only) | Integrated Payment Terminal - VAT number validation | C18.FR.08 | [2.1](../conformance/station/v21/manual/TC_C_108_CS.toml) |
| `TC_C_109_CS` (2.1 only) | Integrated Payment Terminal - Cancelation prior to transaction - Only Payment Terminal authorised - EVConnectionTimeout | C18.FR.01, C18.FR.02, C18.FR.03, C19.FR.01 | [2.1](../conformance/station/v21/manual/TC_C_109_CS.toml) |
| `TC_C_110_CS` (2.1 only) | Integrated Payment Terminal - Cancelation prior to transaction - Payment Terminal and CSMS authorised - stopped by EV driver | C18.FR.01, C18.FR.02, C18.FR.05, C19.FR.01, C19.FR.02 | [2.1](../conformance/station/v21/manual/TC_C_110_CS.toml) |
| `TC_C_111_CS` (2.1 only) | Integrated Payment Terminal - Cancelation prior to transaction - Only Payment Terminal authorised - stopped by EV driver | C18.FR.01, C18.FR.02, C18.FR.03, C19.FR.01 | [2.1](../conformance/station/v21/manual/TC_C_111_CS.toml) |
| `TC_C_112_CS` (2.1 only) | Integrated Payment Terminal - Cancelation prior to transaction - Payment Terminal and CSMS authorised - EVConnectionTimeout | C18.FR.01, C18.FR.02, C18.FR.05, C19.FR.01, C19.FR.02 | [2.1](../conformance/station/v21/manual/TC_C_112_CS.toml) |
| `TC_C_113_CS` (2.1 only) | Integrated Payment Terminal - Cancelation after start of transaction - stopped by EV driver | C20.FR.01, C20.FR.03, C20.FR.04 | [2.1](../conformance/station/v21/manual/TC_C_113_CS.toml) |
| `TC_C_114_CS` (2.1 only) | Settlement at end of transaction - settled by CS, receipt by CS | C21.FR.01, C21.FR.02, C21.FR.04 | [2.1](../conformance/station/v21/manual/TC_C_114_CS.toml) |
| `TC_C_115_CS` (2.1 only) | Settlement at end of transaction - settled by CSMS | C21.FR.06 | [2.1](../conformance/station/v21/manual/TC_C_115_CS.toml) |
| `TC_C_116_CS` (2.1 only) | Settlement at end of transaction - settled by CS, receipt by CSMS | C21.FR.01, C21.FR.02, C21.FR.04 | [2.1](../conformance/station/v21/manual/TC_C_116_CS.toml) |
| `TC_C_119_CS` (2.1 only) | Settlement - is rejected or fails - Failed | C22.FR.02 | [2.1](../conformance/station/v21/manual/TC_C_119_CS.toml) |
| `TC_C_120_CS` (2.1 only) | Settlement - is rejected or fails - Rejected | C22.FR.01 | [2.1](../conformance/station/v21/manual/TC_C_120_CS.toml) |
| `TC_C_121_CS` (2.1 only) | Incremental authorization - increasing enabled | C23.FR.01, C23.FR.02 | [2.1](../conformance/station/v21/manual/TC_C_121_CS.toml) |
| `TC_C_122_CS` (2.1 only) | Incremental authorization - increasing disabled | C23.FR.01, E16.FR.05, E16.FR.06 | [2.1](../conformance/station/v21/manual/TC_C_122_CS.toml) |
| `TC_C_123_CS` (2.1 only) | Ad hoc payment via stand-alone payment terminal - local cost calculation | C24.FR.03, C24.FR.04 | [2.1](../conformance/station/v21/manual/TC_C_123_CS.toml) |
| `TC_C_124_CS` (2.1 only) | Ad hoc payment via stand-alone payment terminal - central cost calculation | C24.FR.03, C24.FR.04 | [2.1](../conformance/station/v21/manual/TC_C_124_CS.toml) |
| `TC_C_127_CS` | Ad hoc payment via static or dynamic QR code - no URL parameters | C25.FR.01, C25.FR.26, C25.FR.27, C25.FR.28 | [2.1](../conformance/station/v21/manual/TC_C_127_CS.toml). OCPP 2.0.1 lacks SetDefaultTariff and NotifyWebPaymentStarted. |
| `TC_C_128_CS` (2.1 only) | Ad hoc payment via static or dynamic QR code - URL parameter maxTime | C25.FR.01, C25.FR.03, C25.FR.04 | [2.1](../conformance/station/v21/manual/TC_C_128_CS.toml) |
| `TC_C_129_CS` (2.1 only) | Ad hoc payment via static or dynamic QR code - URL parameter maxCost | C25.FR.01, C25.FR.03, C25.FR.06, C25.FR.58 | [2.1](../conformance/station/v21/manual/TC_C_129_CS.toml) |
| `TC_C_130_CS` (2.1 only) | Ad hoc payment via static or dynamic QR code - URL parameter maxEnergy | C25.FR.01, C25.FR.03, C25.FR.05 | [2.1](../conformance/station/v21/manual/TC_C_130_CS.toml) |

## D Local authorization list management

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_D_01_CS` | Send Local Authorization List - Full | D01.FR.02, D01.FR.15 | [2.0.1](../conformance/station/v201/TC_D_01_CS.toml), [2.1](../conformance/station/v21/TC_D_01_CS.toml) |
| `TC_D_02_CS` | Send Local Authorization List - Differential Update | D01.FR.02, D01.FR.16 | [2.0.1](../conformance/station/v201/TC_D_02_CS.toml), [2.1](../conformance/station/v21/TC_D_02_CS.toml) |
| `TC_D_03_CS` | Send Local Authorization List - Differential Remove | D01.FR.02, D01.FR.17 | [2.0.1](../conformance/station/v201/TC_D_03_CS.toml), [2.1](../conformance/station/v21/TC_D_03_CS.toml) |
| `TC_D_04_CS` | Send Local Authorization List - Full with empy list | D01.FR.02, D01.FR.04 | [2.0.1](../conformance/station/v201/TC_D_04_CS.toml), [2.1](../conformance/station/v21/TC_D_04_CS.toml) |
| `TC_D_05_CS` | Send Local Authorization List - Differential with empty list | D01.FR.02, D01.FR.05 | [2.0.1](../conformance/station/v201/TC_D_05_CS.toml), [2.1](../conformance/station/v21/TC_D_05_CS.toml) |
| `TC_D_06_CS` | Send Local Authorization List - VersionMismatch | D01.FR.19 | [2.0.1](../conformance/station/v201/TC_D_06_CS.toml), [2.1](../conformance/station/v21/TC_D_06_CS.toml) |
| `TC_D_07_CS` | Send Local Authorization List - Persistent over reboot | D01.FR.10 | [2.0.1](../conformance/station/v201/TC_D_07_CS.toml), [2.1](../conformance/station/v21/TC_D_07_CS.toml) |
| `TC_D_08_CS` | Get Local List Version - Success | D02.FR.01 | [2.0.1](../conformance/station/v201/TC_D_08_CS.toml), [2.1](../conformance/station/v21/TC_D_08_CS.toml) |
| `TC_D_10_CS` | Get Local List Version - Function disabled | D02.FR.03 | [2.0.1](../conformance/station/v201/TC_D_10_CS.toml), [2.1](../conformance/station/v21/TC_D_10_CS.toml) |

## E Transactions

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_E_01_CS` | Start transaction options - PowerPathClosed | E01.FR.05, E01.FR.07, E01.FR.10, E01.FR.15, E01.FR.16 | [2.0.1](../conformance/station/v201/manual/TC_E_01_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_01_CS.toml) |
| `TC_E_02_CS` | Start transaction options - EnergyTransfer | E01.FR.06, E01.FR.07, E01.FR.10, E01.FR.15, E01.FR.16 | [2.0.1](../conformance/station/v201/manual/TC_E_02_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_02_CS.toml) |
| `TC_E_03_CS` | Local start transaction - Cable plugin first - Success | E02.FR.01, E02.FR.05, E02.FR.06, E02.FR.07, E02.FR.13, E02.FR.15, E02.FR.16, E02.FR.17, E01.FR.16, C01.FR.02, C02.FR.01, C06.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_E_03_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_03_CS.toml) |
| `TC_E_04_CS` | Local start transaction - Authorization first - Success | E03.FR.01, E03.FR.06, E03.FR.12, E01.FR.16, C01.FR.02, C02.FR.01, C06.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_E_04_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_04_CS.toml) |
| `TC_E_05_CS` | Local start transaction - Authorization first - Cable plugin timeout | E03.FR.01, E03.FR.05, E03.FR.06, E03.FR.12, C01.FR.02, C02.FR.01, C06.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_E_05_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_05_CS.toml) |
| `TC_E_06_CS` | Local Stop Transaction - Accepted | E07.FR.04, E06.FR.15, C01.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_E_06_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_06_CS.toml) |
| `TC_E_07_CS` | Stop transaction options - PowerPathClosed - Local stop | E06.FR.06, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_07_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_07_CS.toml) |
| `TC_E_08_CS` | Stop transaction options - EnergyTransfer stopped - StopAuthorized | E06.FR.07, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_08_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_08_CS.toml) |
| `TC_E_09_CS` | Start transaction options - EVConnected | E01.FR.02, E01.FR.07, E01.FR.10, E01.FR.15, E01.FR.16 | [2.0.1](../conformance/station/v201/manual/TC_E_09_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_09_CS.toml) |
| `TC_E_10_CS` | Start transaction options - Authorized - Local | E01.FR.03, E01.FR.07, E01.FR.10, E01.FR.15, E01.FR.16, C01.FR.02, C02.FR.01, C06.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_E_10_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_10_CS.toml) |
| `TC_E_11_CS` | Start transaction options - DataSigned | E01.FR.04, E01.FR.07, E01.FR.10, E01.FR.15, E01.FR.16 | [2.0.1](../conformance/station/v201/manual/TC_E_11_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_11_CS.toml) |
| `TC_E_12_CS` | Start transaction options - ParkingBayOccupied | E01.FR.01, E01.FR.07, E01.FR.10, E01.FR.15, E01.FR.16 | [2.0.1](../conformance/station/v201/manual/TC_E_12_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_12_CS.toml) |
| `TC_E_13_CS` | Start transaction options - Authorized - Remote | E01.FR.03, F01.FR.03, F01.FR.04, F01.FR.06, F01.FR.19, F02.FR.01 | [2.0.1](../conformance/station/v201/manual/TC_E_13_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_13_CS.toml) |
| `TC_E_14_CS` | Stop transaction options - EVDisconnected - Charging Station side | E06.FR.02, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_14_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_14_CS.toml) |
| `TC_E_15_CS` | Stop transaction options - StopAuthorized - Local | E06.FR.03, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_15_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_15_CS.toml) |
| `TC_E_16_CS` | Stop transaction options - Deauthorized - Invalid idToken | E06.FR.04, E06.FR.15, C15.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_E_16_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_16_CS.toml) |
| `TC_E_17_CS` | Stop transaction options - Deauthorized - EV side disconnect | E06.FR.04, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_17_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_17_CS.toml) |
| `TC_E_19_CS` | Stop transaction options - ParkingBayUnoccupied | E06.FR.01, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_19_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_19_CS.toml) |
| `TC_E_20_CS` | Stop transaction options - EVDisconnected - EV side (able to charge IEC 61851-1 EV) | E06.FR.02, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_20_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_20_CS.toml) |
| `TC_E_21_CS` | Stop transaction options - StopAuthorized - Remote | E06.FR.03, E06.FR.15, F03.FR.09 | [2.0.1](../conformance/station/v201/manual/TC_E_21_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_21_CS.toml) |
| `TC_E_22_CS` | Stop transaction options - EnergyTransfer stopped - SuspendedEV | E06.FR.07, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_22_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_22_CS.toml) |
| `TC_E_24_CS` | Disconnect cable on EV-side - Deauthorize transaction - UnlockOnEVSideDisconnect is true | E09.FR.01, E09.FR.02, E09.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_E_24_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_24_CS.toml) |
| `TC_E_25_CS` | Disconnect cable on EV-side - Deauthorize transaction - UnlockOnEVSideDisconnect is false | E09.FR.01, E09.FR.03, E09.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_E_25_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_25_CS.toml) |
| `TC_E_26_CS` | Disconnect cable on EV-side - Suspend transaction | E10.FR.01, E10.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_E_26_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_26_CS.toml) |
| `TC_E_27_CS` | Disconnect cable on EV-side - Suspend transaction - Fixed cable connection timeout | E10.FR.02, E10.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_E_27_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_27_CS.toml) |
| `TC_E_28_CS` | Check Transaction status - TransactionId unknown | E14.FR.01 | [2.0.1](../conformance/station/v201/TC_E_28_CS.toml), [2.1](../conformance/station/v21/TC_E_28_CS.toml) |
| `TC_E_29_CS` | Check Transaction status - Transaction with id ongoing - with message in queue | E14.FR.02, E14.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_E_29_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_29_CS.toml) |
| `TC_E_30_CS` | Check Transaction status - Transaction with id ongoing - without message in queue | E14.FR.02, E14.FR.05 | [2.0.1](../conformance/station/v201/manual/TC_E_30_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_30_CS.toml) |
| `TC_E_31_CS` | Check Transaction status - Transaction with id ended - with message in queue | E14.FR.03, E14.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_E_31_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_31_CS.toml) |
| `TC_E_32_CS` | Check Transaction status - Transaction with id ended - without message in queue | E14.FR.03, E14.FR.05 | [2.0.1](../conformance/station/v201/manual/TC_E_32_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_32_CS.toml) |
| `TC_E_33_CS` | Check Transaction status - Without transactionId - with message in queue | E14.FR.06, E14.FR.07 | [2.0.1](../conformance/station/v201/manual/TC_E_33_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_33_CS.toml) |
| `TC_E_34_CS` | Check Transaction status - Without transactionId - without message in queue | E14.FR.06, E14.FR.08 | [2.0.1](../conformance/station/v201/TC_E_34_CS.toml), [2.1](../conformance/station/v21/TC_E_34_CS.toml) |
| `TC_E_35_CS` | Stop transaction options - PowerPathClosed - Remote stop | E06.FR.06, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_35_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_35_CS.toml) |
| `TC_E_37_CS` | Stop transaction options - PowerPathClosed - EV side disconnect | E06.FR.06, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_37_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_37_CS.toml) |
| `TC_E_38_CS` | Local start transaction - EV not ready | use case E03 | [2.0.1](../conformance/station/v201/manual/TC_E_38_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_38_CS.toml) |
| `TC_E_39_CS` | Stop transaction options - Deauthorized - timeout | E06.FR.04, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_39_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_39_CS.toml) |
| `TC_E_40_CS` | Offline Behaviour - Connection loss during transaction | E11.FR.01, E11.FR.02, E11.FR.06 | [2.0.1](../conformance/station/v201/manual/TC_E_40_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_40_CS.toml) |
| `TC_E_41_CS` | Retry sending transaction message when failed - Max retry count reached | E13.FR.01, E13.FR.02, E13.FR.03, E13.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_E_41_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_41_CS.toml) |
| `TC_E_42_CS` | Retry sending transaction message when failed - Success before reaching the max retry count | E13.FR.01, E13.FR.02, E13.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_E_42_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_42_CS.toml) |
| `TC_E_43_CS` | Offline Behaviour - Transaction during offline period | E12.FR.01, E12.FR.02, E12.FR.06 | [2.0.1](../conformance/station/v201/manual/TC_E_43_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_43_CS.toml) |
| `TC_E_44_CS` | Offline Behaviour - Stop transaction during offline period | E08.FR.01, E08.FR.04, E08.FR.05, E08.FR.06, E08.FR.07, E08.FR.08 | [2.0.1](../conformance/station/v201/manual/TC_E_44_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_44_CS.toml) |
| `TC_E_45_CS` | Offline Behaviour - Stop transaction during offline period - Same GroupId | E08.FR.02, E08.FR.04, E08.FR.05, E08.FR.06, E08.FR.07, E08.FR.08 | [2.0.1](../conformance/station/v201/manual/TC_E_45_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_45_CS.toml) |
| `TC_E_46_CS` | End of charging process 15118 | E15.FR.04, E15.FR.05 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_E_50_CS` | Retry sending transaction message when failed - Max retry count reached - CallError | E13.FR.01, E13.FR.02, E13.FR.03, E13.FR.04 | [2.0.1](../conformance/station/v201/manual/TC_E_50_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_50_CS.toml) |
| `TC_E_51_CS` | Retry sending transaction message when failed - Success before reaching the max retry count - CallError | E13.FR.01, E13.FR.02, E13.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_E_51_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_51_CS.toml) |
| `TC_E_52_CS` | Local start transaction - Authorization first - DisableRemoteAuthorization | C01.FR.02, C01.FR.05 | [2.0.1](../conformance/station/v201/manual/TC_E_52_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_52_CS.toml) |
| `TC_E_54_CS` | Stop transaction options - EVDisconnected - EV side (not able to charge IEC 61851-1 EV) | E06.FR.02, E06.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_E_54_CS.toml), [2.1](../conformance/station/v21/manual/TC_E_54_CS.toml) |
| `TC_E_100_CS` (2.1 only) | Transactions with fixed cost, energy or time - CSMS specifies energy limit | E16.FR.02, E16.FR.05, E16.FR.06, E16.FR.08 | [2.1](../conformance/station/v21/manual/TC_E_100_CS.toml) |
| `TC_E_101_CS` (2.1 only) | Transactions with fixed cost, energy or time - CSMS calculates costs (through CostUpdatedRequest) and CS specifies limit | E16.FR.03, E16.FR.05, E16.FR.06, E16.FR.08, E16.FR.11 | [2.1](../conformance/station/v21/manual/TC_E_101_CS.toml) |
| `TC_E_102_CS` (2.1 only) | Transactions with fixed cost, energy or time - CSMS and CS both specify limits | E16.FR.02, E16.FR.03, E16.FR.04, E16.FR.05, E16.FR.06, E16.FR.08 | [2.1](../conformance/station/v21/manual/TC_E_102_CS.toml) |
| `TC_E_103_CS` (2.1 only) | Transactions with fixed cost, energy or time - CS calculates costs and CSMS specifies limit | E16.FR.02, E16.FR.05, E16.FR.06, E16.FR.08, E16.FR.11 | [2.1](../conformance/station/v21/manual/TC_E_103_CS.toml) |
| `TC_E_104_CS` (2.1 only) | Transactions with fixed cost, energy or time - CSMS calculates costs (through TransactionEventResponse) and specifies limit | E16.FR.02, E16.FR.05, E16.FR.06, E16.FR.07, E16.FR.08, E16.FR.11 | [2.1](../conformance/station/v21/manual/TC_E_104_CS.toml) |
| `TC_E_105_CS` (2.1 only) | Transactions with fixed cost, energy or time - CSMS specifies time limit | E16.FR.02, E16.FR.05, E16.FR.06, E16.FR.08, E16.FR.09 | [2.1](../conformance/station/v21/manual/TC_E_105_CS.toml) |
| `TC_E_106_CS` (2.1 only) | Transactions with fixed cost, energy or time - CS specifies energy limit | E16.FR.01, E16.FR.05, E16.FR.06 | [2.1](../conformance/station/v21/manual/TC_E_106_CS.toml) |
| `TC_E_107_CS` (2.1 only) | Transactions with fixed cost, energy or time - CS specifies time limit | E16.FR.01, E16.FR.05, E16.FR.06 | [2.1](../conformance/station/v21/manual/TC_E_107_CS.toml) |
| `TC_E_108_CS` (2.1 only) | Transactions with fixed cost, energy or time - CS calculates costs and specifies limit | E16.FR.03, E16.FR.05, E16.FR.06 | [2.1](../conformance/station/v21/manual/TC_E_108_CS.toml) |
| `TC_E_112_CS` (2.1 only) | Resuming transaction after interruption - TxResumptionTimeout not expired - TxAllowEnergyTransferResumption is false | E17.FR.01, E17.FR.10, E17.FR.12, E17.FR.14 | [2.1](../conformance/station/v21/manual/TC_E_112_CS.toml) |
| `TC_E_113_CS` (2.1 only) | Resuming transaction after interruption - TxResumptionTimeout not expired - TxAllowEnergyTransferResumption is true | E17.FR.01, E17.FR.10, E17.FR.11, E17.FR.14 | [2.1](../conformance/station/v21/manual/TC_E_113_CS.toml) |
| `TC_E_114_CS` (2.1 only) | Resuming transaction after interruption - Powerloss - TxResumptionTimeout absent | E17.FR.01 | [2.1](../conformance/station/v21/manual/TC_E_114_CS.toml) |
| `TC_E_115_CS` (2.1 only) | Resuming transaction after interruption - Powerloss - TxResumptionTimeout = 0 | E17.FR.01, E17.FR.20, E17.FR.21, E18.FR.22 | [2.1](../conformance/station/v21/manual/TC_E_115_CS.toml) |
| `TC_E_116_CS` (2.1 only) | Resuming transaction after interruption - Powerloss - TxResumptionTimeout expired | E17.FR.01, E17.FR.20, E17.FR.21 | [2.1](../conformance/station/v21/manual/TC_E_116_CS.toml) |

## F Remote control

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_F_01_CS` | Remote start transaction - Cable plugin first | F01.FR.03, F01.FR.04, F01.FR.05, F01.FR.13, F01.FR.17, F01.FR.19, F02.FR.01 | [2.0.1](../conformance/station/v201/manual/TC_F_01_CS.toml), [2.1](../conformance/station/v21/manual/TC_F_01_CS.toml) |
| `TC_F_02_CS` | Remote start transaction - Remote start first - AuthorizeRemoteStart is true | F02.FR.01, F01.FR.01 | [2.0.1](../conformance/station/v201/manual/TC_F_02_CS.toml), [2.1](../conformance/station/v21/manual/TC_F_02_CS.toml) |
| `TC_F_03_CS` | Remote start transaction - Remote start first - AuthorizeRemoteStart is false | F02.FR.01, F01.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_F_03_CS.toml), [2.1](../conformance/station/v21/manual/TC_F_03_CS.toml) |
| `TC_F_04_CS` | Remote start transaction - Remote start first - Cable plugin timeout | F02.FR.01, E03.FR.01, E03.FR.05 | [2.0.1](../conformance/station/v201/TC_F_04_CS.toml), [2.1](../conformance/station/v21/TC_F_04_CS.toml) |
| `TC_F_05_CS` | Remote unlock Connector - With ongoing transaction | F05.FR.01, F05.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_F_05_CS.toml), [2.1](../conformance/station/v21/manual/TC_F_05_CS.toml) |
| `TC_F_06_CS` | Remote unlock Connector - Without ongoing transaction - Accepted | F05.FR.01, F05.FR.04 | [2.0.1](../conformance/station/v201/TC_F_06_CS.toml), [2.1](../conformance/station/v21/TC_F_06_CS.toml) |
| `TC_F_07_CS` | Remote unlock Connector - Without ongoing transaction - No cable connected | F05.FR.01, F05.FR.06 | [2.0.1](../conformance/station/v201/TC_F_07_CS.toml), [2.1](../conformance/station/v21/TC_F_07_CS.toml) |
| `TC_F_08_CS` | Remote stop transaction - Success | F03.FR.02, F03.FR.03, F03.FR.07, F03.FR.09 | [2.0.1](../conformance/station/v201/manual/TC_F_08_CS.toml), [2.1](../conformance/station/v21/manual/TC_F_08_CS.toml) |
| `TC_F_09_CS` | Remote stop transaction - Rejected | F03.FR.08 | [2.0.1](../conformance/station/v201/manual/TC_F_09_CS.toml), [2.1](../conformance/station/v21/manual/TC_F_09_CS.toml) |
| `TC_F_10_CS` | Remote unlock Connector - Without ongoing transaction - UnknownConnector | F05.FR.03 | [2.0.1](../conformance/station/v201/TC_F_10_CS.toml), [2.1](../conformance/station/v21/TC_F_10_CS.toml) |
| `TC_F_11_CS` | Trigger message - MeterValues - Specific EVSE | F06.FR.02, F06.FR.04, F06.FR.05, F06.FR.06, F06.FR.10 | [2.0.1](../conformance/station/v201/TC_F_11_CS.toml), [2.1](../conformance/station/v21/TC_F_11_CS.toml) |
| `TC_F_12_CS` | Trigger message - MeterValues - All EVSE | F06.FR.04, F06.FR.05, F06.FR.06, F06.FR.10, F06.FR.11 | [2.0.1](../conformance/station/v201/TC_F_12_CS.toml), [2.1](../conformance/station/v21/TC_F_12_CS.toml) |
| `TC_F_13_CS` | Trigger message - TransactionEvent - Specific EVSE | F06.FR.02, F06.FR.04, F06.FR.05, F06.FR.07, F06.FR.10 | [2.0.1](../conformance/station/v201/manual/TC_F_13_CS.toml), [2.1](../conformance/station/v21/manual/TC_F_13_CS.toml) |
| `TC_F_14_CS` | Trigger message - TransactionEvent - All EVSE | F06.FR.04, F06.FR.05, F06.FR.07, F06.FR.10, F06.FR.11 | [2.0.1](../conformance/station/v201/manual/TC_F_14_CS.toml), [2.1](../conformance/station/v21/manual/TC_F_14_CS.toml) |
| `TC_F_15_CS` | Trigger message - LogStatusNotification - Idle | F06.FR.04, F06.FR.05, F06.FR.10, F06.FR.15 | [2.0.1](../conformance/station/v201/TC_F_15_CS.toml), [2.1](../conformance/station/v21/TC_F_15_CS.toml) |
| `TC_F_16_CS` | Trigger message - LogStatusNotification - Uploading | F06.FR.04, F06.FR.05, F06.FR.10, F06.FR.14 | Not checked: The emulator reports only Idle for triggered log and firmware status requests. These cases need an upload or download in progress. |
| `TC_F_17_CS` | Trigger message - FirmwareStatusNotification - Specific EVSE not relevant | F06.FR.03, F06.FR.04, F06.FR.05, F06.FR.10 | [2.0.1](../conformance/station/v201/TC_F_17_CS.toml), [2.1](../conformance/station/v21/TC_F_17_CS.toml) |
| `TC_F_18_CS` | Trigger message - FirmwareStatusNotification - Idle | F06.FR.04, F06.FR.05, F06.FR.10, F06.FR.16, L01.FR.25 | [2.0.1](../conformance/station/v201/TC_F_18_CS.toml), [2.1](../conformance/station/v21/TC_F_18_CS.toml) |
| `TC_F_19_CS` | Trigger message - FirmwareStatusNotification - Downloading | F06.FR.04, F06.FR.05, F06.FR.10, L01.FR.26 | Not checked: The emulator reports only Idle for triggered log and firmware status requests. These cases need an upload or download in progress. |
| `TC_F_20_CS` | Trigger message - Heartbeat | F06.FR.04, F06.FR.05, F06.FR.10 | [2.0.1](../conformance/station/v201/TC_F_20_CS.toml), [2.1](../conformance/station/v21/TC_F_20_CS.toml) |
| `TC_F_23_CS` | Trigger message - StatusNotification - Specific EVSE - Available | F06.FR.02, F06.FR.04, F06.FR.05, F06.FR.10 | [2.0.1](../conformance/station/v201/TC_F_23_CS.toml), [2.1](../conformance/station/v21/TC_F_23_CS.toml) |
| `TC_F_24_CS` | Trigger message - StatusNotification - Specific EVSE - Occupied | F06.FR.02, F06.FR.04, F06.FR.05, F06.FR.10 | [2.0.1](../conformance/station/v201/manual/TC_F_24_CS.toml), [2.1](../conformance/station/v21/manual/TC_F_24_CS.toml) |
| `TC_F_26_CS` | Trigger message - BootNotification - Rejected | F06.FR.04, F06.FR.05, F06.FR.17 | [2.0.1](../conformance/station/v201/TC_F_26_CS.toml), [2.1](../conformance/station/v21/TC_F_26_CS.toml) |
| `TC_F_27_CS` | Trigger message - NotImplemented | F06.FR.08 | [2.0.1](../conformance/station/v201/TC_F_27_CS.toml), [2.1](../conformance/station/v21/TC_F_27_CS.toml) |
| `TC_F_100_CS` (2.1 only) | Trigger message - CustomTrigger | F06.FR.04, F06.FR.10, F06.FR.18, F06.FR.19 | Not checked: The emulator returns NotImplemented for CustomTrigger. |

## G Availability

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_G_01_CS` | Connector status Notification - Available to Occupied | G01.FR.01, N07.FR.19 | [2.0.1](../conformance/station/v201/manual/TC_G_01_CS.toml), [2.1](../conformance/station/v21/manual/TC_G_01_CS.toml) |
| `TC_G_02_CS` | Connector status Notification - Occupied to Available | G01.FR.01, N07.FR.19 | [2.0.1](../conformance/station/v201/manual/TC_G_02_CS.toml), [2.1](../conformance/station/v21/manual/TC_G_02_CS.toml) |
| `TC_G_03_CS` | Change Availability EVSE - Operative to inoperative | G03.FR.01, G03.FR.02, G03.FR.04, G03.FR.06 | [2.0.1](../conformance/station/v201/TC_G_03_CS.toml), [2.1](../conformance/station/v21/TC_G_03_CS.toml) |
| `TC_G_04_CS` | Change Availability EVSE - Inoperative to operative | G03.FR.01, G03.FR.02, G03.FR.04, G03.FR.07 | [2.0.1](../conformance/station/v201/TC_G_04_CS.toml), [2.1](../conformance/station/v21/TC_G_04_CS.toml) |
| `TC_G_05_CS` | Change Availability Charging Station - Operative to inoperative | G04.FR.01, G04.FR.02, G04.FR.03, G04.FR.05, G04.FR.07 | [2.0.1](../conformance/station/v201/TC_G_05_CS.toml), [2.1](../conformance/station/v21/TC_G_05_CS.toml) |
| `TC_G_06_CS` | Change Availability Charging Station - Inoperative to operative | G04.FR.01, G04.FR.02, G04.FR.03, G04.FR.05, G04.FR.08 | [2.0.1](../conformance/station/v201/TC_G_06_CS.toml), [2.1](../conformance/station/v21/TC_G_06_CS.toml) |
| `TC_G_07_CS` | Change Availability Connector - Operative to inoperative | G03.FR.01, G03.FR.02, G03.FR.04, G03.FR.06 | [2.0.1](../conformance/station/v201/TC_G_07_CS.toml), [2.1](../conformance/station/v21/TC_G_07_CS.toml) |
| `TC_G_08_CS` | Change Availability Connector - Inoperative to operative | G03.FR.01, G03.FR.02, G03.FR.04, G03.FR.07 | [2.0.1](../conformance/station/v201/TC_G_08_CS.toml), [2.1](../conformance/station/v21/TC_G_08_CS.toml) |
| `TC_G_09_CS` | Change Availability EVSE - Operative to operative | G03.FR.01, G03.FR.02, G03.FR.03, G03.FR.04 | [2.0.1](../conformance/station/v201/TC_G_09_CS.toml), [2.1](../conformance/station/v21/TC_G_09_CS.toml) |
| `TC_G_10_CS` | Change Availability EVSE - Inoperative to inoperative | G03.FR.01, G03.FR.02, G03.FR.03, G03.FR.04 | [2.0.1](../conformance/station/v201/TC_G_10_CS.toml), [2.1](../conformance/station/v21/TC_G_10_CS.toml) |
| `TC_G_11_CS` | Change Availability EVSE - With ongoing transaction | G03.FR.01, G03.FR.02, G03.FR.04, G03.FR.05 | [2.0.1](../conformance/station/v201/manual/TC_G_11_CS.toml), [2.1](../conformance/station/v21/manual/TC_G_11_CS.toml) |
| `TC_G_12_CS` | Change Availability Charging Station - Operative to operative | G04.FR.01, G04.FR.02, G04.FR.03, G04.FR.04, G04.FR.05 | [2.0.1](../conformance/station/v201/TC_G_12_CS.toml), [2.1](../conformance/station/v21/TC_G_12_CS.toml) |
| `TC_G_13_CS` | Change Availability Charging Station - Inoperative to inoperative | G04.FR.01, G04.FR.02, G04.FR.03, G04.FR.04, G04.FR.05 | [2.0.1](../conformance/station/v201/TC_G_13_CS.toml), [2.1](../conformance/station/v21/TC_G_13_CS.toml) |
| `TC_G_14_CS` | Change Availability Charging Station - With ongoing transaction | G04.FR.01, G04.FR.02, G04.FR.03, G04.FR.05, G04.FR.06 | [2.0.1](../conformance/station/v201/manual/TC_G_14_CS.toml), [2.1](../conformance/station/v21/manual/TC_G_14_CS.toml) |
| `TC_G_15_CS` | Change Availability Connector - Operative to operative | G03.FR.01, G03.FR.02, G03.FR.03, G03.FR.04 | [2.0.1](../conformance/station/v201/TC_G_15_CS.toml), [2.1](../conformance/station/v21/TC_G_15_CS.toml) |
| `TC_G_16_CS` | Change Availability Connector - Inoperative to inoperative | G03.FR.01, G03.FR.02, G03.FR.03, G03.FR.04 | [2.0.1](../conformance/station/v201/TC_G_16_CS.toml), [2.1](../conformance/station/v21/TC_G_16_CS.toml) |
| `TC_G_17_CS` | Change Availability Connector - With ongoing transaction | G03.FR.01, G03.FR.02, G03.FR.04, G03.FR.05 | [2.0.1](../conformance/station/v201/manual/TC_G_17_CS.toml), [2.1](../conformance/station/v21/manual/TC_G_17_CS.toml) |
| `TC_G_18_CS` | Change Availability EVSE - state persists across reboot | G03.FR.08, G01.FR.01 | [2.0.1](../conformance/station/v201/TC_G_18_CS.toml), [2.1](../conformance/station/v21/TC_G_18_CS.toml) |
| `TC_G_19_CS` | Change Availability Connector - state persists across reboot | G03.FR.08 | [2.0.1](../conformance/station/v201/TC_G_19_CS.toml), [2.1](../conformance/station/v21/TC_G_19_CS.toml) |
| `TC_G_20_CS` | Connector status Notification - Lock Failure | G05.FR.01, G05.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_G_20_CS.toml), [2.1](../conformance/station/v21/manual/TC_G_20_CS.toml) |
| `TC_G_21_CS` | Change Availability Charging Station - state persists across reboot | G04.FR.09 | [2.0.1](../conformance/station/v201/TC_G_21_CS.toml), [2.1](../conformance/station/v21/TC_G_21_CS.toml) |

## H Reservation

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_H_01_CS` | Reserve a specific EVSE - Accepted - Valid idToken | H01.FR.15, H03.FR.01, H03.FR.09, H03.FR.10 | [2.0.1](../conformance/station/v201/manual/TC_H_01_CS.toml), [2.1](../conformance/station/v21/manual/TC_H_01_CS.toml) |
| `TC_H_02_CS` | Reserve a specific EVSE - Accepted - Different idToken | H03.FR.01, F01.FR.22 | [2.0.1](../conformance/station/v201/manual/TC_H_02_CS.toml), [2.1](../conformance/station/v21/manual/TC_H_02_CS.toml) |
| `TC_H_03_CS` | Reserve a specific EVSE - Occupied - EVSE Reserved | H01.FR.11 | [2.0.1](../conformance/station/v201/TC_H_03_CS.toml), [2.1](../conformance/station/v21/TC_H_03_CS.toml) |
| `TC_H_04_CS` | Reserve a specific EVSE - Occupied - EVSE Occupied | H01.FR.13 | [2.0.1](../conformance/station/v201/manual/TC_H_04_CS.toml), [2.1](../conformance/station/v21/manual/TC_H_04_CS.toml) |
| `TC_H_06_CS` | Reserve a specific EVSE - Unavailable | H01.FR.14 | [2.0.1](../conformance/station/v201/TC_H_06_CS.toml), [2.1](../conformance/station/v21/TC_H_06_CS.toml) |
| `TC_H_07_CS` | Reserve a specific EVSE - Reservation Ended / not used | H04.FR.01, H04.FR.02, H04.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_H_07_CS.toml), [2.1](../conformance/station/v21/manual/TC_H_07_CS.toml) |
| `TC_H_08_CS` | Reserve an unspecified EVSE - Accepted | H01.FR.04, H01.FR.07, H01.FR.15, H03.FR.03 | [2.0.1](../conformance/station/v201/TC_H_08_CS.toml), [2.1](../conformance/station/v21/TC_H_08_CS.toml) |
| `TC_H_09_CS` | Reserve an unspecified EVSE - Occupied - EVSE Reserved | H01.FR.11 | [2.0.1](../conformance/station/v201/TC_H_09_CS.toml), [2.1](../conformance/station/v21/TC_H_09_CS.toml) |
| `TC_H_10_CS` | Reserve an unspecified EVSE - Occupied - EVSE Occupied | H01.FR.13 | [2.0.1](../conformance/station/v201/manual/TC_H_10_CS.toml), [2.1](../conformance/station/v21/manual/TC_H_10_CS.toml) |
| `TC_H_12_CS` | Reserve an unspecified EVSE - Unavailable | H01.FR.14 | [2.0.1](../conformance/station/v201/TC_H_12_CS.toml), [2.1](../conformance/station/v21/TC_H_12_CS.toml) |
| `TC_H_13_CS` | Reserve an unspecified EVSE - Rejected | H01.FR.19 | [2.0.1](../conformance/station/v201/TC_H_13_CS.toml), [2.1](../conformance/station/v21/TC_H_13_CS.toml) |
| `TC_H_14_CS` | Reserve an unspecified EVSE - Amount of EVSEs available equals the amount of reservations | H01.FR.20 | [2.0.1](../conformance/station/v201/TC_H_14_CS.toml), [2.1](../conformance/station/v21/TC_H_14_CS.toml) |
| `TC_H_15_CS` | Reserve a connector with a specific type - Success | H01.FR.06, H01.FR.09, H01.FR.15, H03.FR.02 | [2.0.1](../conformance/station/v201/TC_H_15_CS.toml), [2.1](../conformance/station/v21/TC_H_15_CS.toml) |
| `TC_H_16_CS` | Reserve a connector with a specific type - Amount of available connectors of a type equals the amount of reservations | H01.FR.11 | [2.0.1](../conformance/station/v201/TC_H_16_CS.toml), [2.1](../conformance/station/v21/TC_H_16_CS.toml) |
| `TC_H_17_CS` | Cancel reservation of an EVSE - Success | H02.FR.02 | [2.0.1](../conformance/station/v201/TC_H_17_CS.toml), [2.1](../conformance/station/v21/TC_H_17_CS.toml) |
| `TC_H_18_CS` | Cancel reservation of an EVSE - Rejected | H02.FR.01 | [2.0.1](../conformance/station/v201/TC_H_18_CS.toml), [2.1](../conformance/station/v21/TC_H_18_CS.toml) |
| `TC_H_19_CS` | Reserve a specific EVSE - Use a reserved EVSE with GroupId | H01.FR.15, H03.FR.04, H03.FR.08 | [2.0.1](../conformance/station/v201/TC_H_19_CS.toml), [2.1](../conformance/station/v21/TC_H_19_CS.toml) |
| `TC_H_21_CS` | Charging Station cancels reservation when Unavailable | H01.FR.17 | [2.0.1](../conformance/station/v201/TC_H_21_CS.toml), [2.1](../conformance/station/v21/TC_H_21_CS.toml) |
| `TC_H_22_CS` | Reserve a specific EVSE - Configured to Reject | H01.FR.01 | [2.0.1](../conformance/station/v201/TC_H_22_CS.toml), [2.1](../conformance/station/v21/TC_H_22_CS.toml) |
| `TC_H_23_CS` | Reserve a specific EVSE - Replace reservation | H01.FR.02 | [2.0.1](../conformance/station/v201/TC_H_23_CS.toml), [2.1](../conformance/station/v21/TC_H_23_CS.toml) |
| `TC_H_24_CS` | Reserve an unspecified EVSE - GroupIdToken | H03.FR.06 | [2.0.1](../conformance/station/v201/manual/TC_H_24_CS.toml), [2.1](../conformance/station/v21/manual/TC_H_24_CS.toml) |

## I Tariff and cost

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_I_01_CS` | Show EV Driver running total cost during charging - costUpdatedRequest | I02.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_I_01_CS.toml), [2.1](../conformance/station/v21/manual/TC_I_01_CS.toml) |
| `TC_I_02_CS` | Show EV Driver Final Total Cost After Charging | I03.FR.01, I03.FR.03 | [2.0.1](../conformance/station/v201/manual/TC_I_02_CS.toml), [2.1](../conformance/station/v21/manual/TC_I_02_CS.toml) |
| `TC_I_07_CS` | Show EV Driver running total cost during charging - transactionEventResponse | I02.FR.02 | [2.0.1](../conformance/station/v201/manual/TC_I_07_CS.toml), [2.1](../conformance/station/v21/manual/TC_I_07_CS.toml) |
| `TC_I_100_CS` (2.1 only) | Set Default Tariff - validFrom | I07.FR.10, I07.FR.20, I07.FR.21, I07.FR.22, I07.FR.23, I09.FR.02, I09.FR.07, I10.FR.01 | Not checked yet |
| `TC_I_101_CS` (2.1 only) | Set Default Tariff - startTimeOfDay, endTimeOfDay | I07.FR.10, I07.FR.14, I12.FR.02, I12.FR.03, I12.FR.10, I12.FR.16 | Not checked yet |
| `TC_I_102_CS` (2.1 only) | Set Default Tariff - TariffMaxElements | I07.FR.02, I07.FR.04 | Not checked yet |
| `TC_I_103_CS` (2.1 only) | Set Default Tariff - CS doesn’t support local cost calculation | I07.FR.01 | Not checked yet |
| `TC_I_104_CS` (2.1 only) | Set Default Tariff - transaction with default tariff | I07.FR.10, I07.FR.14, I07.FR.32 | Not checked yet |
| `TC_I_105_CS` (2.1 only) | Set Default Tariff - TariffConditionsSupported is false | I07.FR.03 | Not checked yet |
| `TC_I_106_CS` (2.1 only) | Set Default Tariff - validations | I07.FR.05, I07.FR.06, I07.FR.10, I07.FR.11, I07.FR.12, I07.FR.13, I09.FR.01, I09.FR.04 | Not checked yet |
| `TC_I_107_CS` (2.1 only) | Receive Driver Tariff - CS cannot process tariff - UseDefault/CentralCost | I08.FR.30, I08.FR.32, I08.FR.33 | Not checked yet |
| `TC_I_108_CS` (2.1 only) | Receive Driver Tariff - CS cannot process tariff - Deauthorize | I08.FR.30, I08.FR.31 | Not checked yet |
| `TC_I_109_CS` (2.1 only) | Receive Driver Tariff - Goodflow | I08.FR.04, I08.FR.05, I08.FR.06, I08.FR.07, I09.FR.03 | Not checked yet |
| `TC_I_110_CS` (2.1 only) | Clear Tariffs - DefaultTariff | I10.FR.02, I10.FR.03, I10.FR.06 | Not checked yet |
| `TC_I_111_CS` (2.1 only) | Clear Tariffs - Tariff in use | I10.FR.01, I10.FR.07, I07.FR.10 | Not checked yet |
| `TC_I_112_CS` (2.1 only) | Local Cost Calculation - Change transaction tariff - local cost calculation unsupported | I11.FR.01 | Not checked yet |
| `TC_I_113_CS` (2.1 only) | Local Cost Calculation - Change transaction tariff - TariffMaxElements | I11.FR.02 | Not checked yet |
| `TC_I_114_CS` (2.1 only) | Local Cost Calculation - Change transaction tariff - TariffConditionsSupported is false | I11.FR.03 | Not checked yet |
| `TC_I_115_CS` (2.1 only) | Local Cost Calculation - Change transaction tariff - TariffConditionsSupported is true | I11.FR.03, I11.FR.06, I11.FR.07 | Not checked yet |
| `TC_I_116_CS` (2.1 only) | Local Cost Calculation - Change transaction tariff - goodflow | I11.FR.06, I11.FR.08 | Not checked yet |
| `TC_I_117_CS` (2.1 only) | Local Cost Calculation - Change transaction tariff - validations | I11.FR.04, I11.FR.05 | Not checked yet |
| `TC_I_118_CS` (2.1 only) | Local Cost Calculation - Cost Details of Transaction - no tariff conditions | I12.FR.01, I12.FR.03, I12.FR.05, I12.FR.09, I12.FR.10, I12.FR.11, I12.FR.12, I12.FR.13, I12.FR.16, I12.FR.17, I12.FR.34 | Not checked yet |
| `TC_I_119_CS` (2.1 only) | Local Cost Calculation - Cost Details of Transaction - with tariff conditions | I12.FR.06, I12.FR.30, I12.FR.35, I12.FR.36 | Not checked yet |
| `TC_I_120_CS` (2.1 only) | Local Cost Calculation - Cost Details of Transaction - reservation | I12.FR.06, I12.FR.07, I12.FR.08 | Not checked yet |
| `TC_I_121_CS` (2.1 only) | Local Cost Calculation - Cost Details of Transaction - minCost/maxCost | I12.FR.17, I12.FR.38, I12.FR.39, I12.FR.40 | Not checked yet |

## J Meter values

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_J_01_CS` | Clock-aligned Meter Values - No transaction ongoing | J01.FR.01, J01.FR.02, J01.FR.03, J01.FR.06, J01.FR.07, J01.FR.08, J01.FR.14, J01.FR.15 | [2.0.1](../conformance/station/v201/TC_J_01_CS.toml), [2.1](../conformance/station/v21/TC_J_01_CS.toml) |
| `TC_J_02_CS` | Clock-aligned Meter Values - Transaction ongoing | J01.FR.01, J01.FR.02, J01.FR.03, J01.FR.06, J01.FR.07, J01.FR.08, J01.FR.14, J01.FR.15 | [2.0.1](../conformance/station/v201/manual/TC_J_02_CS.toml), [2.1](../conformance/station/v21/manual/TC_J_02_CS.toml) |
| `TC_J_03_CS` | Clock-aligned Meter Values - EventType Ended | J01.FR.01, J01.FR.02, J01.FR.03, J01.FR.06, J01.FR.07, J01.FR.08, J01.FR.14, J01.FR.15, E06.FR.11, E06.FR.17, E07.FR.08, E07.FR.13, E08.FR.09, E09.FR.05, E10.FR.04, E12.FR.07 | [2.0.1](../conformance/station/v201/manual/TC_J_03_CS.toml), [2.1](../conformance/station/v21/manual/TC_J_03_CS.toml) |
| `TC_J_04_CS` | Clock-aligned Meter Values - Signed | J01.FR.21 | [2.0.1](../conformance/station/v201/manual/TC_J_04_CS.toml), [2.1](../conformance/station/v21/manual/TC_J_04_CS.toml) |
| `TC_J_06_CS` | Clock-aligned Meter Values - No Meter Values during transaction | use case J01 | [2.0.1](../conformance/station/v201/manual/TC_J_06_CS.toml), [2.1](../conformance/station/v21/manual/TC_J_06_CS.toml) |
| `TC_J_07_CS` | Sampled Meter Values - EventType Started - EVSE known | J02.FR.01, J02.FR.02, J02.FR.03, J02.FR.04, J02.FR.10, E01.FR.09, E02.FR.09, E03.FR.07, E04.FR.05, E05.FR.05 | [2.0.1](../conformance/station/v201/manual/TC_J_07_CS.toml), [2.1](../conformance/station/v21/manual/TC_J_07_CS.toml) |
| `TC_J_08_CS` | Sampled Meter Values - Context Transaction.Begin - EVSE not known | J02.FR.01, J02.FR.02, J02.FR.03, J02.FR.04, J02.FR.10, E01.FR.16, E01.FR.17, E03.FR.11, E04.FR.11, E05.FR.08 | [2.0.1](../conformance/station/v201/manual/TC_J_08_CS.toml), [2.1](../conformance/station/v21/manual/TC_J_08_CS.toml) |
| `TC_J_09_CS` | Sampled Meter Values - EventType Updated | J02.FR.01, J02.FR.02, J02.FR.03, J02.FR.04, J02.FR.10, J02.FR.11, J02.FR.14, E02.FR.10, E02.FR.11, E03.FR.08, E03.FR.09, E04.FR.06, E04.FR.09, E11.FR.03, E11.FR.06, E12.FR.03, E12.FR.06 | [2.0.1](../conformance/station/v201/manual/TC_J_09_CS.toml), [2.1](../conformance/station/v21/manual/TC_J_09_CS.toml) |
| `TC_J_10_CS` | Sampled Meter Values - EventType Ended | J02.FR.01, J02.FR.02, J02.FR.03, J02.FR.04, J02.FR.10, E06.FR.11, E07.FR.08, E08.FR.09, E09.FR.05, E10.FR.04, E12.FR.07 | [2.0.1](../conformance/station/v201/manual/TC_J_10_CS.toml), [2.1](../conformance/station/v21/manual/TC_J_10_CS.toml) |
| `TC_J_11_CS` | Sampled Meter Values - Signed | J02.FR.21 | [2.0.1](../conformance/station/v201/manual/TC_J_11_CS.toml), [2.1](../conformance/station/v21/manual/TC_J_11_CS.toml) |

## K Smart charging

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_K_01_CS` | Set Charging Profile - TxDefaultProfile - Specific EVSE | K01.FR.07, K01.FR.15 | [2.0.1](../conformance/station/v201/TC_K_01_CS.toml), [2.1](../conformance/station/v21/TC_K_01_CS.toml) |
| `TC_K_02_CS` | Set Charging Profile - TxProfile without ongoing transaction on the specified EVSE | K01.FR.04, K01.FR.07, K01.FR.09 | [2.0.1](../conformance/station/v201/TC_K_02_CS.toml), [2.1](../conformance/station/v21/TC_K_02_CS.toml) |
| `TC_K_03_CS` | Set Charging Profile - ChargingStationMaxProfile | use case K01 | [2.0.1](../conformance/station/v201/TC_K_03_CS.toml), [2.1](../conformance/station/v21/TC_K_03_CS.toml) |
| `TC_K_04_CS` | Replace charging profile - With chargingProfileId | K01.FR.05 | [2.0.1](../conformance/station/v201/TC_K_04_CS.toml), [2.1](../conformance/station/v21/TC_K_04_CS.toml) |
| `TC_K_05_CS` | Clear Charging Profile - With chargingProfileId | K10.FR.03 | [2.0.1](../conformance/station/v201/TC_K_05_CS.toml), [2.1](../conformance/station/v21/TC_K_05_CS.toml) |
| `TC_K_06_CS` | Clear Charging Profile - With stackLevel/purpose combination for one profile | K10.FR.04 | Not checked yet |
| `TC_K_07_CS` | Clear Charging Profile - With unknown stackLevel/purpose combination | K10.FR.01 | [2.0.1](../conformance/station/v201/TC_K_07_CS.toml), [2.1](../conformance/station/v21/TC_K_07_CS.toml) |
| `TC_K_08_CS` | Clear Charging Profile - Without previous charging profile | K10.FR.01 | [2.0.1](../conformance/station/v201/TC_K_08_CS.toml), [2.1](../conformance/station/v21/TC_K_08_CS.toml) |
| `TC_K_09_CS` | Clear Charging Profile - Clearing a TxDefaultProfile - With ongoing transaction | K10.FR.07 | Not checked yet |
| `TC_K_10_CS` | Set Charging Profile - TxDefaultProfile - All EVSE | K01.FR.07, K01.FR.14 | [2.0.1](../conformance/station/v201/TC_K_10_CS.toml), [2.1](../conformance/station/v21/TC_K_10_CS.toml) |
| `TC_K_11_CS` | Set Charging Profile - Unable to set TxProfile on all EVSE at once | K01.FR.04, K01.FR.16 | [2.0.1](../conformance/station/v201/TC_K_11_CS.toml), [2.1](../conformance/station/v21/TC_K_11_CS.toml) |
| `TC_K_12_CS` | Set Charging Profile - ChargerRateUnit Rejected | K01.FR.26 | [2.0.1](../conformance/station/v201/TC_K_12_CS.toml), [2.1](../conformance/station/v21/TC_K_12_CS.toml) |
| `TC_K_13_CS` | Set Charging Profile - Persistent over reboot | K01.FR.27 | [2.0.1](../conformance/station/v201/TC_K_13_CS.toml), [2.1](../conformance/station/v21/TC_K_13_CS.toml) |
| `TC_K_14_CS` | Set Charging Profile - Unexisting EVSEid | K01.FR.28 | [2.0.1](../conformance/station/v201/TC_K_14_CS.toml), [2.1](../conformance/station/v21/TC_K_14_CS.toml) |
| `TC_K_15_CS` | Set Charging Profile - Not Supported | K01.FR.29 | Not checked yet |
| `TC_K_16_CS` | Set Charging Profile - Unknown transactionId | K01.FR.33 | Not checked yet |
| `TC_K_19_CS` | Set Charging Profile - ChargingProfileKind is Recurring | K01.FR.40 | [2.0.1](../conformance/station/v201/TC_K_19_CS.toml), [2.1](../conformance/station/v21/TC_K_19_CS.toml) |
| `TC_K_21_CS` | Set Charging Profile - ValidFrom | K01.FR.36 | [2.0.1](../conformance/station/v201/TC_K_21_CS.toml), [2.1](../conformance/station/v21/TC_K_21_CS.toml) |
| `TC_K_22_CS` | Set Charging Profile - ValidTo | K01.FR.37 | [2.0.1](../conformance/station/v201/TC_K_22_CS.toml), [2.1](../conformance/station/v21/TC_K_22_CS.toml) |
| `TC_K_23_CS` | Set Charging Profile - StartSchedule | K01.FR.30 | [2.0.1](../conformance/station/v201/TC_K_23_CS.toml), [2.1](../conformance/station/v21/TC_K_23_CS.toml) |
| `TC_K_24_CS` | Clear Charging Profile - With stackLevel/purpose combination for multiple profiles | K10.FR.04 | [2.0.1](../conformance/station/v201/TC_K_24_CS.toml), [2.1](../conformance/station/v21/TC_K_24_CS.toml) |
| `TC_K_28_CS` | Set Charging Profile - TxDefaultProfile with transaction ongoing | K01.FR.32 | Not checked yet |
| `TC_K_29_CS` | Get Charging Profile - EvseId 0 | K09.FR.02, K09.FR.05 | [2.0.1](../conformance/station/v201/TC_K_29_CS.toml), [2.1](../conformance/station/v21/TC_K_29_CS.toml) |
| `TC_K_30_CS` | Get Charging Profile - EvseId > 0 | K09.FR.02, K09.FR.04 | [2.0.1](../conformance/station/v201/TC_K_30_CS.toml), [2.1](../conformance/station/v21/TC_K_30_CS.toml) |
| `TC_K_31_CS` | Get Charging Profile - No EvseId | K09.FR.02, K09.FR.06 | [2.0.1](../conformance/station/v201/TC_K_31_CS.toml), [2.1](../conformance/station/v21/TC_K_31_CS.toml) |
| `TC_K_32_CS` | Get Charging Profile - chargingProfileId | K09.FR.01, K09.FR.02 | [2.0.1](../conformance/station/v201/TC_K_32_CS.toml), [2.1](../conformance/station/v21/TC_K_32_CS.toml) |
| `TC_K_33_CS` | Get Charging Profile - EvseId > 0 + stackLevel | K09.FR.02, K09.FR.04 | [2.0.1](../conformance/station/v201/TC_K_33_CS.toml), [2.1](../conformance/station/v21/TC_K_33_CS.toml) |
| `TC_K_34_CS` | Get Charging Profile - EvseId > 0 + chargingLimitSource | K09.FR.02, K09.FR.04 | [2.0.1](../conformance/station/v201/TC_K_34_CS.toml), [2.1](../conformance/station/v21/TC_K_34_CS.toml) |
| `TC_K_35_CS` | Get Charging Profile - EvseId > 0 + chargingProfilePurpose | K09.FR.02, K09.FR.04 | Not checked yet |
| `TC_K_36_CS` | Get Charging Profile - EvseId > 0 + chargingProfilePurpose + stackLevel | K09.FR.02, K09.FR.04 | [2.0.1](../conformance/station/v201/TC_K_36_CS.toml), [2.1](../conformance/station/v21/TC_K_36_CS.toml) |
| `TC_K_37_CS` | Remote start transaction with charging profile - Success | K05.FR.03, E01.FR.02, F01.FR.10, F01.FR.13 | Not checked yet |
| `TC_K_38_CS` | Remote start transaction with charging profile - Ignore chargingProfile | F01.FR.12, F01.FR.13 | Not checked yet |
| `TC_K_39_CS` | Get Composite Schedule - No ChargingProfile installed on Charging Station | K08.FR.02, K08.FR.03, K08.FR.06 | [2.0.1](../conformance/station/v201/TC_K_39_CS.toml), [2.1](../conformance/station/v21/TC_K_39_CS.toml) |
| `TC_K_40_CS` | Get Composite Schedule - Stacking ChargingProfiles | K08.FR.02, K08.FR.06 | [2.0.1](../conformance/station/v201/TC_K_40_CS.toml), [2.1](../conformance/station/v21/TC_K_40_CS.toml) |
| `TC_K_41_CS` | Get Composite Schedule - Combining chargingProfilePurposes | K08.FR.02, K08.FR.04 | Not checked yet |
| `TC_K_42_CS` | Get Composite Schedule - chargingRateUnit not supported | K08.FR.07 | [2.0.1](../conformance/station/v201/TC_K_42_CS.toml), [2.1](../conformance/station/v21/TC_K_42_CS.toml) |
| `TC_K_47_CS` | Get Composite Schedule - Unknown EVSEId | K08.FR.05 | [2.0.1](../conformance/station/v201/TC_K_47_CS.toml), [2.1](../conformance/station/v21/TC_K_47_CS.toml) |
| `TC_K_52_CS` | EMS Control - Set / Update External Charging Limit (not on a transaction) - ChargingStationExternalConstraints in report | K12.FR.05 | [2.0.1](../conformance/station/v201/manual/TC_K_52_CS.toml), [2.1](../conformance/station/v21/manual/TC_K_52_CS.toml) |
| `TC_K_53_CS` | Charging with load leveling based on High Level Communication - Success | K15.FR.01, K15.FR.06, K15.FR.09, K15.FR.10 | Not checked yet |
| `TC_K_54_CS` | Charging with load leveling based on High Level Communication - No SASchedule (rejected) | K15.FR.01, K17.FR.04 | Not checked yet |
| `TC_K_56_CS` | Charging with load leveling based on High Level Communication - Offline | K15.FR.15, K17.FR.15 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_K_57_CS` | Renegotiating a Charging Schedule ISO 15118-2 - Initiated by EV | K17.FR.01, K17.FR.06, K17.FR.09, K17.FR.10 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_K_58_CS` | Renegotiating a Charging Schedule ISO 15118-2 - Initiated by CSMS | K17.FR.01, K17.FR.06, K17.FR.09, K17.FR.10 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_K_60_CS` | Set Charging Profile - TxProfile with ongoing transaction on the specified EVSE | K01.FR.04, K01.FR.07, K01.FR.15 | Not checked yet |
| `TC_K_100_CS` (2.1 only) | Set Charging Profile - maxOfflineDuration | K01.FR.101, K01.FR.102, K01.FR.103 | Not checked yet |
| `TC_K_101_CS` (2.1 only) | Set Charging Profile - Change operation mode | K01.FR.110 | Not checked yet |
| `TC_K_102_CS` (2.1 only) | Set Charging Profile - limitAtSoc | K01.FR.100 | Not checked yet |
| `TC_K_103_CS` (2.1 only) | Set Charging Profile - Local time - TimeOffset | K01.FR.90 | Not checked: The emulator omits ClockCtrlr.TimeOffset and TimeZone and rejects schedules with useLocalTime. |
| `TC_K_104_CS` (2.1 only) | Set Charging Profile - PriorityCharging | K01.FR.70, K01.FR.71 | [2.1](../conformance/station/v21/TC_K_104_CS.toml) |
| `TC_K_105_CS` (2.1 only) | Set Charging Profile - ChargingStationMaxProfile persistent over reboot | K01.FR.27 | [2.1](../conformance/station/v21/TC_K_105_CS.toml) |
| `TC_K_106_CS` (2.1 only) | Set Charging Profile - randomizedDelay | K01.FR.92, K01.FR.93 | Not checked yet |
| `TC_K_107_CS` (2.1 only) | Set Charging Profile - randomizedDelay - validations | K01.FR.95 | [2.1](../conformance/station/v21/TC_K_107_CS.toml) |
| `TC_K_108_CS` (2.1 only) | Set Charging Profile - randomizedDelay - random for each tx | K01.FR.92, K01.FR.93 | Not checked yet |
| `TC_K_109_CS` (2.1 only) | EMS Control - Set Charging Profile - MaxExternalConstraintsId | use case K01 | [2.1](../conformance/station/v21/manual/TC_K_109_CS.toml) |
| `TC_K_110_CS` (2.1 only) | EMS Control - Set Charging Profile - MaxExternalConstraintsId - validations | K01.FR.81 | [2.1](../conformance/station/v21/TC_K_110_CS.toml) |
| `TC_K_112_CS` (2.1 only) | Get Composite Schedule - randomizedDelay | K08.FR.06 | Not checked yet |
| `TC_K_113_CS` (2.1 only) | Renegotiating a Charging Schedule ISO 15118-20 - Initiated by CSMS | K16.FR.01, K16.FR.02, K16.FR.04, K16.FR.05, K16.FR.14 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_K_114_CS` (2.1 only) | Renegotiating a Charging Schedule ISO 15118-20 - Initiated by EV | K17.FR.01, K17.FR.06, K17.FR.09, K17.FR.10, K17.FR.18 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_K_115_CS` (2.1 only) | ISO 15118-20 Dynamic Control Mode - Success | K17.FR.01, K17.FR.06, K17.FR.09, K17.FR.10, K17.FR.18, K19.FR.01, K19.FR.06, K19.FR.10 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_K_116_CS` (2.1 only) | Renegotiating a Charging Schedule ISO 15118-20 - Adjusting charging schedule when energy needs change | K20.FR.01, K20.FR.02, K17.FR.01, K17.FR.06, K17.FR.09, K17.FR.10 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_K_118_CS` (2.1 only) | Priority Charging - Requesting priority charging remotely | K21.FR.01, K21.FR.02, K21.FR.03, K21.FR.04, K21.FR.05, K21.FR.06, K21.FR.07, K21.FR.08, K21.FR.09 | Not checked yet |
| `TC_K_119_CS` (2.1 only) | Priority Charging - Requesting priority charging locally | K22.FR.01, K22.FR.02, K22.FR.03, K22.FR.04, K22.FR.05 | Not checked yet |
| `TC_K_120_CS` (2.1 only) | EMS Control - Smart Charging with EMS and LocalGeneration | K27.FR.01, K27.FR.02, K27.FR.03, K27.FR.04, K27.FR.05 | [2.1](../conformance/station/v21/manual/TC_K_120_CS.toml) |
| `TC_K_121_CS` (2.1 only) | Dynamic charging profiles from CSMS - Pull | K28.FR.08, K28.FR.09, K28.FR.10 | [2.1](../conformance/station/v21/TC_K_121_CS.toml) |
| `TC_K_122_CS` (2.1 only) | Dynamic charging profiles from CSMS - Push | K28.FR.05, K28.FR.06, K28.FR.09, K28.FR.13, K28.FR.14 | [2.1](../conformance/station/v21/TC_K_122_CS.toml) |
| `TC_K_123_CS` (2.1 only) | Dynamic charging profiles from CSMS - validations | K28.FR.01, K28.FR.02, K28.FR.03, K28.FR.04, K28.FR.11 | [2.1](../conformance/station/v21/TC_K_123_CS.toml) |
| `TC_K_124_CS` (2.1 only) | Dynamic charging profiles by external system - No Dynamic charging profile configured | K29.FR.01, K29.FR.02, K29.FR.04, K29.FR.05, K29.FR.06, K11.FR.06 | [2.1](../conformance/station/v21/manual/TC_K_124_CS.toml) |
| `TC_K_125_CS` (2.1 only) | Dynamic charging profiles by external system - Dynamic charging profile configured | K29.FR.01, K29.FR.02, K29.FR.03, K29.FR.05, K29.FR.06 | Not checked: Part 6 expects ExternalSetpoint and ExternalLimits on a ChargingStationMaxProfile. K01.FR.111 and K01.FR.114 require rejection. K29.FR.03 applies those updates to TxProfile or TxDefaultProfile. |
| `TC_K_129_CS` (2.1 only) | Set Charging Profile - PriorityCharging persistent over reboot | K01.FR.27 | [2.1](../conformance/station/v21/TC_K_129_CS.toml) |
| `TC_K_130_CS` (2.1 only) | Set Charging Profile - PriorityCharging unsupported | K01.FR.120 | [2.1](../conformance/station/v21/TC_K_130_CS.toml) |
| `TC_K_131_CS` (2.1 only) | Set Charging Profile - LocalGeneration unsupported | K01.FR.120 | [2.1](../conformance/station/v21/TC_K_131_CS.toml) |
| `TC_K_132_CS` (2.1 only) | Set Charging Profile - useLocalTime unsupported | K01.FR.123 | [2.1](../conformance/station/v21/TC_K_132_CS.toml) |
| `TC_K_133_CS` (2.1 only) | Set Charging Profile - RandomizedDelay unsupported | K01.FR.124 | [2.1](../conformance/station/v21/TC_K_133_CS.toml) |
| `TC_K_134_CS` (2.1 only) | Set Charging Profile - LimitAtSoC unsupported | K01.FR.125 | [2.1](../conformance/station/v21/TC_K_134_CS.toml) |
| `TC_K_135_CS` (2.1 only) | Idle operationMode - Set Charging Profile - EvseSleep unsupported | K01.FR.126 | [2.1](../conformance/station/v21/TC_K_135_CS.toml) |
| `TC_K_136_CS` (2.1 only) | Set Charging Profile - Local time - TimeZone | K01.FR.90 | Not checked: The emulator omits ClockCtrlr.TimeOffset and TimeZone and rejects schedules with useLocalTime. |

## L Firmware management

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_L_01_CS` | Secure Firmware Update - Installation successful | L01.FR.01, L01.FR.04, L01.FR.05, L01.FR.09, L01.FR.10, L01.FR.12, L01.FR.13, L01.FR.15, L01.FR.20, L01.FR.21 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_02_CS` | Secure Firmware Update - InstallScheduled | L01.FR.01, L01.FR.04, L01.FR.05, L01.FR.09, L01.FR.10, L01.FR.12, L01.FR.15, L01.FR.16, L01.FR.20, L01.FR.21 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_03_CS` | Secure Firmware Update - DownloadScheduled | L01.FR.01, L01.FR.04, L01.FR.05, L01.FR.09, L01.FR.10, L01.FR.12, L01.FR.13, L01.FR.15, L01.FR.20, L01.FR.21 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_05_CS` | Secure Firmware Update - InvalidCertificate | L01.FR.01, L01.FR.02, L01.FR.10, L01.FR.20, L01.FR.21, L01.FR.22 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_06_CS` | Secure Firmware Update - InvalidSignature | L01.FR.01, L01.FR.03, L01.FR.04, L01.FR.10, L01.FR.20 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_07_CS` | Secure Firmware Update - DownloadFailed | L01.FR.01, L01.FR.10, L01.FR.20 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_08_CS` | Secure Firmware Update - InstallVerificationFailed or InstallationFailed | L01.FR.01, L01.FR.10, L01.FR.12, L01.FR.20 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_10_CS` | Secure Firmware Update - AcceptedCanceled | L01.FR.01, L01.FR.10, L01.FR.20, L01.FR.24 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_11_CS` | Secure Firmware Update - Unable to cancel | L01.FR.01, L01.FR.10, L01.FR.20, L01.FR.27 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_12_CS` | Secure Firmware Update - Unable to download/install firmware with ongoing transaction - AllowNewSessionsPendingFirmwareUpdate is true | L01.FR.01, L01.FR.06, L01.FR.07, L01.FR.10, L01.FR.20 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_13_CS` | Secure Firmware Update - Unable to download/install firmware with ongoing transaction - AllowNewSessionsPendingFirmwareUpdate is false | L01.FR.01, L01.FR.06, L01.FR.07, L01.FR.10, L01.FR.20 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_14_CS` | Secure Firmware Update - Unable to install and activate firmware with ongoing transaction - AllowNewSessionsPendingFirmwareUpdate is true | L01.FR.01, L01.FR.06, L01.FR.07, L01.FR.10, L01.FR.20 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_15_CS` | Secure Firmware Update - Unable to install and activate firmware with ongoing transaction - AllowNewSessionsPendingFirmwareUpdate is false | L01.FR.01, L01.FR.06, L01.FR.07, L01.FR.10, L01.FR.20 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_16_CS` | Secure Firmware Update - Able to update firmware with ongoing transaction | L01.FR.01, L01.FR.06, L01.FR.10, L01.FR.20 | Not checked: The emulator does not implement UpdateFirmware. |
| `TC_L_18_CS` | Secure Firmware Update - Missing firmware signing certificate and signature | use case L01 | Not checked: The emulator does not implement UpdateFirmware. |

## M ISO 15118 certificate management

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_M_01_CS` | Install CA certificate - CSMSRootCertificate | M05.FR.01, M05.FR.02 | [2.0.1](../conformance/station/v201/TC_M_01_CS.toml), [2.1](../conformance/station/v21/TC_M_01_CS.toml) |
| `TC_M_02_CS` | Install CA certificate - ManufacturerRootCertificate | M05.FR.01, M05.FR.02 | [2.0.1](../conformance/station/v201/TC_M_02_CS.toml), [2.1](../conformance/station/v21/TC_M_02_CS.toml) |
| `TC_M_03_CS` | Install CA certificate - V2GRootCertificate | M05.FR.01, M05.FR.02 | [2.0.1](../conformance/station/v201/TC_M_03_CS.toml), [2.1](../conformance/station/v21/TC_M_03_CS.toml) |
| `TC_M_04_CS` | Install CA certificate - MORootCertificate | M05.FR.01, M05.FR.02 | [2.0.1](../conformance/station/v201/TC_M_04_CS.toml), [2.1](../conformance/station/v21/TC_M_04_CS.toml) |
| `TC_M_07_CS` | Install CA certificate - Rejected - Certificate invalid | M05.FR.01, M05.FR.07 | [2.0.1](../conformance/station/v201/TC_M_07_CS.toml), [2.1](../conformance/station/v21/TC_M_07_CS.toml) |
| `TC_M_09_CS` | Install CA certificate - AdditionalRootCertificateCheck - Rejected | M05.FR.10, M05.FR.11 | [2.0.1](../conformance/station/v201/security/TC_M_09_CS.toml), [2.1](../conformance/station/v21/security/TC_M_09_CS.toml) |
| `TC_M_12_CS` | Retrieve certificates from Charging Station - CSMSRootCertificate | M03.FR.01, M03.FR.03, M03.FR.04 | [2.0.1](../conformance/station/v201/TC_M_12_CS.toml), [2.1](../conformance/station/v21/TC_M_12_CS.toml) |
| `TC_M_13_CS` | Retrieve certificates from Charging Station - ManufacturerRootCertificate | M03.FR.01, M03.FR.03, M03.FR.04 | [2.0.1](../conformance/station/v201/TC_M_13_CS.toml), [2.1](../conformance/station/v21/TC_M_13_CS.toml) |
| `TC_M_14_CS` | Retrieve certificates from Charging Station - V2GRootCertificate | M03.FR.01, M03.FR.03, M03.FR.04 | [2.0.1](../conformance/station/v201/TC_M_14_CS.toml), [2.1](../conformance/station/v21/TC_M_14_CS.toml) |
| `TC_M_15_CS` | Retrieve certificates from Charging Station - V2GCertificateChain | M03.FR.01, M03.FR.03, M03.FR.04, M03.FR.05 | [2.0.1](../conformance/station/v201/security/TC_M_15_CS.toml), [2.1](../conformance/station/v21/security/TC_M_15_CS.toml) |
| `TC_M_16_CS` | Retrieve certificates from Charging Station - MORootCertificate | M03.FR.01, M03.FR.03, M03.FR.04 | [2.0.1](../conformance/station/v201/TC_M_16_CS.toml), [2.1](../conformance/station/v21/TC_M_16_CS.toml) |
| `TC_M_17_CS` | Retrieve certificates from Charging Station - CSMSRootCertificate & ManufacturerRootCertificate | M03.FR.01, M03.FR.03, M03.FR.04 | [2.0.1](../conformance/station/v201/TC_M_17_CS.toml), [2.1](../conformance/station/v21/TC_M_17_CS.toml) |
| `TC_M_18_CS` | Retrieve certificates from Charging Station - All certificateTypes | M03.FR.01, M03.FR.03, M03.FR.04 | [2.0.1](../conformance/station/v201/TC_M_18_CS.toml), [2.1](../conformance/station/v21/TC_M_18_CS.toml) |
| `TC_M_19_CS` | Retrieve certificates from Charging Station - No matching certificate found | M03.FR.01, M03.FR.02 | [2.0.1](../conformance/station/v201/TC_M_19_CS.toml), [2.1](../conformance/station/v21/TC_M_19_CS.toml) |
| `TC_M_20_CS` | Delete a certificate from a Charging Station - Success | M04.FR.01, M04.FR.02 | [2.0.1](../conformance/station/v201/TC_M_20_CS.toml), [2.1](../conformance/station/v21/TC_M_20_CS.toml) |
| `TC_M_22_CS` | Delete a certificate from a Charging Station - No matching certificate found | M04.FR.01, M04.FR.04 | [2.0.1](../conformance/station/v201/TC_M_22_CS.toml), [2.1](../conformance/station/v21/TC_M_22_CS.toml) |
| `TC_M_23_CS` | Delete a certificate from a Charging Station - Unable to delete the Charging Station Certificate | M04.FR.01, M04.FR.06 | [2.0.1](../conformance/station/v201/security/TC_M_23_CS.toml), [2.1](../conformance/station/v21/security/TC_M_23_CS.toml) |
| `TC_M_24_CS` | Get Charging Station Certificate status - Success | M06.FR.06, M06.FR.07 | Not checked: The built-in signing CA does not add an OCSP responder URL to the V2G leaf certificate. |
| `TC_M_25_CS` | Get Charging Station Certificate status - Rejected | M06.FR.04 | Not checked: The built-in signing CA does not add an OCSP responder URL to the V2G leaf certificate. |
| `TC_M_26_CS` | Certificate Installation EV - Success | M01.FR.01 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_M_27_CS` | Certificate Installation EV - Failed | M01.FR.01, M01.FR.02 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_M_28_CS` | Certificate Update EV - Success | M02.FR.01 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_M_29_CS` | Certificate Update EV - Failed | M02.FR.01 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_M_30_CS` | Install CA certificate - AdditionalRootCertificateCheck - Reconnect using new CSMS Root - Success | M05.FR.13 | Not checked: The script cannot change the certificate chain during the run. |
| `TC_M_31_CS` | Install CA certificate - AdditionalRootCertificateCheck - Reconnect using new CSMS Root - Fallback mechanism | M05.FR.14 | Not checked: The script cannot change the certificate chain during the run. |
| `TC_M_100_CS` (2.1 only) | Certificate Installation EV - ISO 15118-20 - Success | M01.FR.01, M01.FR.04 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_M_101_CS` (2.1 only) | Install CA certificate - OEMRootCertificate | M05.FR.01, M05.FR.02 | [2.1](../conformance/station/v21/security/TC_M_101_CS.toml) |

## N Diagnostics

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_N_01_CS` | Get Monitoring Report - with monitoringCriteria | N02.FR.01, N02.FR.03, N02.FR.04, N02.FR.05, N02.FR.06, N02.FR.09, N02.FR.12, N02.FR.13, N02.FR.14, N02.FR.22 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_02_CS` | Get Monitoring Report - with component/variable | N02.FR.01, N02.FR.03, N02.FR.04, N02.FR.05, N02.FR.08, N02.FR.09 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_03_CS` | Get Monitoring Report - with component criteria and component/variable | N02.FR.01, N02.FR.03, N02.FR.04, N02.FR.05, N02.FR.09, N02.FR.10, N02.FR.13 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_04_CS` | Get Monitoring Report - for unknown component criteria | N02.FR.02 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_05_CS` | Set Monitoring Base - success | N03.FR.01, N03.FR.03, N03.FR.04, N03.FR.05 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_06_CS` | Set Monitoring Base - test removal custom monitors | N03.FR.01, N03.FR.05 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_07_CS` | Set Monitoring Base - for unknown base type | N03.FR.02 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_08_CS` | Set Variable Monitoring - one setMonitoringData element | N04.FR.01, N04.FR.02, N04.FR.08, N04.FR.11 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_09_CS` | Set Variable Monitoring - Multiple elements on different component and variable | N04.FR.01, N04.FR.02, N04.FR.08, N04.FR.11 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_10_CS` | Set Variable Monitoring - Multiple monitors on the same component and variable | N04.FR.01, N04.FR.02, N04.FR.08, N04.FR.11 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_11_CS` | Set Variable Monitoring - Unknown component | N04.FR.03 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_12_CS` | Set Variable Monitoring - Value out of range - Delta monitor | N04.FR.14 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_13_CS` | Set Variable Monitoring - Value out of range - Threshold monitor | N04.FR.06 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_15_CS` | Set Variable Monitoring - Duplicate Variable type/severity combination | N04.FR.10 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_16_CS` | Set Monitoring Level - Success | N05.FR.01, N05.FR.03 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_17_CS` | Set Monitoring Level - Out of range | N05.FR.02 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_18_CS` | Clear Monitoring - Success | N06.FR.01, N06.FR.05 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_19_CS` | Clear Monitoring - Not found | N06.FR.02 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_20_CS` | Alert Event - Threshold value exceeded | N07.FR.06, N07.FR.07, N07.FR.16, N07.FR.17 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_21_CS` | Alert Event - Caused by hardwired trigger | use case N07 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_22_CS` | Offline Notification - OfflineMonitoringEventQueuingSeverity set equal or lower than severityLevel of the monitor | N07.FR.04 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_23_CS` | Offline Notification - OfflineMonitoringEventQueuingSeverity set higher than severityLevel of the monitor | N07.FR.04 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_24_CS` | Set Variable Monitoring - Periodic event | N04.FR.01, N04.FR.08, N08.FR.05, N08.FR.06 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_25_CS` | Retrieve Log Information - Diagnostics Log - Success | N01.FR.01, N01.FR.02, N01.FR.04, N01.FR.07, N01.FR.08, N01.FR.09, N01.FR.13 | Not checked: The emulator does not implement GetLog. |
| `TC_N_26_CS` | Retrieve Log Information - Diagnostics Log - Upload failed | N01.FR.01, N01.FR.02, N01.FR.04, N01.FR.07, N01.FR.08, N01.FR.10, N01.FR.13 | Not checked: The emulator does not implement GetLog. |
| `TC_N_27_CS` | Get Customer Information - Accepted + data | N09.FR.02, N09.FR.05 | Not checked: The emulator does not implement CustomerInformation. |
| `TC_N_28_CS` | Get Customer Information - Accepted + no data | N09.FR.02, N09.FR.06 | Not checked: The emulator does not implement CustomerInformation. |
| `TC_N_29_CS` | Get Customer Information - Not Accepted | N09.FR.03 | Not checked: The emulator does not implement CustomerInformation. |
| `TC_N_30_CS` | Clear Customer Information - Clear and report + data | N10.FR.01, N10.FR.03 | Not checked: The emulator does not implement CustomerInformation. |
| `TC_N_31_CS` | Clear Customer Information - Clear and report + no data | N10.FR.01, N10.FR.04 | Not checked: The emulator does not implement CustomerInformation. |
| `TC_N_32_CS` | Clear Customer Information - Clear and no report | N10.FR.01, N10.FR.06 | Not checked: The emulator does not implement CustomerInformation. |
| `TC_N_33_CS` | Clear Customer Information - Invalid | N10.FR.01, N10.FR.05 | Not checked: The emulator does not implement CustomerInformation. |
| `TC_N_34_CS` | Retrieve Log Information - Rejected | N01.FR.05 | Not checked: The emulator does not implement GetLog. |
| `TC_N_35_CS` | Retrieve Log Information - Security Log - Success | N01.FR.01, N01.FR.02, N01.FR.03, N01.FR.07, N01.FR.08, N01.FR.09, N01.FR.13 | Not checked: The emulator does not implement GetLog. |
| `TC_N_36_CS` | Retrieve Log Information - Second Request | N01.FR.01, N01.FR.02, N01.FR.03, N01.FR.07, N01.FR.08, N01.FR.09, N01.FR.12, N01.FR.13 | Not checked: The emulator does not implement GetLog. |
| `TC_N_37_CS` | Set Variable Monitoring - Unknown Variable | N04.FR.04 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_38_CS` | Set Variable Monitoring - Not supported MonitorType | N04.FR.05 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_39_CS` | Set Variable Monitoring - Component/Variable combination does NOT correspond | N04.FR.16 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_40_CS` | Set Variable Monitoring - Replace Variable Monitor | N04.FR.12 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_41_CS` | Set Variable Monitoring - Return to FactoryDefault | N03.FR.04, N04.FR.15 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_43_CS` | Set Variable Monitoring - First SetMonitoringData and third SetMonitoringData are valid, but the second contains an out of range value | use case N04 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_44_CS` | Clear Monitoring - Rejected | N06.FR.03 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_45_CS` | Alert Event - Delta value exceeded | N07.FR.06, N07.FR.07, N07.FR.18, N07.FR.19 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_47_CS` | Get Monitoring report - Report all | N02.FR.01, N02.FR.11 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_48_CS` | Alert Event - Variable monitoring on write only | N07.FR.10 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_51_CS` | Set Variable Monitoring - Modifying a VariableMonitor and trigger | N07.FR.11 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_52_CS` | Set Variable Monitoring - Removing a VariableMonitor | N07.FR.12 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_53_CS` | Alert Event - Persistant over reboot | N07.FR.13 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_56_CS` | Alert Event - Delta value NOT numeric exceeded | N07.FR.06, N07.FR.07, N07.FR.18, N07.FR.19 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_61_CS` | Alert Event - Variable monitoring on numeric | N07.FR.10 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_62_CS` | Clear Customer Information - Clear and report - customerIdentifier | N10.FR.01, N10.FR.03 | Not checked: The emulator does not implement CustomerInformation. |
| `TC_N_63_CS` | Clear Customer Information - Clear and report - customerCertificate | N10.FR.09 | Not checked: The emulator does not implement CustomerInformation. |
| `TC_N_100_CS` (2.1 only) | Retrieve Log Information - DataCollectorLog - Success | N01.FR.01, N01.FR.02, N01.FR.07, N01.FR.08, N01.FR.09, N01.FR.13, N01.FR.24 | Not checked: The emulator does not implement GetLog. |
| `TC_N_101_CS` (2.1 only) | Retrieve Log Information - validations | N01.FR.30 | Not checked: The emulator does not implement GetLog. |
| `TC_N_102_CS` (2.1 only) | Retrieve Log Information - Authentication - HTTP | N01.FR.01, N01.FR.02, N01.FR.04, N01.FR.07, N01.FR.08, N01.FR.09, N01.FR.13, N01.FR.21, N01.FR.25 | Not checked: The emulator does not implement GetLog. |
| `TC_N_103_CS` (2.1 only) | Retrieve Log Information - Authentication - HTTPS | N01.FR.01, N01.FR.02, N01.FR.04, N01.FR.07, N01.FR.08, N01.FR.09, N01.FR.13, N01.FR.21, N01.FR.25 | Not checked: The emulator does not implement GetLog. |
| `TC_N_104_CS` (2.1 only) | Get Monitoring report - TargetDeltaMonitoring | N02.FR.01, N02.FR.03, N02.FR.04, N02.FR.06, N02.FR.09, N02.FR.10, N02.FR.22, N02.FR.23 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_105_CS` (2.1 only) | Set Variable Monitoring - Set Frequent Periodic Variable Monitoring - Periodic | N11.FR.01, N11.FR.02, N12.FR.01, N13.FR.01, N13.FR.03, N13.FR.04, N13.FR.06 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_106_CS` (2.1 only) | Set Variable Monitoring - Set Frequent Periodic Variable Monitoring - CSMS rejects stream | N11.FR.01, N11.FR.02, N11.FR.07 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_108_CS` (2.1 only) | Set Variable Monitoring - Close Periodic Event Streams | N11.FR.01, N11.FR.02, N13.FR.01, N13.FR.03, N13.FR.05 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |
| `TC_N_109_CS` (2.1 only) | Set Variable Monitoring - Adjust Periodic Event Streams | N11.FR.01, N11.FR.02, N14.FR.03, N15.FR.01, N15.FR.04 | Not checked: The emulator does not implement the configurable monitoring controller or its monitoring commands. |

## O Display message

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_O_01_CS` | Set Display Message - Success | O01.FR.12 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_02_CS` | Get all Display Messages - Success | O03.FR.01, O03.FR.02, O03.FR.03, O03.FR.04, O03.FR.05 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_03_CS` | Get all Display Messages - No DisplayMessages configured | O03.FR.06 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_04_CS` | Clear Display Message - Success | O05.FR.01 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_05_CS` | Clear Display Message - Unknown Key | O05.FR.02 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_06_CS` | Set Display Message - Specific transaction - Success | O02.FR.02, O02.FR.14 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_07_CS` | Get a Specific Display Message - Id | O04.FR.01, O04.FR.03, O04.FR.04, O04.FR.05, O04.FR.06 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_08_CS` | Get a Specific Display Message - Priority | O04.FR.01, O04.FR.03, O04.FR.04, O04.FR.05, O04.FR.06 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_09_CS` | Get a Specific Display Message - State | O04.FR.01, O04.FR.03, O04.FR.04, O04.FR.05, O04.FR.06 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_10_CS` | Set Display Message - Specific transaction - UnknownTransaction | O02.FR.01 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_11_CS` | Get a Specific Display Message - Unknown parameters | O04.FR.02 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_12_CS` | Set Display Message - Replace DisplayMessage | O06.FR.01 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_13_CS` | Set Display Message - Display message at StartTime | O01.FR.06 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_14_CS` | Set Display Message - Remove message after EndTime | O01.FR.07 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_17_CS` | Set Display Message - NotSupportedPriority | O02.FR.03, O01.FR.01 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_18_CS` | Set Display Message - NotSupportedState | O02.FR.04, O01.FR.02 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_19_CS` | Set Display Message - NotSupportedMessageFormat | O02.FR.05, O01.FR.03 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_20_CS` | Set Display Message - Persistent over reboot | O01.FR.10 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_22_CS` | Set Display Message - Multiple In front priority | O01.FR.14 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_24_CS` | Set Display Message - Second Alwaysfront priority | O01.FR.16 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_27_CS` | Set Display Message - Specific transaction - Display message at StartTime | O02.FR.06 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_28_CS` | Set Display Message - Specific transaction - Remove message after EndTime | O02.FR.07 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_30_CS` | Set Display Message - Specific transaction - Multiple In front priority | O02.FR.16 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_32_CS` | Set Display Message - Specific transaction - Second Alwaysfront priority | O02.FR.18 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_33_CS` | Get a Specific Display Message - No DisplayMessages configured | O04.FR.07 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_34_CS` | Get a Specific Display Message - Known Id, but not matching State | O04.FR.02 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_35_CS` | Get a Specific Display Message - Known Id, but not matching Priority | O04.FR.02 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_36_CS` | Set Display Message - State Charging | use case O01 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_37_CS` | Set Display Message - State Idle | use case O01 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_38_CS` | Set Display Message - State Unavailable | use case O01 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_39_CS` | Set Display Message - State Faulted | use case O01 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_100_CS` (2.1 only) | Set Display Message - unsupported language | O01.FR.18 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |
| `TC_O_101_CS` (2.1 only) | Set Display Message - Language preference of the EV Driver | C01.FR.08, O01.FR.08, O01.FR.09 | Not checked: The emulator does not implement SetDisplayMessage, GetDisplayMessages or ClearDisplayMessage. |

## P Data transfer

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_P_01_CS` | Data Transfer to the Charging Station - Rejected / Unknown VendorId / Unknown MessageId | P01.FR.05, P01.FR.06 | [2.0.1](../conformance/station/v201/TC_P_01_CS.toml), [2.1](../conformance/station/v21/TC_P_01_CS.toml) |
| `TC_P_03_CS` | CustomData - Receive custom data | none named | [2.0.1](../conformance/station/v201/TC_P_03_CS.toml), [2.1](../conformance/station/v21/TC_P_03_CS.toml) |
| `TC_P_04_CS` | Able to receive customData - ChargingProfile | none named | [2.0.1](../conformance/station/v201/TC_P_04_CS.toml), [2.1](../conformance/station/v21/TC_P_04_CS.toml) |

## Q Bidirectional power transfer

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_Q_100_CS` (2.1 only) | V2X Authorisation - V2X Tx Measurands defined | Q01.FR.33, Q01.FR.34, Q01.FR.35 | Not checked yet |
| `TC_Q_101_CS` (2.1 only) | V2X Authorisation - ISO15118-20 - Processing charging needs | Q01.FR.03, Q01.FR.06, K17.FR.10 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_Q_102_CS` (2.1 only) | V2X Authorisation - ISO15118-20 - Charging only (V2X control) before starting V2X - Allowed Energy Transfer modes omitted | Q02.FR.04 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_Q_103_CS` (2.1 only) | V2X Authorisation - ISO15118-20 - Charging needs rejected | Q01.FR.03, Q01.FR.06 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_Q_104_CS` (2.1 only) | V2X Authorisation - ISO15118-20 - Scheduled Control | Q01.FR.03, Q02.FR.05, Q02.FR.07 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_Q_107_CS` (2.1 only) | V2X Authorisation - ISO15118-20 - Charging only (V2X control) before starting V2X | Q01.FR.02, Q01.FR.03, Q02.FR.04, Q02.FR.06, Q02.FR.07 | Not checked: Needs an EV that communicates with the station over ISO 15118. |
| `TC_Q_109_CS` (2.1 only) | Central dynamic schedule control with setpoint - push | K28.FR.05, K28.FR.06, K28.FR.09 | Not checked yet |
| `TC_Q_110_CS` (2.1 only) | Central V2X control with dynamic CSMS setpoint - pull | K28.FR.08, K28.FR.09, K28.FR.10 | Not checked yet |
| `TC_Q_111_CS` (2.1 only) | External V2X control - with a charging profile from CSMS - setpoint | Q05.FR.01, Q05.FR.03, Q05.FR.05 | Not checked yet |
| `TC_Q_112_CS` (2.1 only) | External V2X control - with a charging profile from CSMS - limit | Q05.FR.02, Q05.FR.04, Q05.FR.06 | Not checked yet |
| `TC_Q_113_CS` (2.1 only) | External V2X control - with a charging profile from CSMS - Duration expired | Q05.FR.07 | Not checked yet |
| `TC_Q_114_CS` (2.1 only) | External V2X control - with a charging profile from an External System - Dynamic external limits control | Q06.FR.02, Q06.FR.05, Q06.FR.07, Q06.FR.11 | Not checked yet |
| `TC_Q_115_CS` (2.1 only) | External V2X control - with a charging profile from an External System - Dynamic setpoint control | Q06.FR.04, Q06.FR.06, Q06.FR.07, Q06.FR.11 | Not checked yet |
| `TC_Q_116_CS` (2.1 only) | External V2X control - with a charging profile from an External System - Scheduled external limits control | Q06.FR.01, Q06.FR.02, Q06.FR.10 | Not checked yet |
| `TC_Q_117_CS` (2.1 only) | Frequency Support - Central V2X control - push | K28.FR.05, K28.FR.06, K28.FR.09 | Not checked yet |
| `TC_Q_118_CS` (2.1 only) | Frequency Support - Central V2X control - Duration expired | Q05.FR.07 | Not checked yet |
| `TC_Q_119_CS` (2.1 only) | Frequency Support - Local V2X control - Charging profile validations | Q08.FR.01, Q08.FR.03, Q08.FR.04, Q08.FR.05 | Not checked yet |
| `TC_Q_120_CS` (2.1 only) | Frequency Support - Local V2X control - AFRR support | Q08.FR.11 | Not checked yet |
| `TC_Q_122_CS` (2.1 only) | Local V2X control for load balancing - threshold validations | Q09.FR.02 | Not checked yet |
| `TC_Q_123_CS` (2.1 only) | Local V2X control for load balancing - not supported | Q09.FR.01 | Not checked yet |
| `TC_Q_125_CS` (2.1 only) | Idle operationMode - Idle, minimizing energy consumption - Idle with EvseSleep | Q10.FR.01, Q10.FR.03, Q10.FR.04 | Not checked yet |
| `TC_Q_126_CS` (2.1 only) | Idle operationMode - Idle, minimizing energy consumption - Idle with EvseSleep unsupported | Q10.FR.05 | Not checked yet |
| `TC_Q_127_CS` (2.1 only) | Idle operationMode - Idle, minimizing energy consumption - Charging profile validations | Q10.FR.02 | Not checked yet |
| `TC_Q_128_CS` (2.1 only) | Going offline during V2X operation - invalidAfterOfflineDuration = true | K01.FR.101, K01.FR.102, K01.FR.103 | Not checked yet |
| `TC_Q_130_CS` (2.1 only) | V2X Authorisation - ISO15118-20 - has ISO15118ServiceRenegotiationSupport - Charging needs rejected | Q01.FR.03, Q01.FR.05 | Not checked: Needs an EV that communicates with the station over ISO 15118. |

## R DER control

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_R_100_CS` (2.1 only) | Starting a V2X session with DER control in EVSE - Persistent DERControls | R01.FR.02 | Not checked yet |
| `TC_R_101_CS` (2.1 only) | Starting a V2X session with DER control in EVSE - Device model | R01.FR.01 | Not checked yet |
| `TC_R_102_CS` (2.1 only) | Configure DER control settings at CS - clearing controlTypes | R04.FR.02, R04.FR.05, R04.FR.30, R04.FR.37, R04.FR.41, R04.FR.42, R04.FR.44 | Not checked yet |
| `TC_R_103_CS` (2.1 only) | Configure DER control settings at CS - validations | R04.FR.01, R04.FR.30, R04.FR.36, R04.FR.41, R04.FR.42, R04.FR.43 | Not checked yet |
| `TC_R_104_CS` (2.1 only) | Configure DER control settings at CS - superseding future DER control | R04.FR.02, R04.FR.03, R04.FR.05, R04.FR.06 | Not checked yet |
| `TC_R_105_CS` (2.1 only) | Configure DER control settings at CS - superseding active DER control | R04.FR.06, R04.FR.21, R04.FR.22 | Not checked yet |
| `TC_R_106_CS` (2.1 only) | Configure DER control settings at CS - Active DER control supersedes new DER control | R04.FR.06, R04.FR.20, R04.FR.22 | Not checked yet |
| `TC_R_108_CS` (2.1 only) | Charging station reporting a DER event | R05.FR.01, R05.FR.02, R05.FR.03, R05.FR.04 | Not checked yet |

## S Battery swapping

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_S_102_CS` (2.1 only) | Battery Swap - Remote Start - not enough batteries | S02.FR.04 | Not checked yet |
| `TC_S_104_CS` (2.1 only) | Battery Swap - Charging - Variables validation | S04.FR.08, S04.FR.09, S04.FR.10 | Not checked yet |
| `TC_S_105_CS` (2.1 only) | Battery Swap - Charging - Battery Swap Charging | S01.FR.01, S03.FR.01, S03.FR.02, S03.FR.03, S04.FR.01, S04.FR.02, S04.FR.07, S04.FR.06 | Not checked yet |
