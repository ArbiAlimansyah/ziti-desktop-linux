//! Code shared by the desktop app and `ziti-desktop-helper`. It has no
//! dependency on Tauri, so the helper stays small.

pub mod daemon;
pub mod dns;
pub mod ipc;
#[cfg(target_os = "linux")]
pub mod socket_access;
