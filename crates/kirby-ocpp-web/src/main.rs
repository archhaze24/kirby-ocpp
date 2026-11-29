//! Web UI of `kirby-ocpp`: a client-side rendered Leptos app that talks to the `/v1` HTTP API of
//! the listener that served it.

mod api;
mod app;
mod fleet;
mod log;
mod route;
mod station;
mod steps;
mod store;
mod tree;
mod ui;
mod util;

fn main() {
    leptos::mount::mount_to_body(app::App);
}
