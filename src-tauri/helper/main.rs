//! `ziti-desktop-helper`: system service of the .deb package. It runs as the
//! user of the tunnel, not as root, and does two things while the tunnel runs:
//!
//! - it routes the names of the services, and only those, to the DNS server of
//!   the tunnel, see `dns`,
//! - it gives the users of local desktop sessions access to the sockets of the
//!   tunnel, see `socket_access`. The administrator can switch this off.
//!
//! `--clear` undoes both; systemd calls it when the service stops. `--check`
//! prints the DNS check of the app for the support; it changes nothing.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => linux::run(),
        ["--check"] => linux::check(),
        ["--clear"] => linux::clear(),
        _ => {
            eprintln!("usage: ziti-desktop-helper [--check | --clear]");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("ziti-desktop-helper runs on Linux only");
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeSet;
    use std::mem::MaybeUninit;
    use std::net::IpAddr;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::time::{Duration, Instant};

    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, Reader, WatchFlags};
    use serde::{Deserialize, Serialize};
    use zbus::blocking::{connection::Builder, Connection};

    use ziti_desktop_core::dns::check::{rival, DnsState};
    use ziti_desktop_core::dns::forward::{Forwarder, Route};
    use ziti_desktop_core::dns::names::{plan, wanted, Domain, Wanted};
    use ziti_desktop_core::dns::resolved::{link_name, Resolved};
    use ziti_desktop_core::ipc::client::{connect_events, Client, Request, DEFAULT_COMMAND_SOCKET};
    use ziti_desktop_core::ipc::events::{changes_view, read_events, DEFAULT_EVENT_SOCKET};
    use ziti_desktop_core::socket_access::{desktop_users, grant, is_switched_on, FILE_NAME};

    /// Longest gap between two looks at the interface and the sessions.
    const TICK: Duration = Duration::from_secs(3);
    /// Gap between two status requests without an event in between.
    const STATUS_GAP: Duration = Duration::from_secs(30);
    /// Shortest gap between two status requests.
    const STATUS_REST: Duration = Duration::from_secs(1);
    /// The names are released when the tunnel gives no status for this long.
    const SILENCE: Duration = Duration::from_secs(30);
    /// Time for further events after the first one: a login adds services one
    /// after the other.
    const SETTLE: Duration = Duration::from_millis(300);
    /// systemd starts the service again with a new bus connection after this
    /// many broken calls in a row.
    const MAX_FAILURES: u32 = 20;
    /// Longest wait for systemd-logind. The names have to be routed in the same
    /// loop, so it is short.
    const LOGIND_TIMEOUT: Duration = Duration::from_secs(3);
    /// Directory of the settings for all users.
    const SETTINGS_DIR: &str = "/etc/ziti-desktop";
    /// systemd-resolved writes files here after each change of the domains or
    /// servers of an interface.
    const RESOLVED_DIR: &str = "/run/systemd/resolve";

    /// Why the main loop wakes up early.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Wake {
        /// The tunnel reported a change.
        Tunnel,
        /// systemd-resolved has new settings. The tunnel drops the domains of
        /// its interface after every change of any network interface.
        Resolver,
    }

    /// Where the tunnel sends queries for names it does not know.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Upstream {
        /// To the server from its own command line. It stays as it is.
        Administrator,
        /// To the forwarder on this port, or nowhere.
        Forwarder(Option<u16>),
    }

    /// The domains set by this service, kept for `--clear` and for a new process
    /// after a crash. Without it they would count as domains of someone else.
    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    struct Record {
        link: i32,
        domains: Vec<String>,
        /// The default route as this service set it; `None` when it never did,
        /// so systemd-resolved decides.
        #[serde(default)]
        default_route: Option<bool>,
    }

    /// Return the default route that has to be set for the tunnel interface.
    ///
    /// Routing domains take the default route away. `needed` tells that names
    /// without a domain must still reach the tunnel. `last` is the value set
    /// before; it has to be taken back when it is not needed any more, else all
    /// other names go to the tunnel as well. Without routing domains the
    /// interface has to be a default route, as systemd-resolved sets it by
    /// itself: a value of `false` would stay and hide every name.
    fn default_route(last: Option<bool>, needed: bool, has_domains: bool) -> Option<bool> {
        let target = needed || !has_domains;
        match last {
            None => (needed && has_domains).then_some(true),
            Some(last) => (last != target).then_some(target),
        }
    }

    fn record_path() -> PathBuf {
        std::env::var_os("RUNTIME_DIRECTORY")
            .map_or_else(|| PathBuf::from("/run/ziti-desktop-helper"), PathBuf::from)
            .join("domains.json")
    }

    fn socket_dir() -> &'static Path {
        Path::new(DEFAULT_COMMAND_SOCKET)
            .parent()
            .unwrap_or(Path::new("/"))
    }

    /// Prints a message only when it differs from the last one.
    #[derive(Default)]
    struct Log(String);

    impl Log {
        fn say(&mut self, text: String) {
            if self.0 != text {
                eprintln!("{text}");
                self.0 = text;
            }
        }
    }

    struct Helper {
        resolved: Resolved,
        bus: Connection,
        client: Client,
        forwarder: Option<Forwarder>,
        record: Record,
        /// DNS server of the tunnel from the last status.
        server: Option<IpAddr>,
        wanted: Wanted,
        /// The other DNS servers, for the names without a service.
        routes: Vec<Route>,
        /// Upstream of the tunnel; `None` when it is not known.
        upstream: Option<Upstream>,
        last_status: Instant,
        next_status: Instant,
        next_look: Instant,
        routing: Log,
        contest: Log,
        access: Log,
        settings: Log,
        status: Log,
    }

    impl Helper {
        fn new() -> zbus::Result<Self> {
            let now = Instant::now();
            let forwarder = Forwarder::start()
                .inspect_err(|e| eprintln!("no DNS server for other names: {e}"))
                .ok();
            Ok(Self {
                resolved: Resolved::connect()?,
                bus: Builder::system()?.method_timeout(LOGIND_TIMEOUT).build()?,
                client: Client::new(DEFAULT_COMMAND_SOCKET),
                forwarder,
                record: load().unwrap_or_default(),
                server: None,
                wanted: Wanted::default(),
                routes: Vec::new(),
                upstream: None,
                last_status: now,
                next_status: now,
                next_look: now,
                routing: Log::default(),
                contest: Log::default(),
                access: Log::default(),
                settings: Log::default(),
                status: Log::default(),
            })
        }

        /// Read the services of the tunnel.
        fn read_status(&mut self) {
            let now = Instant::now();
            match self.client.status() {
                Ok(status) => {
                    self.wanted = wanted(&status);
                    self.server = status
                        .ip_info
                        .and_then(|i| i.dns)
                        .and_then(|dns| dns.parse().ok());
                    self.last_status = now;
                    self.next_status = now + STATUS_GAP;
                    self.status.say("the tunnel answers".into());
                }
                Err(e) => {
                    self.status.say(e.to_string());
                    self.next_status = now + TICK;
                    // It can be a new process when it answers again.
                    self.upstream = None;
                    if now.duration_since(self.last_status) > SILENCE {
                        self.wanted = Wanted::default();
                    }
                }
            }
        }

        /// Bring the domains of the tunnel interface in line with the services.
        fn route_names(&mut self) -> zbus::Result<()> {
            if !self.resolved.is_running()? {
                self.routing.say("systemd-resolved does not run".into());
                return Ok(());
            }
            let Some(server) = self.server else {
                return Ok(());
            };
            let Some(link) = self.resolved.link_of(server)? else {
                self.routing
                    .say(format!("no tunnel interface has the DNS server {server}"));
                return Ok(());
            };
            if self.record.link != link {
                // A restarted tunnel has a new interface without our domains.
                self.record = Record {
                    link,
                    ..Record::default()
                };
                self.upstream = None;
            }
            let domains = self.wanted.domains();
            let all = self.resolved.domains()?;
            let present = domains_of(&all, link);
            let target = plan(&present, &self.record.domains, &domains);
            // Before the domains, so names below them are never refused.
            self.pass_other_names_on(link, server)?;
            self.keep_default_route(link, &present, target.as_deref())?;
            let Some(target) = target else {
                self.report_rival(link, &all);
                return Ok(());
            };
            // Written first, so a stop in between still cleans up.
            let mut set = self.record.domains.clone();
            set.extend(domains.iter().cloned());
            save(&Record {
                domains: set,
                ..self.record.clone()
            });
            self.resolved.set_domains(link, &target)?;
            self.record.domains = domains;
            save(&self.record);
            // Programs would keep the old answers for up to a minute.
            let _ = self.resolved.flush();
            let (routed, left_out) = (self.record.domains.len(), self.wanted.left_out.len());
            self.routing.say(match left_out {
                0 => format!("{routed} names go to the tunnel"),
                n => {
                    format!(
                        "{routed} names go to the tunnel, {n} are above the limit of the system"
                    )
                }
            });
            Ok(())
        }

        /// Make the tunnel a default route only while names without a domain
        /// must reach it, or the server that an administrator gave it.
        fn keep_default_route(
            &mut self,
            link: i32,
            present: &[Domain],
            target: Option<&[Domain]>,
        ) -> zbus::Result<()> {
            let has_domains = target
                .unwrap_or(present)
                .iter()
                .any(|(name, route_only)| *route_only && name != ".");
            let needed =
                !self.wanted.left_out.is_empty() || self.upstream == Some(Upstream::Administrator);
            if self.upstream.is_none() && !needed {
                return Ok(()); // the server of the tunnel is not known now
            }
            // Together with the domains the system can have lost this as well.
            let last = self
                .record
                .default_route
                .filter(|_| !needed || target.is_none());
            let Some(on) = default_route(last, needed, has_domains) else {
                return Ok(());
            };
            // Written first, so a stop in between still cleans up.
            save(&Record {
                default_route: Some(on),
                ..self.record.clone()
            });
            self.resolved.set_default_route(link, on)?;
            self.record.default_route = Some(on);
            Ok(())
        }

        /// Tell in the log when the DNS server of another interface can answer
        /// for names of the services, for example because a network announces
        /// one of them as its search domain. The domains of others are not
        /// touched: an office network or another VPN can have good reasons.
        fn report_rival(&mut self, link: i32, domains: &[(i32, Domain)]) {
            match rival(link, domains, &self.wanted) {
                Some(other) => self.contest.say(format!(
                    "{} claims names of the services too, its DNS server can answer for them",
                    link_name(other)
                )),
                None if self.contest.0.is_empty() => {}
                None => self
                    .contest
                    .say("no other interface claims names of the services any more".into()),
            }
        }

        /// Give the tunnel a server for the names it does not know.
        fn pass_other_names_on(&mut self, link: i32, server: IpAddr) -> zbus::Result<()> {
            let Some(forwarder) = &self.forwarder else {
                return Ok(());
            };
            if self.upstream.is_none() {
                self.upstream = match has_own_upstream(&self.client) {
                    Some(true) => Some(Upstream::Administrator),
                    Some(false) => Some(Upstream::Forwarder(None)),
                    None => return Ok(()), // the tunnel does not answer now
                };
                self.routes = self.resolved.other_routes(link, server, forwarder.port)?;
            }
            if self.upstream == Some(Upstream::Administrator) {
                return Ok(());
            }
            if Instant::now() >= self.next_look {
                self.routes = self.resolved.other_routes(link, server, forwarder.port)?;
            }
            forwarder.update(&self.wanted, &self.routes);
            let has_server = self.routes.iter().any(|r| !r.servers.is_empty());
            let port = (has_server && !self.wanted.is_empty()).then_some(forwarder.port);
            if self.upstream != Some(Upstream::Forwarder(port)) {
                match self.client.send(&Request::SetUpstreamDns { port }) {
                    Ok(_) => self.upstream = Some(Upstream::Forwarder(port)),
                    Err(e) => self.status.say(format!("upstream DNS server: {e}")),
                }
            }
            Ok(())
        }

        /// Return false when the administrator switched the access to the
        /// sockets off. Read each time, so a change needs no restart.
        fn shares_sockets(&mut self) -> bool {
            let file = Path::new(SETTINGS_DIR).join(FILE_NAME);
            match is_switched_on(&file) {
                Ok(true) => {
                    self.settings.0.clear();
                    true
                }
                Ok(false) => {
                    self.settings.say(format!(
                        "socket access is switched off in {}",
                        file.display()
                    ));
                    false
                }
                Err(e) => {
                    self.settings.say(format!(
                        "{} is not used, socket access stays on: {e}",
                        file.display()
                    ));
                    true
                }
            }
        }

        /// Give the users of the desktop sessions access to the sockets.
        fn share_sockets(&mut self) {
            let users = if self.shares_sockets() {
                desktop_users(&self.bus)
            } else {
                Ok(BTreeSet::new())
            };
            let result = users
                .map_err(|e| format!("systemd-logind: {e}"))
                .and_then(|users| {
                    grant(socket_dir(), &users)
                        .map(|changed| changed.then_some(users.len()))
                        .map_err(|e| e.to_string())
                });
            match result {
                Ok(Some(n)) => {
                    self.access.0.clear();
                    self.access
                        .say(format!("{n} desktop users have access to the tunnel"));
                }
                Ok(None) => {}
                Err(e) => self.access.say(format!("socket access: {e}")),
            }
        }

        /// Wait for a message or the next planned step.
        fn wait(&mut self, wakes: &Receiver<Wake>) {
            let until = self.next_look.min(self.next_status);
            let mut wake = wakes
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .ok();
            while let Some(reason) = wake {
                match reason {
                    // A stream of events must not become a stream of requests.
                    Wake::Tunnel => {
                        let soon = (Instant::now() + SETTLE).max(self.last_status + STATUS_REST);
                        self.next_status = self.next_status.min(soon);
                    }
                    // Also reads the servers of the network again.
                    Wake::Resolver => self.next_look = Instant::now(),
                }
                wake = wakes.try_recv().ok();
            }
        }
    }

    /// Return true when the tunnel was started with `--dns-upstream`, and
    /// `None` when it does not run.
    fn has_own_upstream(client: &Client) -> Option<bool> {
        let pid = client.daemon_pid().ok()?;
        let line = std::fs::read(format!("/proc/{pid}/cmdline"));
        Some(line.is_ok_and(|line| {
            line.split(|b| *b == 0)
                .any(|arg| arg.starts_with(b"-u") || arg.starts_with(b"--dns-upstream"))
        }))
    }

    fn domains_of(all: &[(i32, Domain)], link: i32) -> Vec<Domain> {
        all.iter()
            .filter(|(l, _)| *l == link)
            .map(|(_, domain)| domain.clone())
            .collect()
    }

    fn load() -> Option<Record> {
        let json = std::fs::read(record_path()).ok()?;
        serde_json::from_slice(&json).ok()
    }

    fn save(record: &Record) {
        let written = serde_json::to_vec(record)
            .map_err(std::io::Error::from)
            .and_then(|json| std::fs::write(record_path(), json));
        if let Err(e) = written {
            eprintln!("could not note the domains: {e}");
        }
    }

    /// Send a message for each event that can change the services.
    fn follow_tunnel(wakes: Sender<Wake>) {
        loop {
            if let Ok(stream) = connect_events(Path::new(DEFAULT_EVENT_SOCKET)) {
                // The tunnel has just started, or its events were missed.
                let _ = wakes.send(Wake::Tunnel);
                let _ = read_events(stream, |event| {
                    if changes_view(&event) {
                        let _ = wakes.send(Wake::Tunnel);
                    }
                });
            }
            std::thread::sleep(TICK);
        }
    }

    /// Send a message each time systemd-resolved writes new settings. The
    /// directory goes away when it stops, so the watch starts over.
    fn follow_resolver(wakes: Sender<Wake>) {
        loop {
            let _ = watch_resolver(&wakes);
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn watch_resolver(wakes: &Sender<Wake>) -> rustix::io::Result<()> {
        let watch = inotify::init(CreateFlags::CLOEXEC)?;
        inotify::add_watch(
            &watch,
            RESOLVED_DIR,
            WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::ONLYDIR,
        )?;
        let _ = wakes.send(Wake::Resolver);
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut events = Reader::new(watch, &mut buffer);
        loop {
            if events.next()?.events().contains(ReadFlags::IGNORED) {
                return Ok(());
            }
            let _ = wakes.send(Wake::Resolver);
        }
    }

    pub fn run() -> ExitCode {
        let mut helper = match Helper::new() {
            Ok(helper) => helper,
            Err(e) => {
                eprintln!("no system bus: {e}");
                return ExitCode::FAILURE;
            }
        };
        let (sender, wakes) = channel();
        let for_resolver = sender.clone();
        std::thread::spawn(move || follow_tunnel(sender));
        std::thread::spawn(move || follow_resolver(for_resolver));
        let mut failures = 0;
        loop {
            if Instant::now() >= helper.next_status {
                helper.read_status();
            }
            match helper.route_names() {
                Ok(()) => failures = 0,
                Err(e) => {
                    helper.routing.say(format!("systemd-resolved: {e}"));
                    // An error reply comes over a working bus, for example when
                    // the system does not use systemd-resolved. A restart helps
                    // only against a broken connection.
                    failures = match e {
                        zbus::Error::MethodError(..) => 0,
                        _ => failures + 1,
                    };
                    if failures >= MAX_FAILURES {
                        return ExitCode::FAILURE;
                    }
                }
            }
            if Instant::now() >= helper.next_look {
                helper.share_sockets();
                helper.next_look = Instant::now() + TICK;
            }
            helper.wait(&wakes);
        }
    }

    /// Exit code 0 when all names use the tunnel or none has to, 1 otherwise.
    pub fn check() -> ExitCode {
        let status = match Client::new(DEFAULT_COMMAND_SOCKET).status() {
            Ok(status) => status,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        };
        let result = ziti_desktop_core::dns::check::run(&status);
        match serde_json::to_string_pretty(&result) {
            Ok(json) => println!("{json}"),
            Err(e) => eprintln!("{e}"),
        }
        match result.state {
            DnsState::Ok | DnsState::Idle => ExitCode::SUCCESS,
            _ => ExitCode::FAILURE,
        }
    }

    pub fn clear() -> ExitCode {
        let _ = grant(socket_dir(), &BTreeSet::new());
        // Independent of the record: domains of others can cover all names, and
        // then there is a server but nothing to note.
        reset_upstream();
        let Some(record) = load() else {
            return ExitCode::SUCCESS;
        };
        let undo = || -> zbus::Result<()> {
            let resolved = Resolved::connect()?;
            if !resolved.is_running()? {
                return Ok(());
            }
            if record.default_route == Some(false) {
                // Without the domains the tunnel would get no query any more.
                resolved.set_default_route(record.link, true)?;
            }
            let present = domains_of(&resolved.domains()?, record.link);
            if let Some(target) = plan(&present, &record.domains, &[]) {
                resolved.set_domains(record.link, &target)?;
                let _ = resolved.flush();
            }
            Ok(())
        };
        match undo() {
            // A restarted helper has to know that the default route is set.
            Ok(()) if record.default_route.is_some() => save(&Record {
                domains: Vec::new(),
                default_route: Some(true),
                ..record
            }),
            Ok(()) => drop(std::fs::remove_file(record_path())),
            // The interface is gone when the tunnel stopped as well.
            Err(e) => eprintln!("nothing to clear: {e}"),
        }
        ExitCode::SUCCESS
    }

    /// Take the forwarder away from the tunnel: it ended with the service, and
    /// any program could take its port.
    fn reset_upstream() {
        const PAUSE: Duration = Duration::from_secs(1);
        let client = Client::new(DEFAULT_COMMAND_SOCKET);
        // A tunnel that does not run has forgotten the server.
        if has_own_upstream(&client) != Some(false) {
            return;
        }
        let start = Instant::now();
        while let Err(e) = client.send(&Request::SetUpstreamDns { port: None }) {
            // One more attempt at most: systemd and dpkg wait for this.
            if start.elapsed() >= PAUSE {
                eprintln!("the tunnel keeps its DNS server for other names: {e}");
                return;
            }
            std::thread::sleep(PAUSE);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_default_route_is_set_only_while_it_is_needed() {
            // Never touched, so systemd-resolved decides.
            assert_eq!(default_route(None, false, true), None);
            assert_eq!(default_route(None, false, false), None);
            assert_eq!(default_route(None, true, true), Some(true));
            assert_eq!(default_route(Some(true), true, true), None);
            // The number of names fell below the limit again.
            assert_eq!(default_route(Some(true), false, true), Some(false));
            assert_eq!(default_route(Some(false), false, true), None);
            assert_eq!(default_route(Some(false), true, true), Some(true));
        }

        #[test]
        fn a_tunnel_without_domains_stays_a_default_route() {
            assert_eq!(default_route(Some(false), false, false), Some(true));
            assert_eq!(default_route(Some(true), false, false), None);
        }

        #[test]
        fn a_record_of_an_older_version_is_read() {
            let record: Record =
                serde_json::from_str(r#"{"link":4,"domains":["a.test"]}"#).unwrap();
            assert_eq!(record.link, 4);
            assert_eq!(record.default_route, None);
        }
    }
}
