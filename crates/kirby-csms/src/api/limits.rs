//! CSMS command limits used by the API tests.

/// Most request-body bytes held by calls in flight, after their bodies have been received.
pub(super) const PAYLOAD_BUDGET: usize = crate::commands::PAYLOAD_BUDGET;
