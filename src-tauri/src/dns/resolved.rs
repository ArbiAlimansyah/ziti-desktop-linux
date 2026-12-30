//! D-Bus client of systemd-resolved (`org.freedesktop.resolve1`).

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::path::Path;
use std::time::Duration;

use zbus::blocking::{connection::Builder, Connection};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::forward::Route;
use super::names::Domain;

const SERVICE: &str = "org.freedesktop.resolve1";
const PATH: &str = "/org/freedesktop/resolve1";
const MANAGER: &str = "org.freedesktop.resolve1.Manager";

/// An address of systemd-resolved: interface, address family, bytes.
type RawAddress = (i32, i32, Vec<u8>);

/// Address family codes of Linux, as systemd-resolved reports them.
const AF_UNSPEC: i32 = 0;
const AF_INET: i32 = 2;
const AF_INET6: i32 = 10;

/// Longest wait for one call. A lookup in a network without an answer would
/// otherwise block for up to two minutes.
const TIMEOUT: Duration = Duration::from_secs(8);

pub struct Resolved {
    conn: Connection,
}

impl Resolved {
    /// Connect to the system bus. Fails without a bus; a system without
    /// systemd-resolved fails at the first call.
    pub fn connect() -> zbus::Result<Self> {
        let conn = Builder::system()?.method_timeout(TIMEOUT).build()?;
        Ok(Self { conn })
    }

    /// Return true while systemd-resolved runs. Any other call would start it,
    /// also when an administrator has just stopped it.
    pub fn is_running(&self) -> zbus::Result<bool> {
        self.conn
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &(SERVICE,),
            )?
            .body()
            .deserialize()
    }

    fn property<T>(&self, name: &str) -> zbus::Result<T>
    where
        T: TryFrom<OwnedValue>,
        T::Error: Into<zbus::Error>,
    {
        self.property_of(PATH, MANAGER, name)
    }

    fn property_of<T>(&self, path: &str, interface: &str, name: &str) -> zbus::Result<T>
    where
        T: TryFrom<OwnedValue>,
        T::Error: Into<zbus::Error>,
    {
        // `Get` is called directly: a proxy would cache the value, and
        // systemd-resolved sends no change signal for these properties.
        let reply = self.conn.call_method(
            Some(SERVICE),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(interface, name),
        )?;
        let value: OwnedValue = reply.body().deserialize()?;
        T::try_from(value).map_err(Into::into)
    }

    fn manager<B>(&self, method: &str, body: &B) -> zbus::Result<zbus::Message>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.conn
            .call_method(Some(SERVICE), PATH, Some(MANAGER), method, body)
    }

    /// Return the tunnel interface that has `server` as DNS server.
    pub fn link_of(&self, server: IpAddr) -> zbus::Result<Option<i32>> {
        let servers: Vec<RawAddress> = self.property("DNS")?;
        Ok(tunnel_link(&servers, server, is_tun))
    }

    /// Return the DNS servers of the system except those of the interface
    /// `tunnel`, with the names each of them is asked for. Left out are the
    /// stub listeners of systemd-resolved and `tunnel_server` on any other
    /// interface, which would both ask the tunnel again, and the port `own` of
    /// the forwarder.
    pub fn other_routes(
        &self,
        tunnel: i32,
        tunnel_server: IpAddr,
        own: u16,
    ) -> zbus::Result<Vec<Route>> {
        let servers: Vec<(i32, i32, Vec<u8>, u16, String)> = self.property("DNSEx")?;
        let mut routes: BTreeMap<i32, Route> = BTreeMap::new();
        for (link, family, bytes, port, _) in servers {
            let Some(ip) = address(family, &bytes).filter(|_| link != tunnel) else {
                continue;
            };
            let address = server(ip, port, link);
            let is_stub = ip == Ipv4Addr::new(127, 0, 0, 53) || ip == Ipv4Addr::new(127, 0, 0, 54);
            let is_own = ip.is_loopback() && address.port() == own;
            let route = routes.entry(link).or_default();
            if !is_stub && !is_own && ip != tunnel_server {
                route.servers.push(address);
            }
        }
        for (link, (name, _)) in self.domains()? {
            if let Some(route) = routes.get_mut(&link) {
                route
                    .domains
                    .push(if name == "." { String::new() } else { name });
            }
        }
        for (link, route) in &mut routes {
            let (is_default, encrypted) = self.link_settings(*link);
            route.is_default = is_default;
            if encrypted {
                // The forwarder speaks clear text only.
                route.servers.clear();
            }
        }
        Ok(routes.into_values().collect())
    }

    /// Return whether names without a domain go to the servers of `link`, and
    /// whether these must be asked with encryption. Link 0 stands for the
    /// global servers.
    fn link_settings(&self, link: i32) -> (bool, bool) {
        const LINK: &str = "org.freedesktop.resolve1.Link";
        let encrypted = |value: zbus::Result<String>| value.is_ok_and(|v| v == "yes");
        if link == 0 {
            return (true, encrypted(self.property("DNSOverTLS")));
        }
        let path = || -> zbus::Result<OwnedObjectPath> {
            self.manager("GetLink", &(link,))?.body().deserialize()
        };
        let Ok(path) = path() else {
            return (false, false);
        };
        let is_default = self.property_of(&path, LINK, "DefaultRoute");
        (
            is_default.unwrap_or(false),
            encrypted(self.property_of(&path, LINK, "DNSOverTLS")),
        )
    }

    /// Set whether the servers of `link` are also asked for names that no
    /// interface claims.
    pub fn set_default_route(&self, link: i32, on: bool) -> zbus::Result<()> {
        self.manager("SetLinkDefaultRoute", &(link, on)).map(drop)
    }

    /// Return the domains of all interfaces.
    pub fn domains(&self) -> zbus::Result<Vec<(i32, Domain)>> {
        let list: Vec<(i32, String, bool)> = self.property("Domains")?;
        Ok(list
            .into_iter()
            .map(|(link, name, route_only)| (link, (name, route_only)))
            .collect())
    }

    /// Replace the domains of one interface.
    pub fn set_domains(&self, link: i32, domains: &[Domain]) -> zbus::Result<()> {
        self.manager("SetLinkDomains", &(link, domains)).map(drop)
    }

    /// Drop all cached answers.
    pub fn flush(&self) -> zbus::Result<()> {
        self.manager("FlushCaches", &()).map(drop)
    }

    /// Return true when a systemd unit runs, `None` when it does not exist.
    pub fn unit_active(&self, unit: &str) -> Option<bool> {
        const SYSTEMD: &str = "org.freedesktop.systemd1";
        let reply = self
            .conn
            .call_method(
                Some(SYSTEMD),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "LoadUnit",
                &(unit,),
            )
            .ok()?;
        let path: OwnedObjectPath = reply.body().deserialize().ok()?;
        let text = |name: &str| {
            let reply = self
                .conn
                .call_method(
                    Some(SYSTEMD),
                    &path,
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &("org.freedesktop.systemd1.Unit", name),
                )
                .ok()?;
            let value: OwnedValue = reply.body().deserialize().ok()?;
            String::try_from(value).ok()
        };
        (text("LoadState")? == "loaded").then_some(())?;
        Some(text("ActiveState")? == "active")
    }

    /// Resolve `name` the way programs do, for IPv4 and IPv6, and return each
    /// address with the interface that supplied it.
    pub fn resolve(&self, name: &str) -> zbus::Result<Vec<(i32, IpAddr)>> {
        let reply = self.manager("ResolveHostname", &(0i32, name, AF_UNSPEC, 0u64))?;
        let (addresses, _, _): (Vec<RawAddress>, String, u64) = reply.body().deserialize()?;
        Ok(addresses
            .into_iter()
            .filter_map(|(link, family, bytes)| Some((link, address(family, &bytes)?)))
            .collect())
    }
}

/// Pick the interface of the tunnel among the ones with the DNS server
/// `server`. The address of the server is the same on most computers, so a
/// Wi-Fi network can hand it out as well. The names of the services must never
/// go to such an interface, and systemd-resolved lists them in no fixed order.
fn tunnel_link(
    servers: &[RawAddress],
    server: IpAddr,
    is_tun: impl Fn(i32) -> bool,
) -> Option<i32> {
    servers
        .iter()
        .filter(|(link, family, bytes)| *link > 0 && address(*family, bytes) == Some(server))
        .map(|(link, ..)| *link)
        .filter(|link| is_tun(*link))
        .min()
}

/// Return true for an interface that a program made, such as a tunnel.
fn is_tun(link: i32) -> bool {
    Path::new("/sys/class/net")
        .join(link_name(link))
        .join("tun_flags")
        .exists()
}

/// Socket address of a DNS server. A link-local one is reached only through its
/// interface.
fn server(ip: IpAddr, port: u16, link: i32) -> SocketAddr {
    let port = if port == 0 { 53 } else { port };
    match ip {
        IpAddr::V6(v6) if v6.is_unicast_link_local() => {
            SocketAddrV6::new(v6, port, 0, link.unsigned_abs()).into()
        }
        ip => SocketAddr::new(ip, port),
    }
}

/// Decode an address of systemd-resolved.
fn address(family: i32, bytes: &[u8]) -> Option<IpAddr> {
    match family {
        AF_INET => <[u8; 4]>::try_from(bytes)
            .ok()
            .map(|b| Ipv4Addr::from(b).into()),
        AF_INET6 => <[u8; 16]>::try_from(bytes)
            .ok()
            .map(|b| Ipv6Addr::from(b).into()),
        _ => None,
    }
}

/// Return the name of an interface from sysfs, or its number as text.
pub fn link_name(link: i32) -> String {
    std::fs::read_dir("/sys/class/net")
        .into_iter()
        .flatten()
        .flatten()
        .find(|entry| {
            std::fs::read_to_string(entry.path().join("ifindex"))
                .is_ok_and(|text| text.trim().parse() == Ok(link))
        })
        .and_then(|entry| entry.file_name().into_string().ok())
        .unwrap_or_else(|| format!("interface {link}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_both_address_families() {
        assert_eq!(
            address(AF_INET, &[100, 64, 0, 2]),
            Some("100.64.0.2".parse().unwrap())
        );
        let nat64: Ipv6Addr = "64:ff9b::cb00:710a".parse().unwrap();
        assert_eq!(address(AF_INET6, &nat64.octets()), Some(nat64.into()));
    }

    #[test]
    fn refuses_wrong_lengths_and_families() {
        assert_eq!(address(AF_INET, &[1, 2, 3]), None);
        assert_eq!(address(AF_INET6, &[0; 4]), None);
        assert_eq!(address(1, &[1, 2, 3, 4]), None);
    }

    #[test]
    fn only_a_tunnel_interface_counts_as_the_tunnel() {
        let server = |link: i32, last: u8| (link, AF_INET, vec![100, 64, 0, last]);
        let address = "100.64.0.2".parse().unwrap();
        // A Wi-Fi network hands out the DNS address of the tunnel.
        let servers = [server(3, 2), server(5, 9), server(4, 2)];
        assert_eq!(tunnel_link(&servers, address, |link| link > 3), Some(4));
        assert_eq!(tunnel_link(&servers, address, |_| false), None);
        assert!(!is_tun(1));
    }

    #[test]
    fn servers_carry_their_port_and_interface() {
        assert_eq!(
            server("fe80::1".parse().unwrap(), 0, 3),
            "[fe80::1%3]:53".parse().unwrap()
        );
        assert_eq!(
            server("127.0.0.1".parse().unwrap(), 5335, 0),
            "127.0.0.1:5335".parse().unwrap()
        );
    }

    #[test]
    fn an_unknown_interface_is_named_by_its_number() {
        assert_eq!(link_name(i32::MAX), format!("interface {}", i32::MAX));
        assert_eq!(link_name(1), "lo");
    }
}
