//! Single integration-test binary for the crate: one link step instead of one per file.
//! Add a test file as `tests/it/<name>.rs` and declare it here.

mod automation_sessions;
mod engine;
mod observe;
mod offline;
mod probe_close;
mod protocols;
mod redaction;
mod registration_gate;
mod relay;
mod security;
mod signing;
mod state;
mod v201_engine;
mod v201_support;
mod v21_engine;
mod v21_frames;
