# CSMS check coverage

Every CSMS test case of OCPP Part 6 (OCPP 2.0.1 Edition 4 and OCPP 2.1 Edition 2), with the [CSMS check](scenarios.md#csms-checks) that follows it. The requirements are the functional requirement ids of Part 2 that the test case names (the use cases when it names none). A check that passes shows that the central system answered as the test case expects in that run; it is not a certification. How each check differs from its test case is listed in the [OCPP 2.0.1 conformance notes](OCPP_2.0.1_CONFORMANCE.md#csms-checks).

This page is generated from [`conformance/csms/test-cases.toml`](../conformance/csms/test-cases.toml) (the test cases), [`conformance/csms/coverage.toml`](../conformance/csms/coverage.toml) (why a case has no check) and the checks; `crates/kirby-csms/tests/csms_checks.rs` fails when it is out of date.

## Summary

Checked totals include partial checks.

| Block | 2.0.1 cases | 2.0.1 checked | 2.1 cases | 2.1 checked |
| --- | --- | --- | --- | --- |
| [A Security](#a-security) | 13 | 6 | 13 | 6 |
| [B Provisioning](#b-provisioning) | 22 | 22 | 27 | 26 |
| [C Authorization](#c-authorization) | 16 | 13 | 29 | 17 |
| [D Local authorization list management](#d-local-authorization-list-management) | 6 | 6 | 6 | 6 |
| [E Transactions](#e-transactions) | 27 | 27 | 36 | 36 |
| [F Remote control](#f-remote-control) | 15 | 15 | 16 | 16 |
| [G Availability](#g-availability) | 10 | 10 | 10 | 10 |
| [H Reservation](#h-reservation) | 9 | 9 | 9 | 9 |
| [I Tariff and cost](#i-tariff-and-cost) | 2 | 2 | 12 | 8 |
| [J Meter values](#j-meter-values) | 9 | 9 | 9 | 9 |
| [K Smart charging](#k-smart-charging) | 32 | 27 | 45 | 32 |
| [L Firmware management](#l-firmware-management) | 19 | 0 | 19 | 0 |
| [M ISO 15118 certificate management](#m-iso-15118-certificate-management) | 18 | 15 | 20 | 16 |
| [N Diagnostics](#n-diagnostics) | 30 | 0 | 36 | 0 |
| [O Display message](#o-display-message) | 21 | 0 | 23 | 0 |
| [P Data transfer](#p-data-transfer) | 2 | 2 | 2 | 2 |
| [Q Bidirectional power transfer](#q-bidirectional-power-transfer) | 0 | 0 | 13 | 0 |
| [R DER control](#r-der-control) | 0 | 0 | 2 | 0 |
| [S Battery swapping](#s-battery-swapping) | 0 | 0 | 2 | 0 |
| All | 251 | 163 | 329 | 193 |

## A Security

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_A_01_CSMS` | Basic Authentication - Valid username/password combination | A00.FR.204, B01.FR.02 | [2.0.1](../conformance/csms/v201/security/TC_A_01_CSMS.toml), [2.1](../conformance/csms/v21/security/TC_A_01_CSMS.toml) |
| `TC_A_02_CSMS` | Basic Authentication - Username does not equal ChargingStationId | A00.FR.204 | Not checked: The CSMS must refuse the initial connection, before a scenario can start. |
| `TC_A_03_CSMS` | Basic Authentication - Invalid password | A00.FR.204 | Not checked: The CSMS must refuse the initial connection, before a scenario can start. |
| `TC_A_04_CSMS` | TLS - server-side certificate - Valid certificate | A00.FR.306, A00.FR.307, A00.FR.312, A00.FR.318, A00.FR.321, A00.FR.502, A00.FR.503, A00.FR.507, A00.FR.508, A00.FR.510 | Not checked: A successful TLS connection does not verify every required cipher suite. The station cannot offer all of them individually. |
| `TC_A_06_CSMS` | TLS - server-side certificate - TLS version too low | A00.FR.314, A00.FR.315, A00.FR.409, A00.FR.416, A00.FR.417, A00.FR.418 | Not checked: The CSMS must refuse the initial connection, before a scenario can start. |
| `TC_A_07_CSMS` | TLS - Client-side certificate - valid certificate | A00.FR.409, A00.FR.410, A00.FR.415, A00.FR.416, A00.FR.421 | Not checked: A successful TLS connection does not verify every required cipher suite. The station cannot offer all of them individually. |
| `TC_A_08_CSMS` | TLS - Client-side certificate - Invalid certificate | A00.FR.405, A00.FR.407, A00.FR.409, A00.FR.410 | Not checked: The CSMS must refuse the initial connection, before a scenario can start. |
| `TC_A_09_CSMS` | Update Charging Station Password for HTTP Basic Authentication - Accepted | A01.FR.02, A01.FR.03 | [2.0.1](../conformance/csms/v201/security/manual/TC_A_09_CSMS.toml), [2.1](../conformance/csms/v21/security/manual/TC_A_09_CSMS.toml) |
| `TC_A_10_CSMS` | Update Charging Station Password for HTTP Basic Authentication - Rejected | A01.FR.02, A01.FR.04, A01.FR.05 | [2.0.1](../conformance/csms/v201/security/manual/TC_A_10_CSMS.toml), [2.1](../conformance/csms/v21/security/manual/TC_A_10_CSMS.toml) |
| `TC_A_11_CSMS` | Update Charging Station Certificate by request of CSMS - Success - Charging Station Certificate | A02.FR.11, A02.FR.14, F06.FR.01 | [2.0.1](../conformance/csms/v201/security/manual/TC_A_11_CSMS.toml), [2.1](../conformance/csms/v21/security/manual/TC_A_11_CSMS.toml) |
| `TC_A_12_CSMS` | Update Charging Station Certificate by request of CSMS - Success - V2G Certificate | A02.FR.11, F06.FR.01 | [2.0.1](../conformance/csms/v201/security/manual/TC_A_12_CSMS.toml), [2.1](../conformance/csms/v21/security/manual/TC_A_12_CSMS.toml) |
| `TC_A_14_CSMS` | Update Charging Station Certificate by request of CSMS - Invalid certificate | use case A02 | [2.0.1](../conformance/csms/v201/security/manual/TC_A_14_CSMS.toml), [2.1](../conformance/csms/v21/security/manual/TC_A_14_CSMS.toml) |
| `TC_A_19_CSMS` | Upgrade Charging Station Security Profile - Accepted | A05.FR.04, A05.FR.07 | Not checked: After a successful upgrade the station drops the old profile. The scenario cannot check whether the CSMS still accepts that profile. |

## B Provisioning

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_B_01_CSMS` | Cold Boot Charging Station - Accepted | B01.FR.02 | [2.0.1](../conformance/csms/v201/TC_B_01_CSMS.toml), [2.1](../conformance/csms/v21/TC_B_01_CSMS.toml) |
| `TC_B_02_CSMS` | Cold Boot Charging Station - Pending | B02.FR.01, B02.FR.06 | [2.0.1](../conformance/csms/v201/registration/TC_B_02_CSMS.toml), [2.1](../conformance/csms/v21/registration/TC_B_02_CSMS.toml) |
| `TC_B_06_CSMS` | Get Variables - single value | B06.FR.01, B06.FR.02, B06.FR.03, B06.FR.04, B06.FR.10, B06.FR.11 | [2.0.1](../conformance/csms/v201/manual/TC_B_06_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_06_CSMS.toml) |
| `TC_B_07_CSMS` | Get Variables - multiple values | B06.FR.01, B06.FR.02, B06.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_B_07_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_07_CSMS.toml) |
| `TC_B_08_CSMS` | Get Variables - limit to maximum number of values | B06.FR.05 | [2.0.1](../conformance/csms/v201/manual/TC_B_08_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_08_CSMS.toml) |
| `TC_B_09_CSMS` | Set Variables - single value | B05.FR.01, B05.FR.02, B05.FR.03, B05.FR.10, B05.FR.12 | [2.0.1](../conformance/csms/v201/manual/TC_B_09_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_09_CSMS.toml) |
| `TC_B_10_CSMS` | Set Variables - multiple values | B05.FR.01, B05.FR.02, B05.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_B_10_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_10_CSMS.toml) |
| `TC_B_12_CSMS` | Get Base Report - ConfigurationInventory | B07.FR.07 | [2.0.1](../conformance/csms/v201/manual/TC_B_12_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_12_CSMS.toml) |
| `TC_B_13_CSMS` | Get Base Report - FullInventory | B07.FR.08 | [2.0.1](../conformance/csms/v201/manual/TC_B_13_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_13_CSMS.toml) |
| `TC_B_14_CSMS` | Get Base Report - SummaryInventory | B07.FR.09 | [2.0.1](../conformance/csms/v201/manual/TC_B_14_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_14_CSMS.toml) |
| `TC_B_18_CSMS` | Get Custom Report - with componentCriteria and component/variables | B08.FR.01, B08.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_B_18_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_18_CSMS.toml) |
| `TC_B_20_CSMS` | Reset Charging Station - Without ongoing transaction - OnIdle | B11.FR.04 | [2.0.1](../conformance/csms/v201/manual/TC_B_20_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_20_CSMS.toml) |
| `TC_B_21_CSMS` | Reset Charging Station - With Ongoing Transaction - OnIdle | B12.FR.01, B12.FR.03, E07.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_B_21_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_21_CSMS.toml) |
| `TC_B_22_CSMS` | Reset Charging Station - With Ongoing Transaction - Immediate | use case B12 | [2.0.1](../conformance/csms/v201/manual/TC_B_22_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_22_CSMS.toml) |
| `TC_B_25_CSMS` | Reset EVSE - Without ongoing transaction | B11.FR.04 | [2.0.1](../conformance/csms/v201/manual/TC_B_25_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_25_CSMS.toml) |
| `TC_B_26_CSMS` | Reset EVSE - With Ongoing Transaction - OnIdle | B12.FR.07 | [2.0.1](../conformance/csms/v201/manual/TC_B_26_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_26_CSMS.toml) |
| `TC_B_27_CSMS` | Reset EVSE - With Ongoing Transaction - Immediate | use case B12 | [2.0.1](../conformance/csms/v201/manual/TC_B_27_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_27_CSMS.toml) |
| `TC_B_30_CSMS` | Cold Boot Charging Station - Pending/Rejected - SecurityError | B02.FR.09, B03.FR.07 | [2.0.1](../conformance/csms/v201/registration/TC_B_30_CSMS.toml), [2.1](../conformance/csms/v21/registration/TC_B_30_CSMS.toml) |
| `TC_B_31_CSMS` | Cold Boot Charging Station - Pending/Rejected - TriggerMessage | use case B02, F06 | [2.0.1](../conformance/csms/v201/registration/TC_B_31_CSMS.toml), [2.1](../conformance/csms/v21/registration/TC_B_31_CSMS.toml) |
| `TC_B_42_CSMS` | Set new NetworkConnectionProfile - Accepted | B09.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_B_42_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_42_CSMS.toml) |
| `TC_B_44_CSMS` | Set new NetworkConnectionProfile - Failed | B09.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_B_44_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_B_44_CSMS.toml) |
| `TC_B_58_CSMS` | WebSocket Subprotocol validation | none named | [2.0.1](../conformance/csms/v201/TC_B_58_CSMS.toml), [2.1](../conformance/csms/v21/TC_B_58_CSMS.toml) |
| `TC_B_100_CSMS` (2.1 only) | Set new NetworkConnectionProfile - Identity and password | B09.FR.01, B09.FR.14 | [2.1](../conformance/csms/v21/manual/TC_B_100_CSMS.toml) |
| `TC_B_103_CSMS` (2.1 only) | Reset ImmediateAndResume - With Ongoing Transaction - Resuming Energy Transfer | B13.FR.31 | [2.1](../conformance/csms/v21/manual/TC_B_103_CSMS.toml) |
| `TC_B_104_CSMS` (2.1 only) | Reset ImmediateAndResume - Without ongoing transaction | use case B13 | [2.1](../conformance/csms/v21/manual/TC_B_104_CSMS.toml) |
| `TC_B_105_CSMS` (2.1 only) | Set new NetworkConnectionProfile - Add new NetworkConfiguration using SetVariables | B09.FR.29, B09.FR.30 | Not checked: The emulator reports ApnEnabled and VpnEnabled as read-only and cannot apply APN settings. |
| `TC_B_116_CSMS` (2.1 only) | Reset ImmediateAndResume - With Ongoing Transaction and SmartCharging - resuming energytransfer | B13.FR.31 | [2.1](../conformance/csms/v21/manual/TC_B_116_CSMS.toml) |

## C Authorization

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_C_02_CSMS` | Local start transaction - Authorization Invalid/Unknown | C01.FR.07, C04.FR.01, C06.FR.04 | [2.0.1](../conformance/csms/v201/TC_C_02_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_02_CSMS.toml) |
| `TC_C_06_CSMS` | Local start transaction - Authorization Blocked | C01.FR.07 | [2.0.1](../conformance/csms/v201/TC_C_06_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_06_CSMS.toml) |
| `TC_C_07_CSMS` | Local start transaction - Authorization Expired | C01.FR.07 | [2.0.1](../conformance/csms/v201/TC_C_07_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_07_CSMS.toml) |
| `TC_C_08_CSMS` | Authorization through authorization cache - Accepted | use case C12 | [2.0.1](../conformance/csms/v201/TC_C_08_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_08_CSMS.toml) |
| `TC_C_20_CSMS` | Authorization through authorization cache - Invalid | use case C12 | [2.0.1](../conformance/csms/v201/TC_C_20_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_20_CSMS.toml) |
| `TC_C_37_CSMS` | Clear Authorization Data in Authorization Cache - Accepted | use case C11 | [2.0.1](../conformance/csms/v201/manual/TC_C_37_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_C_37_CSMS.toml) |
| `TC_C_38_CSMS` | Clear Authorization Data in Authorization Cache - Rejected | use case C11 | [2.0.1](../conformance/csms/v201/manual/TC_C_38_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_C_38_CSMS.toml) |
| `TC_C_39_CSMS` | Authorization by GroupId - Success | use case C09 | [2.0.1](../conformance/csms/v201/TC_C_39_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_39_CSMS.toml) |
| `TC_C_40_CSMS` | Authorization by GroupId - Success with Local Authorization List | use case C09 | [2.0.1](../conformance/csms/v201/TC_C_40_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_40_CSMS.toml) |
| `TC_C_43_CSMS` | Authorization by GroupId - Invalid status with Local Authorization List | use case C09 | [2.0.1](../conformance/csms/v201/TC_C_43_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_43_CSMS.toml) |
| `TC_C_47_CSMS` | Stop Transaction with a Master Pass - With UI - All transactions | use case C16 | [2.0.1](../conformance/csms/v201/TC_C_47_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_47_CSMS.toml) |
| `TC_C_48_CSMS` | Stop Transaction with a Master Pass - With UI - With UI - Specific transactions | use case C16 | [2.0.1](../conformance/csms/v201/TC_C_48_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_48_CSMS.toml) |
| `TC_C_49_CSMS` | Stop Transaction with a Master Pass - Without UI | use case C16 | [2.0.1](../conformance/csms/v201/TC_C_49_CSMS.toml), [2.1](../conformance/csms/v21/TC_C_49_CSMS.toml) |
| `TC_C_50_CSMS` | Authorization using Contract Certificates 15118 - Online - Local contract certificate validation - Accepted | C07.FR.04 | Not checked: The emulator cannot perform ISO 15118 contract certificate authorization. |
| `TC_C_51_CSMS` | Authorization using Contract Certificates 15118 - Online - Local contract certificate validation - Rejected | C07.FR.16 | Not checked: The emulator cannot perform ISO 15118 contract certificate authorization. |
| `TC_C_52_CSMS` | Authorization using Contract Certificates 15118 - Online - Central contract certificate validation - Accepted | C07.FR.04, C07.FR.05 | Not checked: The emulator cannot perform ISO 15118 contract certificate authorization. |
| `TC_C_103_CSMS` (2.1 only) | Authorization with prepaid card - success | C17.FR.01, C17.FR.03 | [2.1](../conformance/csms/v21/TC_C_103_CSMS.toml) |
| `TC_C_104_CSMS` (2.1 only) | Authorization with prepaid card - no credit | C17.FR.02 | [2.1](../conformance/csms/v21/TC_C_104_CSMS.toml) |
| `TC_C_108_CSMS` (2.1 only) | Integrated Payment Terminal - VAT number validation | C18.FR.09, C18.FR.10 | Not checked yet |
| `TC_C_113_CSMS` (2.1 only) | Integrated Payment Terminal - Cancelation after start of transaction - stopped by EV driver | C20.FR.05 | Not checked yet |
| `TC_C_117_CSMS` (2.1 only) | Settlement at end of transaction - settled by CSMS, receipt by CSMS | C21.FR.03, C21.FR.05 | Not checked yet |
| `TC_C_118_CSMS` (2.1 only) | Settlement at end of transaction - settled by CS, receipt by CSMS | C21.FR.03 | Not checked yet |
| `TC_C_119_CSMS` (2.1 only) | Settlement - is rejected or fails - Failed | use case C22 | Not checked yet |
| `TC_C_120_CSMS` (2.1 only) | Settlement - is rejected or fails - Rejected | use case C22 | Not checked yet |
| `TC_C_125_CSMS` (2.1 only) | Ad hoc payment via stand-alone payment terminal - central cost calculation | C24.FR.01, C24.FR.02, C24.FR.10 | [2.1](../conformance/csms/v21/manual/TC_C_125_CSMS.toml) |
| `TC_C_126_CSMS` (2.1 only) | Ad hoc payment via stand-alone payment terminal - local cost calculation | C24.FR.01, C24.FR.02, C24.FR.10 | [2.1](../conformance/csms/v21/manual/TC_C_126_CSMS.toml) |
| `TC_C_131_CSMS` (2.1 only) | Ad hoc payment via static or dynamic QR code - success | C25.FR.07, C25.FR.09, C25.FR.20, C25.FR.21, C25.FR.23, C25.FR.24, C25.FR.40, C25.FR.41 | Not checked yet |
| `TC_C_132_CSMS` (2.1 only) | Ad hoc payment via static or dynamic QR code - invalid URL parameters | C25.FR.09 | Not checked yet |
| `TC_C_133_CSMS` (2.1 only) | Ad hoc payment via static or dynamic QR code - invalid totp | C25.FR.07, C25.FR.08 | Not checked yet |

## D Local authorization list management

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_D_01_CSMS` | Send Local Authorization List - Full | use case D01 | [2.0.1](../conformance/csms/v201/manual/TC_D_01_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_D_01_CSMS.toml) |
| `TC_D_02_CSMS` | Send Local Authorization List - Differential Update | use case D01 | [2.0.1](../conformance/csms/v201/manual/TC_D_02_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_D_02_CSMS.toml) |
| `TC_D_03_CSMS` | Send Local Authorization List - Differential Remove | use case D01 | [2.0.1](../conformance/csms/v201/manual/TC_D_03_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_D_03_CSMS.toml) |
| `TC_D_04_CSMS` | Send Local Authorization List - Full with empty list | use case D01 | [2.0.1](../conformance/csms/v201/manual/TC_D_04_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_D_04_CSMS.toml) |
| `TC_D_08_CSMS` | Get Local List Version - Success | use case D02 | [2.0.1](../conformance/csms/v201/manual/TC_D_08_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_D_08_CSMS.toml) |
| `TC_D_09_CSMS` | Get Local List Version - No list available | use case D02 | [2.0.1](../conformance/csms/v201/manual/TC_D_09_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_D_09_CSMS.toml) |

## E Transactions

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_E_01_CSMS` | Start transaction options - PowerPathClosed | E01.FR.05 | [2.0.1](../conformance/csms/v201/TC_E_01_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_01_CSMS.toml) |
| `TC_E_02_CSMS` | Start transaction options - EnergyTransfer | E01.FR.06 | [2.0.1](../conformance/csms/v201/TC_E_02_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_02_CSMS.toml) |
| `TC_E_03_CSMS` | Local start transaction - Cable plugin first - Success | E02.FR.02 | [2.0.1](../conformance/csms/v201/TC_E_03_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_03_CSMS.toml) |
| `TC_E_04_CSMS` | Local start transaction - Authorization first - Success | E03.FR.02 | [2.0.1](../conformance/csms/v201/TC_E_04_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_04_CSMS.toml) |
| `TC_E_07_CSMS` | Stop transaction options - PowerPathClosed - Local stop | E06.FR.06 | [2.0.1](../conformance/csms/v201/TC_E_07_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_07_CSMS.toml) |
| `TC_E_08_CSMS` | Stop transaction options - EnergyTransfer stopped - StopAuthorized | E06.FR.07 | [2.0.1](../conformance/csms/v201/TC_E_08_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_08_CSMS.toml) |
| `TC_E_09_CSMS` | Start transaction options - EVConnected | E01.FR.02 | [2.0.1](../conformance/csms/v201/TC_E_09_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_09_CSMS.toml) |
| `TC_E_10_CSMS` | Start transaction options - Authorized - Local | E01.FR.03 | [2.0.1](../conformance/csms/v201/TC_E_10_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_10_CSMS.toml) |
| `TC_E_11_CSMS` | Start transaction options - DataSigned | E01.FR.04 | [2.0.1](../conformance/csms/v201/TC_E_11_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_11_CSMS.toml) |
| `TC_E_12_CSMS` | Start transaction options - ParkingBayOccupied | E01.FR.01 | [2.0.1](../conformance/csms/v201/TC_E_12_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_12_CSMS.toml) |
| `TC_E_14_CSMS` | Stop transaction options - EVDisconnected - Charging Station side | E06.FR.02 | [2.0.1](../conformance/csms/v201/TC_E_14_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_14_CSMS.toml) |
| `TC_E_15_CSMS` | Stop transaction options - StopAuthorized - Local | E06.FR.03 | [2.0.1](../conformance/csms/v201/TC_E_15_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_15_CSMS.toml) |
| `TC_E_16_CSMS` | Stop transaction options - Deauthorized - Invalid idToken | E06.FR.04, E01.FR.11, E01.FR.12 | [2.0.1](../conformance/csms/v201/TC_E_16_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_16_CSMS.toml) |
| `TC_E_17_CSMS` | Stop transaction options - Deauthorized - EV side disconnect | E06.FR.04 | [2.0.1](../conformance/csms/v201/TC_E_17_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_17_CSMS.toml) |
| `TC_E_19_CSMS` | Stop transaction options - ParkingBayUnoccupied | E06.FR.01 | [2.0.1](../conformance/csms/v201/TC_E_19_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_19_CSMS.toml) |
| `TC_E_20_CSMS` | Stop transaction options - EVDisconnected - EV side (able to charge IEC 61851-1 EV) | E06.FR.02 | [2.0.1](../conformance/csms/v201/TC_E_20_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_20_CSMS.toml) |
| `TC_E_21_CSMS` | Stop transaction options - StopAuthorized - Remote | E06.FR.03, F03.FR.01, F03.FR.09, F03.FR.10 | [2.0.1](../conformance/csms/v201/manual/TC_E_21_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_E_21_CSMS.toml) |
| `TC_E_22_CSMS` | Stop transaction options - EnergyTransfer stopped - SuspendedEV | E06.FR.07 | [2.0.1](../conformance/csms/v201/TC_E_22_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_22_CSMS.toml) |
| `TC_E_26_CSMS` | Disconnect cable on EV-side - Suspend transaction | E10.FR.01 | [2.0.1](../conformance/csms/v201/TC_E_26_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_26_CSMS.toml) |
| `TC_E_29_CSMS` | Check Transaction status - Transaction with id ongoing - with message in queue | E14.FR.02, E14.FR.04 | [2.0.1](../conformance/csms/v201/manual/TC_E_29_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_E_29_CSMS.toml) |
| `TC_E_30_CSMS` | Check Transaction status - Transaction with id ongoing - without message in queue | E14.FR.02, E14.FR.05 | [2.0.1](../conformance/csms/v201/manual/TC_E_30_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_E_30_CSMS.toml) |
| `TC_E_31_CSMS` | Check Transaction status - Transaction with id ended - with message in queue | E14.FR.03, E14.FR.04 | [2.0.1](../conformance/csms/v201/manual/TC_E_31_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_E_31_CSMS.toml) |
| `TC_E_33_CSMS` | Check Transaction status - Without transactionId - with message in queue | E14.FR.06, E14.FR.07 | [2.0.1](../conformance/csms/v201/manual/TC_E_33_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_E_33_CSMS.toml) |
| `TC_E_34_CSMS` | Check Transaction status - Without transactionId - without message in queue | E14.FR.06, E14.FR.08 | [2.0.1](../conformance/csms/v201/manual/TC_E_34_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_E_34_CSMS.toml) |
| `TC_E_38_CSMS` | Local start transaction - EV not ready | use case E03 | [2.0.1](../conformance/csms/v201/TC_E_38_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_38_CSMS.toml) |
| `TC_E_39_CSMS` | Stop transaction options - Deauthorized - timeout | E03.FR.04, E03.FR.05, E06.FR.04 | [2.0.1](../conformance/csms/v201/TC_E_39_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_39_CSMS.toml) |
| `TC_E_53_CSMS` | Reset Sequence Number - CSMS accepting seqNo = 0 at start of transaction | E01.FR.07 | [2.0.1](../conformance/csms/v201/TC_E_53_CSMS.toml), [2.1](../conformance/csms/v21/TC_E_53_CSMS.toml) |
| `TC_E_102_CSMS` (2.1 only) | Transactions with fixed cost, energy or time - CSMS and CS both specify limits | E16.FR.01, E16.FR.02, E16.FR.03 | [2.1](../conformance/csms/v21/TC_E_102_CSMS.toml) |
| `TC_E_106_CSMS` (2.1 only) | Transactions with fixed cost, energy or time - CS specifies energy limit | use case E16 | [2.1](../conformance/csms/v21/TC_E_106_CSMS.toml) |
| `TC_E_107_CSMS` (2.1 only) | Transactions with fixed cost, energy or time - CS specifies time limit | use case E16 | [2.1](../conformance/csms/v21/TC_E_107_CSMS.toml) |
| `TC_E_108_CSMS` (2.1 only) | Transactions with fixed cost, energy or time - CS calculates costs and specifies limit | use case E16 | [2.1](../conformance/csms/v21/manual/TC_E_108_CSMS.toml) |
| `TC_E_109_CSMS` (2.1 only) | Transactions with fixed cost, energy or time - CSMS calculates costs and specifies cost limit | E16.FR.02, E16.FR.11 | [2.1](../conformance/csms/v21/TC_E_109_CSMS.toml) |
| `TC_E_110_CSMS` (2.1 only) | Transactions with fixed cost, energy or time - CSMS specifies energy limit | E16.FR.02 | [2.1](../conformance/csms/v21/TC_E_110_CSMS.toml) |
| `TC_E_111_CSMS` (2.1 only) | Transactions with fixed cost, energy or time - CSMS specifies time limit | E16.FR.02 | [2.1](../conformance/csms/v21/TC_E_111_CSMS.toml) |
| `TC_E_113_CSMS` (2.1 only) | Resuming transaction after interruption - TxResumptionTimeout not expired - TxAllowEnergyTransferResumption is true | E17.FR.15 | [2.1](../conformance/csms/v21/TC_E_113_CSMS.toml) |
| `TC_E_117_CSMS` (2.1 only) | Set Charging Profile - Resuming transaction after interruption - TxResumptionTimeout not expired - TxAllowEnergyTransferResumption is true | E17.FR.15 | [2.1](../conformance/csms/v21/manual/TC_E_117_CSMS.toml) |

## F Remote control

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_F_01_CSMS` | Remote start transaction - Cable plugin first | use case F01 | [2.0.1](../conformance/csms/v201/manual/TC_F_01_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_01_CSMS.toml) |
| `TC_F_02_CSMS` | Remote start transaction - Remote start first - AuthorizeRemoteStart is true | F02.FR.01, F01.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_F_02_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_02_CSMS.toml) |
| `TC_F_03_CSMS` | Remote start transaction - Remote start first - AuthorizeRemoteStart is false | F02.FR.01, F01.FR.02 | [2.0.1](../conformance/csms/v201/manual/TC_F_03_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_03_CSMS.toml) |
| `TC_F_04_CSMS` | Remote start transaction - Remote start first - Cable plugin timeout | E03.FR.04, E03.FR.05 | [2.0.1](../conformance/csms/v201/manual/TC_F_04_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_04_CSMS.toml) |
| `TC_F_06_CSMS` | Remote unlock Connector - Without ongoing transaction - Accepted | use case F05 | [2.0.1](../conformance/csms/v201/manual/TC_F_06_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_06_CSMS.toml) |
| `TC_F_11_CSMS` | Trigger message - MeterValues - Specific EVSE | F06.FR.01, F06.FR.02 | [2.0.1](../conformance/csms/v201/manual/TC_F_11_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_11_CSMS.toml) |
| `TC_F_12_CSMS` | Trigger message - MeterValues - All EVSE | F06.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_F_12_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_12_CSMS.toml) |
| `TC_F_13_CSMS` | Trigger message - TransactionEvent - Specific EVSE | F06.FR.01, F06.FR.02 | [2.0.1](../conformance/csms/v201/manual/TC_F_13_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_13_CSMS.toml) |
| `TC_F_14_CSMS` | Trigger message - TransactionEvent - All EVSE | F06.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_F_14_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_14_CSMS.toml) |
| `TC_F_15_CSMS` | Trigger message - LogStatusNotification - Idle | F06.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_F_15_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_15_CSMS.toml) |
| `TC_F_18_CSMS` | Trigger message - FirmwareStatusNotification - Idle | F06.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_F_18_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_18_CSMS.toml) |
| `TC_F_20_CSMS` | Trigger message - Heartbeat | F06.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_F_20_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_20_CSMS.toml) |
| `TC_F_23_CSMS` | Trigger message - StatusNotification - Specific EVSE - Available | F06.FR.01, F06.FR.02, F06.FR.13 | [2.0.1](../conformance/csms/v201/manual/TC_F_23_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_23_CSMS.toml) |
| `TC_F_24_CSMS` | Trigger message - StatusNotification - Specific EVSE - Occupied | F06.FR.01, F06.FR.02, F06.FR.13 | [2.0.1](../conformance/csms/v201/manual/TC_F_24_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_24_CSMS.toml) |
| `TC_F_27_CSMS` | Trigger message - NotImplemented | F06.FR.08 | [2.0.1](../conformance/csms/v201/manual/TC_F_27_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_F_27_CSMS.toml) |
| `TC_F_100_CSMS` (2.1 only) | Trigger message - CustomTrigger | use case F06 | [2.1](../conformance/csms/v21/manual/TC_F_100_CSMS.toml) |

## G Availability

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_G_03_CSMS` | Change Availability EVSE - Operative to inoperative | use case G03 | [2.0.1](../conformance/csms/v201/manual/TC_G_03_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_G_03_CSMS.toml) |
| `TC_G_04_CSMS` | Change Availability EVSE - Inoperative to operative | use case G03 | [2.0.1](../conformance/csms/v201/manual/TC_G_04_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_G_04_CSMS.toml) |
| `TC_G_05_CSMS` | Change Availability Charging Station - Operative to inoperative | use case G04 | [2.0.1](../conformance/csms/v201/manual/TC_G_05_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_G_05_CSMS.toml) |
| `TC_G_06_CSMS` | Change Availability Charging Station - Inoperative to operative | use case G04 | [2.0.1](../conformance/csms/v201/manual/TC_G_06_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_G_06_CSMS.toml) |
| `TC_G_07_CSMS` | Change Availability Connector - Operative to inoperative | use case G03 | [2.0.1](../conformance/csms/v201/manual/TC_G_07_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_G_07_CSMS.toml) |
| `TC_G_08_CSMS` | Change Availability Connector - Inoperative to operative | use case G03 | [2.0.1](../conformance/csms/v201/manual/TC_G_08_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_G_08_CSMS.toml) |
| `TC_G_11_CSMS` | Change Availability EVSE - With ongoing transaction | use case G03 | [2.0.1](../conformance/csms/v201/manual/TC_G_11_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_G_11_CSMS.toml) |
| `TC_G_14_CSMS` | Change Availability Charging Station - With ongoing transaction | use case G04 | [2.0.1](../conformance/csms/v201/manual/TC_G_14_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_G_14_CSMS.toml) |
| `TC_G_17_CSMS` | Change Availability Connector - With ongoing transaction | use case G03 | [2.0.1](../conformance/csms/v201/manual/TC_G_17_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_G_17_CSMS.toml) |
| `TC_G_20_CSMS` | Connector status Notification - Lock Failure | G05.FR.03 | [2.0.1](../conformance/csms/v201/TC_G_20_CSMS.toml), [2.1](../conformance/csms/v21/TC_G_20_CSMS.toml) |

## H Reservation

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_H_01_CSMS` | Reserve a specific EVSE - Accepted - Valid idToken | use case H01, H03 | [2.0.1](../conformance/csms/v201/manual/TC_H_01_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_H_01_CSMS.toml) |
| `TC_H_07_CSMS` | Reserve a specific EVSE - Reservation Ended / not used | use case H01, H04 | [2.0.1](../conformance/csms/v201/manual/TC_H_07_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_H_07_CSMS.toml) |
| `TC_H_08_CSMS` | Reserve an unspecified EVSE - Accepted | use case H01, H03 | [2.0.1](../conformance/csms/v201/manual/TC_H_08_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_H_08_CSMS.toml) |
| `TC_H_14_CSMS` | Reserve an unspecified EVSE - Amount of EVSEs available equals the amount of reservations | use case H01 | [2.0.1](../conformance/csms/v201/manual/TC_H_14_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_H_14_CSMS.toml) |
| `TC_H_15_CSMS` | Reserve a connector with a specific type - Success | use case H01, H03 | [2.0.1](../conformance/csms/v201/manual/TC_H_15_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_H_15_CSMS.toml) |
| `TC_H_17_CSMS` | Cancel reservation of an EVSE - Success | use case H02 | [2.0.1](../conformance/csms/v201/manual/TC_H_17_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_H_17_CSMS.toml) |
| `TC_H_19_CSMS` | Reserve a specific EVSE - Use a reserved EVSE with GroupId | use case H01, H03 | [2.0.1](../conformance/csms/v201/manual/TC_H_19_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_H_19_CSMS.toml) |
| `TC_H_20_CSMS` | Charging Station cancels reservation when Faulted | use case H01 | [2.0.1](../conformance/csms/v201/manual/TC_H_20_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_H_20_CSMS.toml) |
| `TC_H_22_CSMS` | Reserve a specific EVSE - Configured to Reject | use case H01 | [2.0.1](../conformance/csms/v201/manual/TC_H_22_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_H_22_CSMS.toml) |

## I Tariff and cost

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_I_01_CSMS` | Show EV Driver running total cost during charging - costUpdatedRequest | I02.FR.01 | [2.0.1](../conformance/csms/v201/TC_I_01_CSMS.toml), [2.1](../conformance/csms/v21/TC_I_01_CSMS.toml) |
| `TC_I_02_CSMS` | Show EV Driver Final Total Cost After Charging | I03.FR.02 | [2.0.1](../conformance/csms/v201/TC_I_02_CSMS.toml), [2.1](../conformance/csms/v21/TC_I_02_CSMS.toml) |
| `TC_I_101_CSMS` (2.1 only) | Set Default Tariff - startTimeOfDay, endTimeOfDay | use case I07, I12 | [2.1](../conformance/csms/v21/manual/TC_I_101_CSMS.toml) |
| `TC_I_102_CSMS` (2.1 only) | Set Default Tariff - TariffMaxElements | use case I07, I11 | [2.1](../conformance/csms/v21/manual/TC_I_102_CSMS.toml) |
| `TC_I_105_CSMS` (2.1 only) | Set Default Tariff - TariffConditionsSupported is false | use case I07 | [2.1](../conformance/csms/v21/manual/TC_I_105_CSMS.toml) |
| `TC_I_106_CSMS` (2.1 only) | Set Default Tariff - validations | use case I07, I09 | [2.1](../conformance/csms/v21/manual/TC_I_106_CSMS.toml) |
| `TC_I_109_CSMS` (2.1 only) | Receive Driver Tariff - Goodflow | I08.FR.01 | [2.1](../conformance/csms/v21/TC_I_109_CSMS.toml) |
| `TC_I_110_CSMS` (2.1 only) | Clear Tariffs - DefaultTariff | use case I10 | [2.1](../conformance/csms/v21/manual/TC_I_110_CSMS.toml) |
| `TC_I_113_CSMS` (2.1 only) | Local Cost Calculation - Change transaction tariff - TariffMaxElements | use case I11 | Not checked yet |
| `TC_I_114_CSMS` (2.1 only) | Local Cost Calculation - Change transaction tariff - TariffConditionsSupported is false | use case I11 | Not checked yet |
| `TC_I_115_CSMS` (2.1 only) | Local Cost Calculation - Change transaction tariff - TariffConditionsSupported is true | use case I11 | Not checked yet |
| `TC_I_122_CSMS` (2.1 only) | Local Cost Calculation - Cost Details of Transaction | use case I12 | Not checked yet |

## J Meter values

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_J_01_CSMS` | Clock-aligned Meter Values - No transaction ongoing | J01.FR.18 | [2.0.1](../conformance/csms/v201/TC_J_01_CSMS.toml), [2.1](../conformance/csms/v21/TC_J_01_CSMS.toml) |
| `TC_J_02_CSMS` | Clock-aligned Meter Values - Transaction ongoing | J01.FR.18 | [2.0.1](../conformance/csms/v201/TC_J_02_CSMS.toml), [2.1](../conformance/csms/v21/TC_J_02_CSMS.toml) |
| `TC_J_03_CSMS` | Clock-aligned Meter Values - EventType Ended | J01.FR.18 | [2.0.1](../conformance/csms/v201/TC_J_03_CSMS.toml), [2.1](../conformance/csms/v21/TC_J_03_CSMS.toml) |
| `TC_J_04_CSMS` | Clock-aligned Meter Values - Signed | J01.FR.21 | [2.0.1](../conformance/csms/v201/TC_J_04_CSMS.toml), [2.1](../conformance/csms/v21/TC_J_04_CSMS.toml) |
| `TC_J_07_CSMS` | Sampled Meter Values - EventType Started - EVSE known | J02.FR.19 | [2.0.1](../conformance/csms/v201/TC_J_07_CSMS.toml), [2.1](../conformance/csms/v21/TC_J_07_CSMS.toml) |
| `TC_J_08_CSMS` | Sampled Meter Values - Context Transaction.Begin - EVSE not known | J02.FR.19 | [2.0.1](../conformance/csms/v201/TC_J_08_CSMS.toml), [2.1](../conformance/csms/v21/TC_J_08_CSMS.toml) |
| `TC_J_09_CSMS` | Sampled Meter Values - EventType Updated | J02.FR.19 | [2.0.1](../conformance/csms/v201/TC_J_09_CSMS.toml), [2.1](../conformance/csms/v21/TC_J_09_CSMS.toml) |
| `TC_J_10_CSMS` | Sampled Meter Values - EventType Ended | J02.FR.19 | [2.0.1](../conformance/csms/v201/TC_J_10_CSMS.toml), [2.1](../conformance/csms/v21/TC_J_10_CSMS.toml) |
| `TC_J_11_CSMS` | Sampled Meter Values - Signed | J02.FR.21 | [2.0.1](../conformance/csms/v201/TC_J_11_CSMS.toml), [2.1](../conformance/csms/v21/TC_J_11_CSMS.toml) |

## K Smart charging

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_K_01_CSMS` | Set Charging Profile - TxDefaultProfile - Specific EVSE | K01.FR.31 | [2.0.1](../conformance/csms/v201/manual/TC_K_01_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_01_CSMS.toml) |
| `TC_K_02_CSMS` | Set Charging Profile - TxProfile without ongoing transaction on the specified EVSE | use case K01 | [2.0.1](../conformance/csms/v201/manual/TC_K_02_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_02_CSMS.toml) |
| `TC_K_03_CSMS` | Set Charging Profile - ChargingStationMaxProfile | K01.FR.31, K01.FR.38 | [2.0.1](../conformance/csms/v201/manual/TC_K_03_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_03_CSMS.toml) |
| `TC_K_04_CSMS` | Replace charging profile - With chargingProfileId | none named | [2.0.1](../conformance/csms/v201/manual/TC_K_04_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_04_CSMS.toml) |
| `TC_K_05_CSMS` | Clear Charging Profile - With chargingProfileId | K10.FR.02 | [2.0.1](../conformance/csms/v201/manual/TC_K_05_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_05_CSMS.toml) |
| `TC_K_06_CSMS` | Clear Charging Profile - With stackLevel/purpose combination for one profile | K10.FR.02 | [2.0.1](../conformance/csms/v201/manual/TC_K_06_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_06_CSMS.toml) |
| `TC_K_08_CSMS` | Clear Charging Profile - Without previous charging profile | use case K10 | [2.0.1](../conformance/csms/v201/manual/TC_K_08_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_08_CSMS.toml) |
| `TC_K_10_CSMS` | Set Charging Profile - TxDefaultProfile - All EVSE | K01.FR.31 | [2.0.1](../conformance/csms/v201/manual/TC_K_10_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_10_CSMS.toml) |
| `TC_K_15_CSMS` | Set Charging Profile - Not Supported | use case K01 | [2.0.1](../conformance/csms/v201/manual/TC_K_15_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_15_CSMS.toml) |
| `TC_K_19_CSMS` | Set Charging Profile - ChargingProfileKind is Recurring | use case K01 | [2.0.1](../conformance/csms/v201/manual/TC_K_19_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_19_CSMS.toml) |
| `TC_K_29_CSMS` | Get Charging Profile - EvseId 0 | K09.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_K_29_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_29_CSMS.toml) |
| `TC_K_30_CSMS` | Get Charging Profile - EvseId > 0 | K09.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_K_30_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_30_CSMS.toml) |
| `TC_K_31_CSMS` | Get Charging Profile - No EvseId | K09.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_K_31_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_31_CSMS.toml) |
| `TC_K_32_CSMS` | Get Charging Profile - chargingProfileId | K09.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_K_32_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_32_CSMS.toml) |
| `TC_K_33_CSMS` | Get Charging Profile - EvseId > 0 + stackLevel | K09.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_K_33_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_33_CSMS.toml) |
| `TC_K_34_CSMS` | Get Charging Profile - EvseId > 0 + chargingLimitSource | K09.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_K_34_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_34_CSMS.toml) |
| `TC_K_35_CSMS` | Get Charging Profile - EvseId > 0 + chargingProfilePurpose | K09.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_K_35_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_35_CSMS.toml) |
| `TC_K_36_CSMS` | Get Charging Profile - EvseId > 0 + chargingProfilePurpose + stackLevel | K09.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_K_36_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_36_CSMS.toml) |
| `TC_K_37_CSMS` | Remote start transaction with charging profile - Success | K05.FR.02, F01.FR.08, F01.FR.09, F01.FR.11 | [2.0.1](../conformance/csms/v201/manual/TC_K_37_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_37_CSMS.toml) |
| `TC_K_43_CSMS` | Get Composite Schedule - Specific EVSE | K08.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_K_43_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_43_CSMS.toml) |
| `TC_K_44_CSMS` | Get Composite Schedule - Charging Station | K08.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_K_44_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_44_CSMS.toml) |
| `TC_K_48_CSMS` | EMS Control - Set / Update External Charging Limit (not on a transaction) | use case K12 | [2.0.1](../conformance/csms/v201/TC_K_48_CSMS.toml), [2.1](../conformance/csms/v21/TC_K_48_CSMS.toml) |
| `TC_K_50_CSMS` | EMS Control - Reset / release external charging limit - Without ongoing transaction | use case K13 | [2.0.1](../conformance/csms/v201/TC_K_50_CSMS.toml), [2.1](../conformance/csms/v21/TC_K_50_CSMS.toml) |
| `TC_K_51_CSMS` | EMS Control - Reset / release external charging limit - With ongoing transaction | use case K13 | [2.0.1](../conformance/csms/v201/TC_K_51_CSMS.toml), [2.1](../conformance/csms/v21/TC_K_51_CSMS.toml) |
| `TC_K_52_CSMS` | EMS Control - Set / Update External Charging Limit (not on a transaction) - ChargingStationExternalConstraints in report | use case K12 | [2.0.1](../conformance/csms/v201/manual/TC_K_52_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_52_CSMS.toml) |
| `TC_K_53_CSMS` | Charging with load leveling based on High Level Communication - Success | K15.FR.02, K15.FR.03, K15.FR.05, K15.FR.07, K15.FR.11 | Not checked yet |
| `TC_K_55_CSMS` | Charging with load leveling based on High Level Communication - EV charging profile exceeds limits | K15.FR.12, K15.FR.13, K16.FR.07, K16.FR.08, K17.FR.12, K17.FR.13 | Not checked yet |
| `TC_K_57_CSMS` | Renegotiating a Charging Schedule ISO 15118-20 - Initiated by EV | K17.FR.02, K17.FR.03, K17.FR.05, K17.FR.07, K17.FR.11 | Not checked yet |
| `TC_K_58_CSMS` | Renegotiating a Charging Schedule ISO 15118-2 - Initiated by CSMS | K16.FR.06 | Not checked yet |
| `TC_K_59_CSMS` | Renegotiating a Charging Schedule ISO 15118-2 - Initiated by CSMS - Send NotifyEVChargingNeeds | K16.FR.12 | Not checked yet |
| `TC_K_60_CSMS` | Set Charging Profile - TxProfile with ongoing transaction on the specified EVSE | K01.FR.03, K01.FR.31 | [2.0.1](../conformance/csms/v201/manual/TC_K_60_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_60_CSMS.toml) |
| `TC_K_70_CSMS` | Set Charging Profile - Multiple Profiles | none named | [2.0.1](../conformance/csms/v201/manual/TC_K_70_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_K_70_CSMS.toml) |
| `TC_K_100_CSMS` (2.1 only) | Set Charging Profile - maxOfflineDuration | use case K01 | [2.1](../conformance/csms/v21/manual/TC_K_100_CSMS.toml) |
| `TC_K_101_CSMS` (2.1 only) | Set Charging Profile - Change operation mode | use case K01 | Not checked yet |
| `TC_K_102_CSMS` (2.1 only) | Set Charging Profile - limitAtSoc | K01.FR.104 | [2.1](../conformance/csms/v21/manual/TC_K_102_CSMS.toml) |
| `TC_K_104_CSMS` (2.1 only) | Set Charging Profile - PriorityCharging | K01.FR.72, K01.FR.73 | [2.1](../conformance/csms/v21/manual/TC_K_104_CSMS.toml) |
| `TC_K_106_CSMS` (2.1 only) | Set Charging Profile - randomizedDelay | K01.FR.96 | [2.1](../conformance/csms/v21/manual/TC_K_106_CSMS.toml) |
| `TC_K_109_CSMS` (2.1 only) | EMS Control - Set Charging Profile - MaxExternalConstraintsId | K01.FR.80 | Not checked yet |
| `TC_K_113_CSMS` (2.1 only) | Renegotiating a Charging Schedule ISO 15118-20 - Initiated by CSMS | K16.FR.06 | Not checked yet |
| `TC_K_114_CSMS` (2.1 only) | Renegotiating a Charging Schedule ISO 15118-20 - Initiated by EV | K17.FR.02, K17.FR.03, K17.FR.05, K17.FR.07, K17.FR.08, K17.FR.11 | Not checked yet |
| `TC_K_115_CSMS` (2.1 only) | ISO 15118-20 Dynamic Control Mode - Success | K17.FR.02, K17.FR.03, K17.FR.05, K17.FR.07, K17.FR.08, K17.FR.11, K17.FR.19, K19.FR.02, K19.FR.03, K19.FR.05, K19.FR.07, K19.FR.08 | Not checked yet |
| `TC_K_117_CSMS` (2.1 only) | ISO 15118-20 Dynamic Control Mode - Adjusting charging schedule | K20.FR.03 | Not checked yet |
| `TC_K_118_CSMS` (2.1 only) | Priority Charging - Requesting priority charging remotely | K21.FR.09, K21.FR.10 | [2.1](../conformance/csms/v21/manual/TC_K_118_CSMS.toml) |
| `TC_K_121_CSMS` (2.1 only) | Dynamic charging profiles from CSMS - Pull | K28.FR.01, K28.FR.02, K28.FR.07, K28.FR.12 | Not checked yet |
| `TC_K_126_CSMS` (2.1 only) | ISO 15118-20 Dynamic Control Mode - Sets no charging profile | K19.FR.02, K19.FR.04 | Not checked yet |

## L Firmware management

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_L_01_CSMS` | Secure Firmware Update - Installation successful | L01.FR.01, L01.FR.11, L01.FR.15 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_02_CSMS` | Secure Firmware Update - InstallScheduled | L01.FR.01, L01.FR.11, L01.FR.15 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_03_CSMS` | Secure Firmware Update - DownloadScheduled | L01.FR.01, L01.FR.11, L01.FR.15 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_04_CSMS` | Secure Firmware Update - RevokedCertificate | L01.FR.01 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_05_CSMS` | Secure Firmware Update - InvalidCertificate | L01.FR.01 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_06_CSMS` | Secure Firmware Update - InvalidSignature | L01.FR.01, L01.FR.11 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_07_CSMS` | Secure Firmware Update - DownloadFailed | L01.FR.01, L01.FR.11 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_08_CSMS` | Secure Firmware Update - InstallVerificationFailed | L01.FR.01, L01.FR.11 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_09_CSMS` | Secure Firmware Update - InstallationFailed | L01.FR.01, L01.FR.11 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_10_CSMS` | Secure Firmware Update - AcceptedCanceled | L01.FR.01, L01.FR.11, L01.FR.24 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_11_CSMS` | Secure Firmware Update - Unable to cancel | L01.FR.01, L01.FR.11, L01.FR.27 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_13_CSMS` | Secure Firmware Update - Unable to download/install firmware with ongoing transaction - AllowNewSessionsPendingFirmwareUpdate is false | L01.FR.01, L01.FR.11 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_17_CSMS` | Publish Firmware - Published | use case L03 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_19_CSMS` | Publish Firmware - Invalid Checksum | use case L03 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_20_CSMS` | Publish Firmware - PublishFailed | use case L03 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_21_CSMS` | Unpublish Firmware - Unpublished | use case L04 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_22_CSMS` | Unpublish Firmware - NoFirmware | use case L04 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_23_CSMS` | Unpublish Firmware - Download Ongoing | use case L04 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |
| `TC_L_24_CSMS` | Publish Firmware - Download failed | use case L03 | Not checked: The station does not implement firmware management (UpdateFirmware, PublishFirmware, UnpublishFirmware). |

## M ISO 15118 certificate management

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_M_01_CSMS` | Install CA certificate - CSMSRootCertificate | M05.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_01_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_01_CSMS.toml) |
| `TC_M_02_CSMS` | Install CA certificate - ManufacturerRootCertificate | M05.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_02_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_02_CSMS.toml) |
| `TC_M_03_CSMS` | Install CA certificate - V2GRootCertificate | M05.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_03_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_03_CSMS.toml) |
| `TC_M_04_CSMS` | Install CA certificate - MORootCertificate | M05.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_04_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_04_CSMS.toml) |
| `TC_M_05_CSMS` | Install CA certificate - Failed | M05.FR.01, M05.FR.03 | [2.0.1](../conformance/csms/v201/manual/TC_M_05_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_05_CSMS.toml) |
| `TC_M_12_CSMS` | Retrieve certificates from Charging Station - CSMSRootCertificate | M03.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_12_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_12_CSMS.toml) |
| `TC_M_13_CSMS` | Retrieve certificates from Charging Station - ManufacturerRootCertificate | M03.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_13_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_13_CSMS.toml) |
| `TC_M_14_CSMS` | Retrieve certificates from Charging Station - V2GRootCertificate | M03.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_14_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_14_CSMS.toml) |
| `TC_M_15_CSMS` | Retrieve certificates from Charging Station - V2GCertificateChain | M03.FR.01, M03.FR.05 | [2.0.1](../conformance/csms/v201/manual/TC_M_15_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_15_CSMS.toml) |
| `TC_M_16_CSMS` | Retrieve certificates from Charging Station - MORootCertificate | M03.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_16_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_16_CSMS.toml) |
| `TC_M_17_CSMS` | Retrieve certificates from Charging Station - CSMSRootCertificate & ManufacturerRootCertificate | M03.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_17_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_17_CSMS.toml) |
| `TC_M_18_CSMS` | Retrieve certificates from Charging Station - All certificateTypes | M03.FR.01 | [2.0.1](../conformance/csms/v201/manual/TC_M_18_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_18_CSMS.toml) |
| `TC_M_19_CSMS` | Retrieve certificates from Charging Station - No matching certificate found | M03.FR.01, M03.FR.02 | [2.0.1](../conformance/csms/v201/manual/TC_M_19_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_19_CSMS.toml) |
| `TC_M_20_CSMS` | Delete a certificate from a Charging Station - Success | M04.FR.01, M04.FR.07 | [2.0.1](../conformance/csms/v201/manual/TC_M_20_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_20_CSMS.toml) |
| `TC_M_21_CSMS` | Delete a certificate from a Charging Station - Failed | M04.FR.01, M04.FR.07 | [2.0.1](../conformance/csms/v201/manual/TC_M_21_CSMS.toml), [2.1](../conformance/csms/v21/manual/TC_M_21_CSMS.toml) |
| `TC_M_24_CSMS` | Get Charging Station Certificate status - Success | M06.FR.01, M06.FR.02, M06.FR.03, M06.FR.08, M06.FR.09 | Not checked: The check needs an OCSP response for the test certificate and verification of that response. |
| `TC_M_26_CSMS` | Certificate Installation EV - Success | M01.FR.01 | Not checked: The check needs an ISO 15118 EV that can encode and validate the EXI certificate exchange. |
| `TC_M_28_CSMS` | Certificate Update EV - Success | M02.FR.01 | Not checked: The check needs an ISO 15118 EV that can encode and validate the EXI certificate exchange. |
| `TC_M_100_CSMS` (2.1 only) | Certificate Installation EV - ISO 15118-20 - Success | M01.FR.02, M01.FR.05 | Not checked: The check needs an ISO 15118 EV that can encode and validate the EXI certificate exchange. |
| `TC_M_101_CSMS` (2.1 only) | Install CA certificate - OEMRootCertificate | M05.FR.01 | [2.1](../conformance/csms/v21/manual/TC_M_101_CSMS.toml) |

## N Diagnostics

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_N_01_CSMS` | Get Monitoring Report - with monitoringCriteria | N02.FR.05, N02.FR.10 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_02_CSMS` | Get Monitoring Report - with component/variable | N02.FR.05, N02.FR.10 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_03_CSMS` | Get Monitoring Report - with component criteria and component/variable | N02.FR.05, N02.FR.10 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_05_CSMS` | Set Monitoring Base - success | N03.FR.03, N03.FR.04, N03.FR.05 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_08_CSMS` | Set Variable Monitoring - One SetMonitoringData element | N04.FR.01, N04.FR.02, N04.FR.17 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_09_CSMS` | Set Variable Monitoring - Multiple elements on different component and variable | N04.FR.01, N04.FR.02, N04.FR.17 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_16_CSMS` | Set Monitoring Level - Success | N05.FR.01 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_17_CSMS` | Set Monitoring Level - Out of range | N05.FR.02 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_18_CSMS` | Clear Monitoring - Too many elements | N06.FR.04 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_21_CSMS` | Alert Event - HardWiredMonitor | N07.FR.03 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_24_CSMS` | Set Variable Monitoring - Periodic event | N08.FR.02 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_25_CSMS` | Retrieve Log Information - Diagnostics Log - Success | use case N01 | Not checked: The station does not implement GetLog. |
| `TC_N_27_CSMS` | Get Customer Information - Accepted + data | N09.FR.01, N09.FR.04 | Not checked: The station does not implement CustomerInformation. |
| `TC_N_28_CSMS` | Get Customer Information - Accepted + no data | N09.FR.01, N09.FR.04 | Not checked: The station does not implement CustomerInformation. |
| `TC_N_29_CSMS` | Get Customer Information - Not Accepted | N09.FR.01, N09.FR.04 | Not checked: The station does not implement CustomerInformation. |
| `TC_N_30_CSMS` | Clear Customer Information - Clear and report + data | N10.FR.08 | Not checked: The station does not implement CustomerInformation. |
| `TC_N_31_CSMS` | Clear Customer Information - Clear and report + no data | N10.FR.08 | Not checked: The station does not implement CustomerInformation. |
| `TC_N_32_CSMS` | Clear Customer Information - Clear and no report | N10.FR.08 | Not checked: The station does not implement CustomerInformation. |
| `TC_N_34_CSMS` | Retrieve Log Information - Rejected | use case N01 | Not checked: The station does not implement GetLog. |
| `TC_N_35_CSMS` | Retrieve Log Information - Security Log - Success | use case N01 | Not checked: The station does not implement GetLog. |
| `TC_N_36_CSMS` | Retrieve Log Information - Second Request | use case N01 | Not checked: The station does not implement GetLog. |
| `TC_N_44_CSMS` | Clear Monitoring - Rejected | use case N06 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_46_CSMS` | Clear Customer Information - Update Local Authorization List | N10.FR.02, N10.FR.08, D01.FR.01, D01.FR.06, D01.FR.18 | Not checked: The station does not implement CustomerInformation. |
| `TC_N_47_CSMS` | Get Monitoring report - Report all | use case N02 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_48_CSMS` | Alert Event - Variable monitoring on write only | use case N07 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_49_CSMS` | Alert Event - LowerThreshold/UpperThreshold cleared after reboot | use case N07 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_50_CSMS` | Alert Event - Periodic Triggered | use case N07 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_60_CSMS` | Get Monitoring Report - with component criteria and list of components/variables | N02.FR.05, N02.FR.10 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_62_CSMS` | Clear Customer Information - Clear and report - customerIdentifier | N10.FR.08 | Not checked: The station does not implement CustomerInformation. |
| `TC_N_63_CSMS` | Clear Customer Information - Clear and report - customerCertificate | N10.FR.08 | Not checked: The station does not implement CustomerInformation. |
| `TC_N_100_CSMS` (2.1 only) | Retrieve Log Information - DataCollectorLog - Success | use case N01 | Not checked: The station does not implement GetLog. |
| `TC_N_102_CSMS` (2.1 only) | Retrieve Log Information - Authentication - HTTP | N01.FR.26, N01.FR.27, N01.FR.28 | Not checked: The station does not implement GetLog. |
| `TC_N_103_CSMS` (2.1 only) | Retrieve Log Information - Authentication - HTTPS | N01.FR.26, N01.FR.27, N01.FR.28 | Not checked: The station does not implement GetLog. |
| `TC_N_104_CSMS` (2.1 only) | Get Monitoring report - TargetDeltaMonitoring | use case N02 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_105_CSMS` (2.1 only) | Set Variable Monitoring - Set Frequent Periodic Variable Monitoring - Periodic | N11.FR.06, N11.FR.08, N14.FR.01, N15.FR.02 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |
| `TC_N_107_CSMS` (2.1 only) | Set Variable Monitoring - Get Periodic Event Streams - Goodflow | N12.FR.01 | Not checked: The station does not implement monitoring (SetVariableMonitoring, GetMonitoringReport, SetMonitoringBase, SetMonitoringLevel, ClearVariableMonitoring). |

## O Display message

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_O_01_CSMS` | Set Display Message - Success | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_02_CSMS` | Get all Display Messages - Success | use case O03 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_03_CSMS` | Get all Display Messages - No DisplayMessages configured | use case O03 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_04_CSMS` | Clear Display Message - Success | use case O05 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_05_CSMS` | Clear Display Message - Unknown Key | use case O05 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_06_CSMS` | Set Display Message - Specific transaction - Success | use case O02 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_07_CSMS` | Get a Specific Display Message - Id | use case O04 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_08_CSMS` | Get a Specific Display Message - Priority | use case O04 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_09_CSMS` | Get a Specific Display Message - State | use case O04 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_10_CSMS` | Set Display Message - Specific transaction - UnknownTransaction | use case O02 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_11_CSMS` | Get a Specific Display Message - Unknown parameters | use case O04 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_12_CSMS` | Set Display Message - Replace DisplayMessage | use case O06 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_13_CSMS` | Set Display Message - Display message at StartTime | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_14_CSMS` | Set Display Message - Remove message after EndTime | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_17_CSMS` | Set Display Message - NotSupportedPriority | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_18_CSMS` | Set Display Message - NotSupportedState | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_19_CSMS` | Set Display Message - NotSupportedMessageFormat | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_25_CSMS` | Set Display Message - Send Specific state | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_26_CSMS` | Set Display Message - Rejected | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_27_CSMS` | Set Display Message - Specific transaction - Display message at StartTime | use case O02 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_28_CSMS` | Set Display Message - Specific transaction - Remove message after EndTime | use case O02 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_100_CSMS` (2.1 only) | Set Display Message - unsupported language | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |
| `TC_O_101_CSMS` (2.1 only) | Set DisplayMessage - Language preference of the EV Driver | use case O01 | Not checked: The station does not implement display messages (SetDisplayMessage, GetDisplayMessages, ClearDisplayMessage). |

## P Data transfer

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_P_02_CSMS` | Data Transfer to the CSMS - Rejected / Unknown VendorId / Unknown MessageId | P02.FR.06, P02.FR.07 | [2.0.1](../conformance/csms/v201/TC_P_02_CSMS.toml), [2.1](../conformance/csms/v21/TC_P_02_CSMS.toml) |
| `TC_P_03_CSMS` | CustomData - Receive custom data | none named | [2.0.1](../conformance/csms/v201/TC_P_03_CSMS.toml), [2.1](../conformance/csms/v21/TC_P_03_CSMS.toml) |

## Q Bidirectional power transfer

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_Q_102_CSMS` (2.1 only) | V2X Authorisation - ISO15118-20 - Charging only (V2X control) before starting V2X - Allowed Energy Transfer modes omitted | Q01.FR.08 | Not checked yet |
| `TC_Q_103_CSMS` (2.1 only) | V2X Authorisation - ISO15118-20 - Charging needs rejected | Q01.FR.04 | Not checked yet |
| `TC_Q_107_CSMS` (2.1 only) | V2X Authorisation - ISO15118-20 - Charging only (V2X control) before starting V2X | Q02.FR.01, Q02.FR.02, Q02.FR.05 | Not checked yet |
| `TC_Q_108_CSMS` (2.1 only) | V2X Authorisation - ISO15118-20 - Central V2X control with charging schedule | Q03.FR.01, Q03.FR.02 | Not checked yet |
| `TC_Q_109_CSMS` (2.1 only) | Central V2X control with dynamic CSMS setpoint - push | K28.FR.01, K28.FR.02 | Not checked yet |
| `TC_Q_110_CSMS` (2.1 only) | Central V2X control with dynamic CSMS setpoint - pull | K28.FR.01, K28.FR.02, K28.FR.07, K28.FR.12 | Not checked yet |
| `TC_Q_111_CSMS` (2.1 only) | External V2X control - with a charging profile from CSMS - setpoint | use case Q05 | Not checked yet |
| `TC_Q_112_CSMS` (2.1 only) | External V2X control - with a charging profile from CSMS - limit | use case Q05 | Not checked yet |
| `TC_Q_117_CSMS` (2.1 only) | Frequency Support - Central V2X control - push | K28.FR.01, K28.FR.02 | Not checked yet |
| `TC_Q_120_CSMS` (2.1 only) | Frequency Support - Local V2X control - AFRR support | Q08.FR.01, Q08.FR.02, Q08.FR.05, Q08.FR.12 | Not checked yet |
| `TC_Q_121_CSMS` (2.1 only) | Frequency Support - Local V2X control | Q08.FR.01, Q08.FR.02, Q08.FR.05 | Not checked yet |
| `TC_Q_124_CSMS` (2.1 only) | Local V2X control for load balancing - good flow | use case Q09 | Not checked yet |
| `TC_Q_125_CSMS` (2.1 only) | Idle operationMode - Idle, minimizing energy consumption - Idle with EvseSleep | Q10.FR.01 | Not checked yet |

## R DER control

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_R_107_CSMS` (2.1 only) | Configure DER control settings at CS | R04.FR.12, R04.FR.14 | Not checked yet |
| `TC_R_108_CSMS` (2.1 only) | Charging station reporting a DER event | use case R05 | Not checked yet |

## S Battery swapping

| Test case | Title | Requirements | Check |
| --- | --- | --- | --- |
| `TC_S_102_CSMS` (2.1 only) | Battery Swap - Remote Start - not enough batteries | use case S01 | Not checked yet |
| `TC_S_103_CSMS` (2.1 only) | Battery Swap - Remote Start - enough batteries available | use case S02, S03, S04 | Not checked yet |
