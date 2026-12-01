//! Protocol-neutral certificate handling shared by the OCPP 1.6 station (Security Whitepaper)
//! and the OCPP 2.x station (blocks A and M of the 2.x specification).
//!
//! Nothing here sends a message or touches a file; each station maps the results to its own
//! message types and event names.
//!
//! * [`x509`]: parsing PEM chains, `CertificateHashData` (the OCSP `CertID` fields), the OCSP
//!   responder URL, key and CSR generation and the check of a `CertificateSigned` chain.
//! * [`root_store`]: the installed root certificates of any set of kinds, with the
//!   `AdditionalRootCertificateCheck` rotation and its fallback root.
//! * [`sign_series`]: the `SignCertificate` back-off (`CertSigningWaitMinimum`,
//!   `CertSigningRepeatTimes`).
//! * [`failure`]: what a failed connection attempt says about the certificates in use.
//! * [`rotation`]: the old/new client certificate alternation and the fallback root toggle.
//!
//! Certificate parsing and key generation are available on native targets only; the browser
//! build (`wasm32`) has stubs that refuse.

pub mod failure;
pub mod root_store;
pub mod rotation;
pub mod sign_series;
pub mod x509;
