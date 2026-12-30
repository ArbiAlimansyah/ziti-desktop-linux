//! Reader of the `ziti-edge-tunnel` event socket and mapping of events to
//! desktop notices.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::model::{Event, Service};

/// Default event socket on Linux and macOS (`ziti-edge-tunnel.c:162-170`).
#[cfg(unix)]
pub const DEFAULT_EVENT_SOCKET: &str = "/tmp/.ziti/ziti-edge-tunnel-event.sock";
/// Default event pipe on Windows (`ziti-edge-tunnel.c:162-170`).
#[cfg(windows)]
pub const DEFAULT_EVENT_SOCKET: &str = r"\\.\pipe\ziti-edge-tunnel-event.sock";

/// Upper bound of one event line; longer lines are skipped.
const MAX_EVENT_BYTES: usize = 1024 * 1024;

/// Longest service or identity name shown in a notice, in characters.
const MAX_NAME_CHARS: usize = 64;

/// Most service changes listed in one notice; the rest is counted.
const MAX_LISTED_CHANGES: usize = 5;

/// Kind of a desktop notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    /// The user has to sign in or to enter an MFA code.
    SignIn,
    ServicesChanged,
    /// Name resolution goes around the tunnel; there is no switch for it.
    Dns,
}

/// Switches for the notice kinds, shared between the event thread and the
/// window commands. Both kinds start switched on.
pub struct NoticePrefs {
    login: AtomicBool,
    services: AtomicBool,
}

impl Default for NoticePrefs {
    fn default() -> Self {
        Self::new()
    }
}

impl NoticePrefs {
    pub const fn new() -> Self {
        Self {
            login: AtomicBool::new(true),
            services: AtomicBool::new(true),
        }
    }

    pub fn set(&self, login: bool, services: bool) {
        self.login.store(login, Ordering::Relaxed);
        self.services.store(services, Ordering::Relaxed);
    }

    /// Return true when notices of `kind` are switched on.
    pub fn allows(&self, kind: NoticeKind) -> bool {
        match kind {
            NoticeKind::SignIn => self.login.load(Ordering::Relaxed),
            NoticeKind::ServicesChanged => self.services.load(Ordering::Relaxed),
            NoticeKind::Dns => true,
        }
    }
}

/// Text of one desktop notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub title: String,
    pub body: String,
}

/// The services of a `bulkservice` event.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ServiceChanges<'a> {
    pub added: Vec<&'a str>,
    pub removed: Vec<&'a str>,
    /// Same service with new settings. The daemon lists it as added and removed.
    pub changed: Vec<&'a str>,
}

impl<'a> ServiceChanges<'a> {
    pub fn of(event: &'a Event) -> Self {
        let names = |list: &'a [Service]| list.iter().map(|s| s.name.as_str());
        let removed: HashSet<&str> = names(&event.removed_services).collect();
        let (changed, added): (Vec<&str>, Vec<&str>) =
            names(&event.added_services).partition(|name| removed.contains(name));
        Self {
            removed: names(&event.removed_services)
                .filter(|name| !changed.contains(name))
                .collect(),
            added,
            changed,
        }
    }

    /// List the added services with `+` and the removed ones with `-`.
    pub fn signed(&self) -> impl Iterator<Item = (char, &'a str)> + '_ {
        let sign = |sign| move |name: &&'a str| (sign, *name);
        let added = self.added.iter().map(sign('+'));
        added.chain(self.removed.iter().map(sign('-')))
    }
}

/// Map an event to a notice, or `None` for events the user need not see. A
/// service with new settings is none: the user has not won or lost anything.
/// Notices about logins come from the status instead.
pub fn notice_for(event: &Event) -> Option<Notice> {
    let services = ServiceChanges::of(event);
    let total = services.signed().count();
    if event.op != "bulkservice" || total == 0 {
        return None;
    }
    let mut changes: Vec<String> = services
        .signed()
        .take(MAX_LISTED_CHANGES)
        .map(|(sign, name)| format!("{sign}{}", clean(name)))
        .collect();
    if total > MAX_LISTED_CHANGES {
        changes.push(format!("+{} more", total - MAX_LISTED_CHANGES));
    }
    Some(Notice {
        kind: NoticeKind::ServicesChanged,
        title: "Services changed".into(),
        body: format!(
            "{}: {}",
            identity_name(event.identity_id()),
            changes.join(", ")
        ),
    })
}

/// Return the file stem of an identity path, the name the daemon shows.
pub fn identity_name(identifier: Option<&str>) -> String {
    let path = std::path::Path::new(identifier.unwrap_or("unknown identity"));
    clean(
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown identity"),
    )
}

/// Make a daemon-supplied name safe for a notification body: drop control
/// characters, cap the length and escape the markup characters that some
/// notification servers interpret (`&`, `<`, `>`).
pub fn clean(name: &str) -> String {
    let mut chars = name.chars().filter(|c| !c.is_control());
    let mut out = String::new();
    for c in chars.by_ref().take(MAX_NAME_CHARS) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    if chars.next().is_some() {
        out.push_str("...");
    }
    out
}

/// Return true for events that can change what the window shows. Metrics
/// events arrive often and change nothing there.
pub fn changes_view(event: &Event) -> bool {
    event.op != "metrics"
}

/// Rate limit per key: `allow` passes a key at most once per `gap`.
pub struct Throttle {
    gap: Duration,
    last: HashMap<String, Instant>,
}

impl Throttle {
    pub fn new(gap: Duration) -> Self {
        Self {
            gap,
            last: HashMap::new(),
        }
    }

    /// Record `key` at `now` and return true when its last pass is at least
    /// `gap` ago.
    pub fn allow(&mut self, key: &str, now: Instant) -> bool {
        match self.last.get(key) {
            Some(t) if now.duration_since(*t) < self.gap => false,
            _ => {
                self.last.insert(key.to_owned(), now);
                true
            }
        }
    }
}

/// Read newline-terminated events until end of stream and pass each parsed
/// event to `on_event`. Lines that do not parse or exceed the limit are skipped.
pub fn read_events(reader: impl Read, mut on_event: impl FnMut(Event)) -> std::io::Result<()> {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut reader)
            .take(MAX_EVENT_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(());
        }
        // A last line without newline is still an event; an oversized line
        // is dropped up to its end.
        if !line.ends_with(b"\n") && n > MAX_EVENT_BYTES {
            reader.skip_until(b'\n')?;
            continue;
        }
        if let Ok(event) = serde_json::from_slice::<Event>(&line) {
            on_event(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Event {
        serde_json::from_str(line).unwrap()
    }

    #[test]
    fn service_changes_list_added_and_removed_names() {
        let ev = parse(
            r#"{"Op":"bulkservice","Action":"updated","Identifier":"/ids/a.json",
                "AddedServices":[{"Name":"gitea"}],"RemovedServices":[{"Name":"old-wiki"}]}"#,
        );
        let notice = notice_for(&ev).unwrap();
        assert_eq!(notice.title, "Services changed");
        assert!(
            notice.body.contains("+gitea") && notice.body.contains("-old-wiki"),
            "{}",
            notice.body
        );
    }

    #[test]
    fn a_service_in_both_lists_is_only_changed() {
        let ev = parse(
            r#"{"Op":"bulkservice","Action":"updated","Identifier":"/ids/a.json",
                "AddedServices":[{"Name":"gitea"},{"Name":"wiki"}],
                "RemovedServices":[{"Name":"old"},{"Name":"gitea"}]}"#,
        );
        assert_eq!(
            ServiceChanges::of(&ev),
            ServiceChanges {
                added: vec!["wiki"],
                removed: vec!["old"],
                changed: vec!["gitea"]
            }
        );
        assert_eq!(notice_for(&ev).unwrap().body, "a: +wiki, -old");
        let ev = parse(
            r#"{"Op":"bulkservice","Action":"updated","Identifier":"/ids/a.json",
                "AddedServices":[{"Name":"gitea"}],"RemovedServices":[{"Name":"gitea"}]}"#,
        );
        assert_eq!(notice_for(&ev), None);
    }

    #[test]
    fn empty_service_update_and_other_events_give_no_notice() {
        assert!(notice_for(&parse(r#"{"Op":"bulkservice","Action":"updated"}"#)).is_none());
        assert!(notice_for(&parse(r#"{"Op":"metrics"}"#)).is_none());
    }

    #[test]
    fn reader_skips_garbage_and_oversized_lines() {
        let big = format!("{{\"Op\":\"{}\"}}\n", "x".repeat(MAX_EVENT_BYTES));
        let input = format!("not json\n{big}{{\"Op\":\"identity\",\"Action\":\"needs_ext_login\"}}\n{{\"Op\":\"metrics\"}}\n");
        let mut ops = Vec::new();
        read_events(input.as_bytes(), |e| ops.push(e.op)).unwrap();
        assert_eq!(ops, vec!["identity", "metrics"]);
    }

    #[test]
    fn notice_escapes_markup_and_drops_control_characters() {
        let ev = parse(
            r#"{"Op":"bulkservice","Action":"updated","Identifier":"/ids/a.json",
                "AddedServices":[{"Name":"<a href=\"x\">login</a>\u0007&"}]}"#,
        );
        let body = notice_for(&ev).unwrap().body;
        assert_eq!(body, "a: +&lt;a href=\"x\"&gt;login&lt;/a&gt;&amp;");
    }

    #[test]
    fn long_names_are_cut() {
        let name = "n".repeat(500);
        assert_eq!(clean(&name), format!("{}...", "n".repeat(MAX_NAME_CHARS)));
    }

    #[test]
    fn notice_lists_at_most_five_changes() {
        let added: Vec<String> = (0..8).map(|n| format!(r#"{{"Name":"s{n}"}}"#)).collect();
        let line = format!(
            r#"{{"Op":"bulkservice","Identifier":"/ids/a.json","AddedServices":[{}]}}"#,
            added.join(",")
        );
        let body = notice_for(&parse(&line)).unwrap().body;
        assert_eq!(body, "a: +s0, +s1, +s2, +s3, +s4, +3 more");
    }

    #[test]
    fn metrics_events_do_not_change_the_view() {
        assert!(!changes_view(&parse(r#"{"Op":"metrics"}"#)));
        assert!(changes_view(&parse(r#"{"Op":"bulkservice"}"#)));
    }

    #[test]
    fn throttle_passes_each_key_once_per_gap() {
        let mut throttle = Throttle::new(Duration::from_secs(1));
        let t0 = Instant::now();
        assert!(throttle.allow("a", t0));
        assert!(!throttle.allow("a", t0 + Duration::from_millis(500)));
        assert!(throttle.allow("b", t0 + Duration::from_millis(500)));
        assert!(throttle.allow("a", t0 + Duration::from_secs(1)));
    }

    #[test]
    fn notice_prefs_switch_each_kind() {
        let prefs = NoticePrefs::new();
        assert!(prefs.allows(NoticeKind::SignIn) && prefs.allows(NoticeKind::ServicesChanged));
        prefs.set(true, false);
        assert!(prefs.allows(NoticeKind::SignIn));
        assert!(!prefs.allows(NoticeKind::ServicesChanged));
    }
}
