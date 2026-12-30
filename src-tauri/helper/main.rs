//! `ziti-desktop-helper`: system service of the .deb package. It runs as the
//! user of the tunnel, not as root, and does two things while the tunnel runs:
//!
//! - it routes the names of the services, and only those, to the DNS server of
//!   the tunnel, see `dns`,
//! - it gives the users of local desktop sessions access to the sockets of the
//!   tunnel, see `socket_access`.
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
    use zbus::blocking::Connection;

    use ziti_desktop_core::dns::check::DnsState;
    use ziti_desktop_core::dns::forward::{Forwarder, Route};
    use ziti_desktop_core::dns::names::{plan, wanted, Domain, Wanted};
    use ziti_desktop_core::dns::resolved::Resolved;
    use ziti_desktop_core::ipc::client::{connect_events, Client, Request, DEFAULT_COMMAND_SOCKET};
    use ziti_desktop_core::ipc::events::{changes_view, read_events, DEFAULT_EVENT_SOCKET};
    use ziti_desktop_core::socket_access::{desktop_users, grant};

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
    #[derive(Debug, Default, Serialize, Deserialize)]
    struct Record {
        link: i32,
        domains: Vec<String>,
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
        access: Log,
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
                bus: Connection::system()?,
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
                access: Log::default(),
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
            let link = match self.server {
                Some(server) => self.resolved.link_of(server)?,
                None => None,
            };
            let Some(link) = link else {
                return Ok(());
            };
            if self.record.link != link {
                // A restarted tunnel has a new interface without our domains.
                self.record = Record {
                    link,
                    domains: Vec::new(),
                };
                self.upstream = None;
            }
            let domains = self.wanted.domains();
            let present = domains_of(&self.resolved, link)?;
            let target = plan(&present, &self.record.domains, &domains);
            // Before the domains, so names below them are never refused.
            self.pass_other_names_on(link)?;
            let Some(target) = target else {
                return Ok(());
            };
            // Written first, so a stop in between still cleans up.
            let mut set = self.record.domains.clone();
            set.extend(domains.iter().cloned());
            save(&Record { link, domains: set });
            let has_own_server = self.upstream == Some(Upstream::Administrator);
            if !self.wanted.left_out.is_empty() || has_own_server {
                // Routing domains take the default route away. Names without a
                // domain would then never reach the tunnel, or the server that
                // an administrator gave it.
                self.resolved.set_default_route(link)?;
            }
            self.resolved.set_domains(link, &target)?;
            let changed = self.record.domains != domains;
            self.record.domains = domains;
            save(&self.record);
            // Programs would keep the old answers for up to a minute.
            let _ = self.resolved.flush();
            if changed {
                let (routed, left_out) = (self.record.domains.len(), self.wanted.left_out.len());
                self.routing.say(match left_out {
                    0 => format!("{routed} names go to the tunnel"),
                    n => format!(
                        "{routed} names go to the tunnel, {n} are above the limit of the system"
                    ),
                });
            }
            Ok(())
        }

        /// Give the tunnel a server for the names it does not know.
        fn pass_other_names_on(&mut self, link: i32) -> zbus::Result<()> {
            let Some(forwarder) = &self.forwarder else {
                return Ok(());
            };
            if self.upstream.is_none() {
                self.upstream = Some(if has_own_upstream(&self.client) {
                    Upstream::Administrator
                } else {
                    Upstream::Forwarder(None)
                });
                self.routes = self.resolved.other_routes(link, forwarder.port)?;
            }
            if self.upstream == Some(Upstream::Administrator) {
                return Ok(());
            }
            if Instant::now() >= self.next_look {
                self.routes = self.resolved.other_routes(link, forwarder.port)?;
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

        /// Give the users of the desktop sessions access to the sockets.
        fn share_sockets(&mut self) {
            let result = desktop_users(&self.bus)
                .map_err(|e| e.to_string())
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

    /// Return true when the tunnel was started with `--dns-upstream`.
    fn has_own_upstream(client: &Client) -> bool {
        client
            .daemon_pid()
            .ok()
            .and_then(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).ok())
            .is_some_and(|line| {
                line.split(|b| *b == 0)
                    .any(|arg| arg.starts_with(b"-u") || arg.starts_with(b"--dns-upstream"))
            })
    }

    fn domains_of(resolved: &Resolved, link: i32) -> zbus::Result<Vec<Domain>> {
        Ok(resolved
            .domains()?
            .into_iter()
            .filter(|(l, _)| *l == link)
            .map(|(_, domain)| domain)
            .collect())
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
        let Some(record) = load() else {
            return ExitCode::SUCCESS;
        };
        let undo = || -> zbus::Result<()> {
            let resolved = Resolved::connect()?;
            if !resolved.is_running()? {
                return Ok(());
            }
            let present = domains_of(&resolved, record.link)?;
            if let Some(target) = plan(&present, &record.domains, &[]) {
                resolved.set_domains(record.link, &target)?;
                let _ = resolved.flush();
            }
            Ok(())
        };
        match undo() {
            Ok(()) => drop(std::fs::remove_file(record_path())),
            // The interface is gone when the tunnel stopped as well.
            Err(e) => eprintln!("nothing to clear: {e}"),
        }
        // The forwarder ended with the service.
        let client = Client::new(DEFAULT_COMMAND_SOCKET);
        if !has_own_upstream(&client) {
            let _ = client.send(&Request::SetUpstreamDns { port: None });
        }
        ExitCode::SUCCESS
    }
}
