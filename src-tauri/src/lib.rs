//! Code shared by the desktop app and `ziti-desktop-helper`, and the sequences
//! of the app that the tests run against a fake daemon. It has no dependency
//! on Tauri, so the helper stays small.

pub mod atomic_file;
pub mod daemon;
pub mod dns;
pub mod identities;
pub mod ipc;
pub mod login;
pub mod login_flow;
pub mod login_gate;
pub mod pause;
pub mod problem_log;
#[cfg(target_os = "linux")]
pub mod socket_access;
