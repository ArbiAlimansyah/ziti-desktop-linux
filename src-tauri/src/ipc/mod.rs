//! Access to the local `ziti-edge-tunnel` daemon.

pub mod client;
pub mod contact;
#[cfg(all(test, unix))]
mod e2e;
#[cfg(all(test, windows))]
mod e2e_windows;
pub mod events;
pub mod expiry;
#[cfg(all(test, unix))]
pub(crate) mod fake_daemon;
pub mod health;
pub mod model;
#[cfg(windows)]
mod pipe;
