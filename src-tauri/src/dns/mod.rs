//! Name resolution on Linux with systemd-resolved.
//!
//! `ziti-edge-tunnel` registers its DNS server on the tunnel interface without
//! any domains. systemd-resolved then sends each query to that server and to
//! the DNS server of the network, and uses the first answer. Once the network
//! was faster, its answer stays in the cache and wins until it expires. The
//! tunnel has only IPv4 addresses, so an IPv6 address of the network (public or
//! NAT64) even wins next to an answer of the tunnel. The connection then leaves
//! outside the tunnel.
//!
//! `ziti-desktop-helper` sets the names of the services as routing domains of
//! the tunnel interface, so only the tunnel is asked for them. A routing domain
//! also takes the names below it, which the tunnel refuses when no service has
//! them. `forward` hands those to the DNS server of the network. The app checks
//! the result and tells the user about names that still bypass the tunnel.

pub mod check;
#[cfg(target_os = "linux")]
pub mod forward;
pub mod names;
#[cfg(target_os = "linux")]
pub mod resolved;
