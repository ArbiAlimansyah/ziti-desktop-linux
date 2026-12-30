//! Plain text report for the help desk. The user copies it and sends it, so it
//! holds no tokens, no login pages and no addresses of services. It names the
//! identities and services.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::activity::{plain, EventEntry};
use crate::ipc::health::Health;
use crate::problem_log::Problem;
use crate::view::StatusView;

/// Most events in one report, the newest ones.
const MAX_EVENTS: usize = 50;

/// What the app knows, gathered by the command.
pub struct Facts<'a> {
    pub time: SystemTime,
    pub app_version: &'a str,
    pub update_pending: bool,
    /// Name and version of the distribution.
    pub system: Option<String>,
    pub status: Result<&'a StatusView, &'a str>,
    /// Result of the DNS check as the window gets it. It is read as JSON, so
    /// fields of a newer check need no change here.
    pub dns: Value,
    /// Last failure per connection to the tunnel.
    pub problems: Vec<Problem>,
    /// Newest first.
    pub events: &'a [EventEntry],
}

/// Return the name in the text of `/etc/os-release`.
pub fn system_name(os_release: &str) -> Option<String> {
    let value = os_release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
    Some(value.trim_matches(['"', '\'']).to_owned())
}

/// Format a time as `2026-12-30 17:05:09 UTC`, to compare it with server logs.
fn utc(time: SystemTime) -> String {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Count from 1 March of the year 0, so a leap day is the last of its year.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = era * 400 + year + u64::from(month <= 2);
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

fn health_text(health: Health) -> &'static str {
    match health {
        Health::Ok => "connected",
        Health::Disabled => "switched off",
        Health::ExtLoginExpired => "login needed",
        Health::MfaNeeded => "MFA code needed",
        Health::NoServices => "no services",
        Health::Unreachable => "no contact to the controller",
    }
}

fn dns_lines(dns: &Value, has_status: bool) -> Vec<String> {
    let state = match dns["state"].as_str() {
        Some(state) if has_status => state,
        _ => "not checked",
    };
    let helper = match dns["helperRunning"].as_bool() {
        Some(true) => "running",
        Some(false) => "not running",
        None => "unknown",
    };
    let mut lines = vec![format!("DNS check: {state}")];
    // Only counts: the names are addresses of services.
    let bypassed = dns["bypassed"].as_array().map_or(0, Vec::len);
    if bypassed > 0 {
        lines.push(format!("  names answered outside the tunnel: {bypassed}"));
    }
    match dns["notRoutedCount"].as_u64() {
        Some(count) if count > 0 => lines.push(format!("  names without a route: {count}")),
        _ => {}
    }
    for (key, label) in [("contestedBy", "other interface"), ("error", "error")] {
        if let Some(text) = dns[key].as_str() {
            lines.push(format!("  {label}: {}", plain(text)));
        }
    }
    lines.push(format!("Helper service: {helper}"));
    lines
}

pub fn text(facts: &Facts) -> String {
    let mut lines = vec![
        "Ziti Desktop support report".to_owned(),
        format!("Time: {}", utc(facts.time)),
        format!(
            "App version: {}{}",
            facts.app_version,
            if facts.update_pending {
                " (an update is installed, the app was not restarted)"
            } else {
                ""
            }
        ),
        format!(
            "System: {}",
            plain(facts.system.as_deref().unwrap_or("unknown"))
        ),
    ];
    match facts.status {
        Ok(view) => {
            lines.push(format!("Tunnel version: {}", plain(&view.daemon.version)));
            lines.push(format!("Identities: {}", view.identities.len()));
            for identity in &view.identities {
                lines.push(format!(
                    "  {}: {}, services: {}",
                    plain(&identity.name),
                    health_text(identity.health),
                    identity.services.len()
                ));
            }
        }
        Err(e) => lines.push(format!("Tunnel: {}", plain(e))),
    }
    lines.push("Last connection errors:".into());
    for problem in &facts.problems {
        lines.push(format!(
            "  {}: {}{}",
            utc(problem.since),
            plain(&problem.text),
            if problem.lasts { "" } else { " (solved)" }
        ));
    }
    if facts.problems.is_empty() {
        lines.push("  none since the app started".into());
    }
    lines.extend(dns_lines(&facts.dns, facts.status.is_ok()));
    lines.push("Last events:".into());
    for event in facts.events.iter().take(MAX_EVENTS) {
        lines.push(format!(
            "  {} {}: {}",
            utc(UNIX_EPOCH + Duration::from_millis(event.time_ms)),
            event.identity,
            event.text
        ));
    }
    if facts.events.is_empty() {
        lines.push("  none since the app started".into());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::model::TunnelStatus;
    use serde_json::json;
    use std::collections::HashMap;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn view() -> StatusView {
        let status: TunnelStatus = serde_json::from_value(json!({
            "ServiceVersion": {"Version": "v1.22.1"},
            "Identities": [
                {"Name": "laptop", "Identifier": "/ids/a.json", "Active": true, "Services": [
                    {"Name": "wiki", "Addresses": [{"HostName": "wiki.corp.example"}]}]},
                {"Name": "two\nlines", "Identifier": "/ids/b.json", "Active": true,
                    "NeedsExtAuth": true, "ExtAuthProviders": ["idp"]}
            ]
        }))
        .unwrap();
        StatusView::build(&status, &[], &HashMap::new(), &HashMap::new(), |_| false)
    }

    #[test]
    fn the_report_shows_the_state_without_addresses() {
        let view = view();
        let events = [EventEntry {
            time_ms: 1_000,
            identity: "a".into(),
            text: "router connected".into(),
        }];
        let report = text(&Facts {
            time: at(1_798_650_309),
            app_version: "0.5.0",
            update_pending: true,
            system: system_name("ID=ubuntu\nPRETTY_NAME=\"Ubuntu 24.04.3 LTS\"\n"),
            status: Ok(&view),
            dns: json!({"state": "bypassed", "helperRunning": false, "notRoutedCount": 2,
                "bypassed": [{"name": "wiki.corp.example", "address": "203.0.113.10",
                    "interface": "wlan0"}], "contestedBy": null}),
            problems: vec![Problem {
                since: at(60),
                text: "tunnel events not available: x".into(),
                lasts: false,
            }],
            events: &events,
        });
        assert_eq!(
            report,
            "Ziti Desktop support report\n\
             Time: 2026-12-30 17:05:09 UTC\n\
             App version: 0.5.0 (an update is installed, the app was not restarted)\n\
             System: Ubuntu 24.04.3 LTS\n\
             Tunnel version: v1.22.1\n\
             Identities: 2\n  \
             laptop: connected, services: 1\n  \
             twolines: login needed, services: 0\n\
             Last connection errors:\n  \
             1970-01-01 00:01:00 UTC: tunnel events not available: x (solved)\n\
             DNS check: bypassed\n  \
             names answered outside the tunnel: 1\n  \
             names without a route: 2\n\
             Helper service: not running\n\
             Last events:\n  \
             1970-01-01 00:00:01 UTC a: router connected"
        );
    }

    #[test]
    fn the_report_works_without_the_tunnel() {
        let report = text(&Facts {
            time: at(0),
            app_version: "0.5.0",
            update_pending: false,
            system: None,
            status: Err("the tunnel does not answer"),
            // A check without names says nothing here.
            dns: json!({"state": "idle", "helperRunning": true}),
            problems: Vec::new(),
            events: &[],
        });
        for line in [
            "System: unknown",
            "Tunnel: the tunnel does not answer",
            "DNS check: not checked",
            "Helper service: running",
        ] {
            assert!(report.lines().any(|l| l == line), "{line}: {report}");
        }
    }

    #[test]
    fn a_failed_check_shows_its_error() {
        let dns = json!({"state": "failed", "error": "no system bus", "helperRunning": null});
        assert_eq!(
            dns_lines(&dns, true),
            [
                "DNS check: failed",
                "  error: no system bus",
                "Helper service: unknown"
            ]
        );
    }

    #[test]
    fn times_are_right_around_leap_days() {
        for (secs, expected) in [
            (951_782_400, "2000-02-29 00:00:00 UTC"),
            (1_709_251_199, "2024-02-29 23:59:59 UTC"),
            (1_709_251_200, "2024-03-01 00:00:00 UTC"),
            (1_798_761_599, "2026-12-31 23:59:59 UTC"),
            (1_798_761_600, "2027-01-01 00:00:00 UTC"),
        ] {
            assert_eq!(utc(at(secs)), expected);
        }
    }
}
