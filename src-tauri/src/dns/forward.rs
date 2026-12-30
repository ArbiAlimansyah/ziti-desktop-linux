//! DNS server on the loopback interface for names below a routing domain that
//! no service has.
//!
//! The tunnel passes every query it does not answer itself to its upstream
//! server. With the server of the network as upstream, that would include
//! queries for the names of the services: the tunnel answers only A and AAAA
//! and passes on other types, such as the HTTPS record a browser asks for. The
//! reply could carry public addresses, or an NXDOMAIN that systemd-resolved
//! then applies to the name as a whole. This server answers such queries itself
//! and forwards the rest. It picks the servers per name the way
//! systemd-resolved does, so the names of another VPN go to that VPN.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use super::names::{covers, Wanted};

/// The tunnel reads at most this much of a reply.
const MAX_REPLY: usize = 1024;
/// Receive buffer; larger than any reply over UDP that programs ask for.
const MAX_PACKET: usize = 4096;
/// Queries in progress; more are dropped, and the client asks again.
const MAX_PENDING: usize = 64;
/// Longest wait for one server. systemd-resolved repeats a query after 5 s.
const TIMEOUT: Duration = Duration::from_millis(1500);
/// Most servers asked for one query.
const MAX_SERVERS: usize = 3;

const HEADER: usize = 12;
const NO_ERROR: u8 = 0;
const NAME_ERROR: u8 = 3;
const REFUSED: u8 = 5;

/// DNS servers of one interface, or the global ones of the system.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Route {
    /// Domains of the interface; an empty name stands for the root domain.
    pub domains: Vec<String>,
    /// Asked for names that no interface claims.
    pub is_default: bool,
    /// Empty when the servers must not be asked in clear text.
    pub servers: Vec<SocketAddr>,
}

/// Return the servers for `name`: those of the interfaces with the longest
/// matching domain, else those of the default interfaces.
fn servers_for(routes: &[Route], name: &str) -> Vec<SocketAddr> {
    let depth = |route: &Route| {
        route
            .domains
            .iter()
            .filter(|d| d.is_empty() || covers(d, name))
            .map(String::len)
            .max()
    };
    let best = routes.iter().filter_map(depth).max();
    routes
        .iter()
        .filter(|r| match best {
            Some(best) => depth(r) == Some(best),
            None => r.is_default,
        })
        .flat_map(|r| r.servers.iter().copied())
        .take(MAX_SERVERS)
        .collect()
}

#[derive(Default)]
struct Rules {
    names: Wanted,
    routes: Vec<Route>,
}

/// What to do with one query.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// Reply with the code and without records.
    Reply(u8),
    Ask(Vec<SocketAddr>),
    /// Like `Ask`, for a record of a service name that cannot lead a program
    /// around the tunnel, such as MX. The reply must hold nothing else.
    AskForType(Vec<SocketAddr>),
}

impl Rules {
    fn plan(&self, question: &Question) -> Plan {
        // A, CNAME, AAAA, SVCB, HTTPS and ANY can carry another address.
        let leads_to_address = matches!(question.kind, 1 | 5 | 28 | 64 | 65 | 255);
        let below_wildcard = self
            .names
            .wildcards
            .iter()
            .any(|w| covers(w, &question.name));
        let is_service = self.names.answers(&question.name);
        if below_wildcard || (is_service && leads_to_address) {
            return Plan::Reply(NO_ERROR);
        }
        let servers = servers_for(&self.routes, &question.name);
        match (servers.is_empty(), is_service) {
            (true, _) => Plan::Reply(REFUSED),
            (false, true) => Plan::AskForType(servers),
            (false, false) => Plan::Ask(servers),
        }
    }
}

/// Handle of the running server. The thread ends with the process.
pub struct Forwarder {
    pub port: u16,
    rules: Arc<RwLock<Rules>>,
}

impl Forwarder {
    pub fn start() -> std::io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = socket.local_addr()?.port();
        let rules = Arc::new(RwLock::new(Rules::default()));
        let shared = Arc::clone(&rules);
        std::thread::spawn(move || serve(socket, shared));
        Ok(Self { port, rules })
    }

    pub fn update(&self, names: &Wanted, routes: &[Route]) {
        let mut rules = self.rules.write().unwrap_or_else(|e| e.into_inner());
        rules.names.clone_from(names);
        rules.routes = routes.to_vec();
    }
}

fn serve(socket: UdpSocket, rules: Arc<RwLock<Rules>>) {
    let socket = Arc::new(socket);
    let pending = Arc::new(AtomicUsize::new(0));
    let mut buffer = [0; MAX_PACKET];
    loop {
        let Ok((len, client)) = socket.recv_from(&mut buffer) else {
            // For example a client that closed its port; nothing is lost.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        let query = &buffer[..len];
        let Some(question) = Question::read(query) else {
            continue;
        };
        let plan = rules
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .plan(&question);
        let (servers, one_type) = match plan {
            Plan::Reply(code) => {
                let _ = socket.send_to(&empty_reply(query, question.end, code), client);
                continue;
            }
            Plan::Ask(servers) => (servers, false),
            Plan::AskForType(servers) => (servers, true),
        };
        if pending.fetch_add(1, Ordering::AcqRel) >= MAX_PENDING {
            pending.fetch_sub(1, Ordering::AcqRel);
            continue;
        }
        let (query, socket, pending) = (query.to_vec(), socket.clone(), pending.clone());
        std::thread::spawn(move || {
            if let Some(reply) = ask_all(&servers, &query, question.end) {
                let reply = if one_type && !holds_only(&reply, question.end, question.kind) {
                    empty_reply(&query, question.end, NO_ERROR)
                } else {
                    reply
                };
                let _ = socket.send_to(&reply, client);
            }
            pending.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Question {
    /// Lower case, without the final dot.
    name: String,
    kind: u16,
    /// Offset behind the question.
    end: usize,
}

impl Question {
    /// Read the only question, or return `None` for anything but a plain query.
    fn read(packet: &[u8]) -> Option<Self> {
        let is_query = *packet.get(2)? & 0xf8 == 0;
        let one_question = packet.get(4..6)? == [0, 1];
        if !is_query || !one_question {
            return None;
        }
        let mut labels: Vec<String> = Vec::new();
        let mut pos = HEADER;
        loop {
            let len = usize::from(*packet.get(pos)?);
            pos += 1;
            if len == 0 {
                break;
            }
            // Longer values are compression pointers, which a question never has.
            if len > 63 {
                return None;
            }
            let label = packet.get(pos..pos + len)?;
            labels.push(String::from_utf8_lossy(label).to_ascii_lowercase());
            pos += len;
        }
        let end = pos + 4; // type and class
        let kind = u16::from_be_bytes(packet.get(pos..end)?[..2].try_into().ok()?);
        Some(Self {
            name: labels.join("."),
            kind,
            end,
        })
    }
}

/// Build a reply without records to `query`, whose question ends at `end`.
fn empty_reply(query: &[u8], end: usize, code: u8) -> Vec<u8> {
    let mut reply = query[..end].to_vec();
    reply[2] = 0x80 | (query[2] & 0x01); // response, recursion desired as asked
    reply[3] = 0x80 | code; // recursion available
    reply[6..HEADER].fill(0);
    if query[10..HEADER] != [0, 0] {
        // The query has an OPT record (EDNS). Without one in the reply,
        // systemd-resolved stops using EDNS with the tunnel.
        reply[11] = 1;
        let [high, low] = (MAX_REPLY as u16).to_be_bytes();
        reply.extend([0, 0, 41, high, low, 0, 0, 0, 0, 0, 0]);
    }
    reply
}

/// Return true for a successful `reply` whose answers all have the type `kind`.
fn holds_only(reply: &[u8], end: usize, kind: u16) -> bool {
    let walk = || -> Option<bool> {
        let answers = u16::from_be_bytes(reply.get(6..8)?.try_into().ok()?);
        let mut pos = end;
        for _ in 0..answers {
            loop {
                let len = usize::from(*reply.get(pos)?);
                pos += 1;
                match len {
                    0 => break,
                    1..=63 => pos += len,
                    // A pointer has two bytes and ends the name.
                    _ => {
                        pos += 1;
                        break;
                    }
                }
            }
            if reply.get(pos..pos + 2)? != kind.to_be_bytes() {
                return Some(false);
            }
            let len = u16::from_be_bytes(reply.get(pos + 8..pos + 10)?.try_into().ok()?);
            pos += 10 + usize::from(len);
        }
        Some(pos <= reply.len())
    };
    code_of(reply) == NO_ERROR && walk() == Some(true)
}

fn code_of(reply: &[u8]) -> u8 {
    reply[3] & 0x0f
}

/// Ask one server after the other. An error of the last one is a reply too:
/// without it, programs would wait for their timeout.
fn ask_all(servers: &[SocketAddr], query: &[u8], end: usize) -> Option<Vec<u8>> {
    let mut failure = None;
    for server in servers {
        match ask(*server, query, end) {
            Some(reply) if matches!(code_of(&reply), NO_ERROR | NAME_ERROR) => return Some(reply),
            Some(reply) => failure = Some(reply),
            None => {}
        }
    }
    failure
}

/// Send `query` to one server and return its reply.
fn ask(server: SocketAddr, query: &[u8], end: usize) -> Option<Vec<u8>> {
    let local: SocketAddr = match server {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = UdpSocket::bind(local).ok()?;
    // A connected socket takes replies of this server only.
    socket.connect(server).ok()?;
    socket.set_read_timeout(Some(TIMEOUT)).ok()?;
    socket.send(query).ok()?;
    let mut buffer = [0; MAX_PACKET];
    let len = socket.recv(&mut buffer).ok()?;
    let reply = &buffer[..len];
    let same_id = reply.get(..2)? == &query[..2];
    let same_question = reply
        .get(HEADER..end)?
        .eq_ignore_ascii_case(&query[HEADER..end]);
    (same_id && same_question).then(|| {
        if len <= MAX_REPLY {
            return reply.to_vec();
        }
        let mut short = empty_reply(query, end, NO_ERROR);
        short[2] |= 0x02; // truncated
        short
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u16 = 1;
    const MX: u16 = 15;
    const HTTPS: u16 = 65;

    fn query(name: &str, kind: u16) -> Vec<u8> {
        let mut packet = vec![0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            packet.push(label.len() as u8);
            packet.extend(label.as_bytes());
        }
        packet.push(0);
        packet.extend(kind.to_be_bytes());
        packet.extend([0, 1]);
        packet
    }

    /// Add one answer of type `kind` for the name of the question.
    fn with_answer(mut packet: Vec<u8>, kind: u16) -> Vec<u8> {
        packet[7] += 1;
        packet.extend([0xc0, HEADER as u8]);
        packet.extend(kind.to_be_bytes());
        packet.extend([0, 1, 0, 0, 0, 60, 0, 4, 203, 0, 113, 10]);
        packet
    }

    /// A DNS server that counts queries and sends them back as replies with
    /// the given response code and, when given, one answer of a type.
    fn server(code: u8, answer: Option<u16>) -> (SocketAddr, Arc<AtomicUsize>) {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = socket.local_addr().unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let count = seen.clone();
        std::thread::spawn(move || {
            let mut buffer = [0; MAX_PACKET];
            while let Ok((len, client)) = socket.recv_from(&mut buffer) {
                count.fetch_add(1, Ordering::SeqCst);
                let mut reply = buffer[..len].to_vec();
                reply[2] |= 0x80;
                reply[3] = code;
                if let Some(kind) = answer {
                    reply = with_answer(reply, kind);
                }
                let _ = socket.send_to(&reply, client);
            }
        });
        (address, seen)
    }

    fn send(forwarder: &Forwarder, packet: &[u8]) -> Option<Vec<u8>> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        socket
            .send_to(packet, ("127.0.0.1", forwarder.port))
            .unwrap();
        let mut buffer = [0; MAX_PACKET];
        let len = socket.recv(&mut buffer).ok()?;
        Some(buffer[..len].to_vec())
    }

    fn names() -> Wanted {
        Wanted {
            wildcards: vec!["stg.corp.test".into()],
            exact: vec!["news.corp.test".into()],
            left_out: Vec::new(),
        }
    }

    fn network(servers: &[SocketAddr]) -> Route {
        Route {
            domains: Vec::new(),
            is_default: true,
            servers: servers.to_vec(),
        }
    }

    fn forwarder(routes: &[Route]) -> Forwarder {
        let forwarder = Forwarder::start().unwrap();
        forwarder.update(&names(), routes);
        forwarder
    }

    #[test]
    fn reads_the_question() {
        let packet = query("WWW.Corp.Test", HTTPS);
        assert_eq!(
            Question::read(&packet),
            Some(Question {
                name: "www.corp.test".into(),
                kind: HTTPS,
                end: packet.len()
            })
        );
    }

    #[test]
    fn refuses_replies_and_broken_packets() {
        let mut reply = query("a.test", A);
        reply[2] |= 0x80;
        assert_eq!(Question::read(&reply), None);
        let whole = query("a.test", A);
        for len in 0..whole.len() {
            assert_eq!(Question::read(&whole[..len]), None, "{len} bytes");
        }
        let mut pointer = query("a.test", A);
        pointer[HEADER] = 0xc0;
        assert_eq!(Question::read(&pointer), None);
    }

    #[test]
    fn addresses_of_services_never_come_from_the_network() {
        let (address, seen) = server(NO_ERROR, Some(HTTPS));
        let forwarder = forwarder(&[network(&[address])]);
        let asked = [
            ("news.corp.test", HTTPS),
            ("NEWS.corp.test", A),
            ("db.stg.corp.test", MX),
        ];
        for (name, kind) in asked {
            let reply = send(&forwarder, &query(name, kind)).unwrap();
            assert_eq!(&reply[..2], &[0x12, 0x34]);
            assert_eq!(reply[2] & 0x80, 0x80);
            assert_eq!(code_of(&reply), NO_ERROR, "{name}");
            assert_eq!(&reply[6..8], &[0, 0], "no answer for {name}");
        }
        assert_eq!(seen.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn mail_records_of_a_service_name_stay_visible() {
        let (address, _) = server(NO_ERROR, Some(MX));
        let reply = send(
            &forwarder(&[network(&[address])]),
            &query("news.corp.test", MX),
        );
        assert_eq!(&reply.unwrap()[6..8], &[0, 1]);
    }

    #[test]
    fn other_records_and_errors_for_a_service_name_become_no_data() {
        for (code, answer) in [(NO_ERROR, Some(5)), (NAME_ERROR, None)] {
            let (address, _) = server(code, answer);
            let reply = send(
                &forwarder(&[network(&[address])]),
                &query("news.corp.test", MX),
            )
            .unwrap();
            assert_eq!(code_of(&reply), NO_ERROR);
            assert_eq!(&reply[6..8], &[0, 0]);
        }
    }

    #[test]
    fn names_below_an_exact_name_are_forwarded() {
        let (address, seen) = server(NO_ERROR, None);
        let packet = query("www.news.corp.test", A);
        let reply = send(&forwarder(&[network(&[address])]), &packet).unwrap();
        assert_eq!(&reply[HEADER..], &packet[HEADER..]);
        assert_eq!(seen.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_next_server_is_asked_after_a_failure() {
        let (broken, _) = server(2, None);
        let (working, seen) = server(NAME_ERROR, None);
        let forwarder = forwarder(&[network(&[broken, working])]);
        let reply = send(&forwarder, &query("www.news.corp.test", A)).unwrap();
        assert_eq!(code_of(&reply), NAME_ERROR, "NXDOMAIN is an answer");
        assert_eq!(seen.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_error_of_all_servers_is_passed_on() {
        let (broken, _) = server(2, None);
        let forwarder = forwarder(&[network(&[broken])]);
        let reply = send(&forwarder, &query("www.news.corp.test", A)).unwrap();
        assert_eq!(code_of(&reply), 2);
    }

    #[test]
    fn without_a_server_the_query_is_refused() {
        let reply = send(&forwarder(&[]), &query("www.news.corp.test", A)).unwrap();
        assert_eq!(code_of(&reply), REFUSED);
    }

    #[test]
    fn replies_keep_edns() {
        let mut packet = query("news.corp.test", HTTPS);
        let end = packet.len();
        assert_eq!(empty_reply(&packet, end, NO_ERROR).len(), end);
        packet[11] = 1;
        packet.extend([0, 0, 41, 0x10, 0, 0, 0, 0, 0, 0, 0]);
        let reply = empty_reply(&packet, end, NO_ERROR);
        assert_eq!(&reply[10..12], &[0, 1]);
        assert_eq!(&reply[end..], &[0, 0, 41, 4, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn only_complete_answers_of_the_type_pass() {
        let packet = query("news.corp.test", MX);
        let end = packet.len();
        let good = with_answer(packet.clone(), MX);
        assert!(holds_only(&good, end, MX));
        assert!(!holds_only(&good, end, A));
        assert!(!holds_only(&good[..good.len() - 1], end, MX));
        assert!(!holds_only(&with_answer(good, 5), end, MX));
        assert!(holds_only(&packet, end, MX), "no answers at all");
    }

    #[test]
    fn servers_follow_the_longest_domain() {
        let [wifi, vpn, office] = [1, 2, 3].map(|n| SocketAddr::from(([10, 0, 0, n], 53)));
        let route = |domains: &[&str], is_default, server| Route {
            domains: domains.iter().map(|d| d.to_string()).collect(),
            is_default,
            servers: vec![server],
        };
        let split = [
            route(&[], true, wifi),
            route(&["corp.test"], false, vpn),
            route(&["eu.corp.test"], false, office),
        ];
        assert_eq!(servers_for(&split, "www.example.test"), [wifi]);
        assert_eq!(servers_for(&split, "x.news.corp.test"), [vpn]);
        assert_eq!(servers_for(&split, "x.eu.corp.test"), [office]);
        // A VPN for everything beats the default route of the Wi-Fi.
        let full = [route(&[], true, wifi), route(&[""], false, vpn)];
        assert_eq!(servers_for(&full, "www.example.test"), [vpn]);
        // No clear text for a VPN that wants encryption, and no detour.
        let encrypted = [
            route(&[], true, wifi),
            Route {
                servers: Vec::new(),
                ..route(&[""], false, vpn)
            },
        ];
        assert!(servers_for(&encrypted, "www.example.test").is_empty());
    }
}
