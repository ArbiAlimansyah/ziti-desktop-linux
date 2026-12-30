//! Activity view: tunnel events of this app session and the journal of the
//! tunnel service.

use std::collections::VecDeque;
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

use crate::ipc::events::ServiceChanges;
use crate::ipc::model::Event;

/// Upper bound of kept events; older entries drop out first.
const MAX_EVENTS: usize = 500;
/// Upper bound of journal lines per request.
const MAX_JOURNAL_LINES: u32 = 1000;
const MAX_TEXT_CHARS: usize = 2000;
/// Lines read per requested line, because the level filter runs after reading.
const JOURNAL_READ_FACTOR: u32 = 4;
/// systemd unit of the tunnel service.
pub const TUNNEL_UNIT: &str = "ziti-edge-tunnel";

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventEntry {
    pub time_ms: u64,
    pub identity: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct JournalLine {
    pub time_ms: u64,
    /// syslog priority, 0 (emergency) to 7 (debug).
    pub level: u8,
    pub message: String,
}

/// Ring buffer of event entries, shared between the event thread and commands.
#[derive(Default)]
pub struct EventLog(Mutex<VecDeque<EventEntry>>);

impl EventLog {
    pub fn push(&self, entry: EventEntry) {
        let mut log = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if log.len() == MAX_EVENTS {
            log.pop_front();
        }
        log.push_back(entry);
    }

    /// Return the entries, newest first.
    pub fn newest_first(&self) -> Vec<EventEntry> {
        let log = self.0.lock().unwrap_or_else(|e| e.into_inner());
        log.iter().rev().cloned().collect()
    }
}

/// Build an entry for an event, or `None` for metrics events.
pub fn entry_for(event: &Event, time_ms: u64) -> Option<EventEntry> {
    if event.op == "metrics" {
        return None;
    }
    let text = if event.needs_ext_login() {
        "external login needed".to_owned()
    } else if !event.notification.is_empty() {
        let texts: Vec<&str> = event
            .notification
            .iter()
            .map(|n| n.message.as_str())
            .collect();
        texts.join(", ")
    } else if event.op == "bulkservice" {
        let services = ServiceChanges::of(event);
        let mut changes: Vec<String> = services
            .signed()
            .map(|(sign, name)| format!("{sign}{name}"))
            .collect();
        changes.extend(
            services
                .changed
                .iter()
                .map(|name| format!("{name} updated")),
        );
        format!("services changed: {}", changes.join(", "))
    } else {
        match event.action.as_deref() {
            Some(action) => format!("{} {action}", event.op),
            None => event.op.clone(),
        }
    };
    let identity = event
        .identity_id()
        .and_then(|p| std::path::Path::new(p).file_stem()?.to_str())
        .unwrap_or("tunnel");
    Some(EventEntry {
        time_ms,
        identity: plain(identity),
        text: plain(&text),
    })
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Drop control characters and cap the length of daemon-supplied text.
pub fn plain(text: &str) -> String {
    let mut out: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT_CHARS)
        .collect();
    if text
        .chars()
        .filter(|c| !c.is_control())
        .nth(MAX_TEXT_CHARS)
        .is_some()
    {
        out.push_str("...");
    }
    out
}

/// Read the newest journal lines of the tunnel unit up to `max_level`,
/// newest first. Runs `journalctl` with fixed arguments and no shell.
pub fn read_journal(lines: u32, max_level: u8) -> Result<Vec<JournalLine>, String> {
    if !cfg!(target_os = "linux") {
        return Err(
            "the tunnel log needs the systemd journal and is only available on Linux".into(),
        );
    }
    let lines = lines.clamp(1, MAX_JOURNAL_LINES);
    let output = Command::new("journalctl")
        .args([
            "--unit",
            TUNNEL_UNIT,
            "--no-pager",
            "--reverse",
            "--output",
            "json",
        ])
        // The daemon writes every line with journal priority 6 and puts its own
        // level into the text, so filter after parsing and read extra lines.
        .arg(format!("--lines={}", lines * JOURNAL_READ_FACTOR))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .map_err(|e| format!("journalctl not available: {e}"))?;
    let all = readable_lines(output.status.success(), &output.stdout, &output.stderr)?;
    Ok(keep_up_to(all, max_level.min(7), lines as usize))
}

/// Return the lines of `journalctl`, or an error when the user may not read
/// them. Then `journalctl` still succeeds if the user has an own journal, and
/// only prints a hint. With lines, a text on stderr is about something else,
/// such as a damaged file.
fn readable_lines(success: bool, out: &[u8], err: &[u8]) -> Result<Vec<JournalLine>, String> {
    let lines = parse_journal(&String::from_utf8_lossy(out));
    let has_hint = !err.trim_ascii().is_empty();
    if !success || (lines.is_empty() && has_hint) {
        return Err(
            "only an administrator or a member of the group systemd-journal or adm can read the service log"
                .into(),
        );
    }
    Ok(lines)
}

/// Fields of commands, replies and settings that the daemon writes into its log
/// at the levels debug and trace.
const SECRET_FIELDS: [&str; 7] = [
    "JwtContent",
    "Code",
    "ProvisioningUrl",
    "RecoveryCodes",
    "Key",
    "key",
    // Login page with its one-time state.
    "url",
];

/// Return true when `message` holds a secret as JSON. This keeps secrets out of
/// a screenshot; the journal itself still has them.
fn holds_secret(message: &str) -> bool {
    SECRET_FIELDS.iter().any(|field| {
        message
            .split(&format!("\"{field}\""))
            .skip(1)
            .any(|rest| rest.trim_start().starts_with(':'))
    })
}

/// Keep at most `limit` lines with a level up to `max_level`, in input order.
pub fn keep_up_to(lines: Vec<JournalLine>, max_level: u8, limit: usize) -> Vec<JournalLine> {
    lines
        .into_iter()
        .filter(|l| l.level <= max_level)
        .take(limit)
        .collect()
}

/// Map the level word of a ziti log line to a syslog priority.
/// Ziti writes `(pid)[uptime]   LEVEL source message`.
fn level_in_text(message: &str) -> Option<u8> {
    let rest = message.split_once(']')?.1;
    match rest.split_whitespace().next()? {
        "FATAL" => Some(2),
        "ERROR" => Some(3),
        "WARN" => Some(4),
        "INFO" => Some(6),
        "DEBUG" | "VERBOSE" | "TRACE" => Some(7),
        _ => None,
    }
}

/// Parse `journalctl --output json` lines; skip lines without a text message.
pub fn parse_journal(raw: &str) -> Vec<JournalLine> {
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|v| {
            let message = v.get("MESSAGE")?.as_str()?;
            let micros: u64 = v.get("__REALTIME_TIMESTAMP")?.as_str()?.parse().ok()?;
            let level = level_in_text(message).unwrap_or_else(|| {
                v.get("PRIORITY")
                    .and_then(Value::as_str)
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(6)
            });
            Some(JournalLine {
                time_ms: micros / 1000,
                level,
                // The text is dropped as a whole: a command can be cut.
                message: if holds_secret(message) {
                    "[message with a password, code or token left out]".into()
                } else {
                    plain(message)
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(json: &str) -> Event {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn metrics_events_are_skipped() {
        assert!(entry_for(&event(r#"{"Op":"metrics"}"#), 1).is_none());
    }

    #[test]
    fn service_changes_list_added_and_removed_names() {
        let e = event(
            r#"{"Op":"bulkservice","Identifier":"/ids/ops.json","AddedServices":[{"Name":"a"}],"RemovedServices":[{"Name":"b"}]}"#,
        );
        assert_eq!(
            entry_for(&e, 7),
            Some(EventEntry {
                time_ms: 7,
                identity: "ops".into(),
                text: "services changed: +a, -b".into()
            })
        );
    }

    #[test]
    fn a_service_in_both_lists_is_updated() {
        let e = event(
            r#"{"Op":"bulkservice","Identifier":"/ids/ops.json",
                "AddedServices":[{"Name":"a"}],"RemovedServices":[{"Name":"a"}]}"#,
        );
        assert_eq!(
            entry_for(&e, 1).unwrap().text,
            "services changed: a updated"
        );
    }

    #[test]
    fn a_login_request_names_its_identity() {
        let e = event(
            r#"{"Op":"identity","Action":"needs_ext_login","Id":{"Identifier":"/ids/ops.json"}}"#,
        );
        let entry = entry_for(&e, 1).unwrap();
        assert_eq!(
            (entry.identity.as_str(), entry.text.as_str()),
            ("ops", "external login needed")
        );
    }

    #[test]
    fn notifications_show_their_text() {
        let e = event(
            r#"{"Op":"notification","Notification":[{"IdentityName":"ops","Identifier":"/ids/ops.json",
                "Message":"All of the services of identity ops have timed out","Severity":"critical"}]}"#,
        );
        assert_eq!(
            entry_for(&e, 1).unwrap().text,
            "All of the services of identity ops have timed out"
        );
    }

    #[test]
    fn other_events_show_op_and_action() {
        let e = event(r#"{"Op":"identity","Action":"updated","Identifier":"/ids/x.json"}"#);
        assert_eq!(entry_for(&e, 1).unwrap().text, "identity updated");
    }

    #[test]
    fn event_log_keeps_the_newest_entries_first() {
        let log = EventLog::default();
        for i in 0..(MAX_EVENTS as u64 + 2) {
            log.push(EventEntry {
                time_ms: i,
                identity: String::new(),
                text: String::new(),
            });
        }
        let entries = log.newest_first();
        assert_eq!(entries.len(), MAX_EVENTS);
        assert_eq!(entries[0].time_ms, MAX_EVENTS as u64 + 1);
        assert_eq!(entries.last().unwrap().time_ms, 2);
    }

    #[test]
    fn journal_lines_parse_time_level_and_message() {
        let raw = concat!(
            r#"{"__REALTIME_TIMESTAMP":"1796639821572551","PRIORITY":"3","MESSAGE":"dial failed\u0007: no terminators"}"#,
            "\n",
            r#"{"__REALTIME_TIMESTAMP":"1796639821000000","MESSAGE":[1,2]}"#,
            "\n",
            "not json\n",
        );
        assert_eq!(
            parse_journal(raw),
            vec![JournalLine {
                time_ms: 1796639821572,
                level: 3,
                message: "dial failed: no terminators".into()
            }]
        );
    }

    #[test]
    fn daemon_level_in_text_overrides_journal_priority() {
        let line = |msg: &str| {
            format!(r#"{{"__REALTIME_TIMESTAMP":"1000","PRIORITY":"6","MESSAGE":"{msg}"}}"#)
        };
        let raw = [
            line("(615273)[     1126.318]    WARN ziti-sdk:channel.c:739 x"),
            line("(615273)[     1126.294]   ERROR tunnel-sdk:tunnel_tcp.c:191 y"),
            line("(615273)[     1126.000]   DEBUG ziti-sdk:a.c:1 z"),
            line("(615273)[     1126.000] VERBOSE ziti-sdk:a.c:1 z"),
            line("plain text without a level"),
        ]
        .join("\n");
        let levels: Vec<u8> = parse_journal(&raw).iter().map(|l| l.level).collect();
        assert_eq!(levels, vec![4, 3, 7, 7, 6]);
    }

    #[test]
    fn messages_with_secrets_are_left_out() {
        let shown = |message: &str| {
            let line = serde_json::json!({"__REALTIME_TIMESTAMP": "1000", "MESSAGE": message});
            parse_journal(&line.to_string()).remove(0).message
        };
        let prefix = "(1)[       10.000]   DEBUG ziti-edge-tunnel:ipc_cmd.c:270 on_cmd()";
        for secret in [
            r#"received cmd <{"Command":"SubmitMFA","Data":{"Identifier":"/ids/a.json","Code":"123456"}}"#,
            r#"received cmd <{"Command":"AddIdentity","Data":{"IdentityFilename":"a","JwtContent":"eyJh"#,
            r#"Events Message => {"Op":"mfa","ProvisioningUrl":"otpauth://totp/x?secret=ABC"}"#,
            r#"Events Message => {"Op":"mfa","RecoveryCodes":["AAAAAA"]}"#,
            r#"unable to parse '{"id": {"key" : "pem:-----BEGIN"}}' as ziti_config"#,
            r#"resp[0,len=99] = {"Success":true,"Data":{"url":"https://idp.example.com/?state=x"}}"#,
        ] {
            let text = shown(&format!("{prefix} {secret}"));
            assert_eq!(text, "[message with a password, code or token left out]");
        }
        // The secret is behind the part that would be shown.
        let long = format!("{}{}", "x".repeat(MAX_TEXT_CHARS), r#""Code":"123456""#);
        assert!(!shown(&long).starts_with('x'));
        let harmless = "MFA Status Code : 0, \"Code\" expected";
        assert_eq!(shown(harmless), harmless);
    }

    #[test]
    fn a_journal_without_access_is_an_error() {
        let line = br#"{"__REALTIME_TIMESTAMP":"1000","MESSAGE":"x"}"#;
        let hint = b"Hint: You are currently not seeing messages from other users.\n";
        assert!(readable_lines(true, b"-- No entries --\n", hint).is_err());
        assert!(readable_lines(false, b"", b"").is_err());
        assert_eq!(readable_lines(true, b"", b"\n").unwrap(), []);
        assert_eq!(readable_lines(true, line, hint).unwrap().len(), 1);
    }

    #[test]
    fn keep_up_to_drops_lines_above_the_level() {
        let l = |level| JournalLine {
            time_ms: 0,
            level,
            message: String::new(),
        };
        let kept = keep_up_to(vec![l(3), l(6), l(7), l(4)], 4, 10);
        assert_eq!(kept.iter().map(|l| l.level).collect::<Vec<_>>(), vec![3, 4]);
        assert_eq!(keep_up_to(vec![l(3), l(3), l(3)], 7, 2).len(), 2);
    }

    #[test]
    fn long_text_is_capped() {
        let text = plain(&"x".repeat(MAX_TEXT_CHARS + 5));
        assert_eq!(text.len(), MAX_TEXT_CHARS + 3);
    }
}
