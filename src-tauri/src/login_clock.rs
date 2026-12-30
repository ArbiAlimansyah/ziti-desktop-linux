//! Login times and learned login lifetimes per identity.
//!
//! The daemon does not report when an external (OIDC) login ends. The app
//! records the moment an identity leaves `NeedsExtAuth` (login) and the moment
//! it returns to it (expiry). The span between both is the learned lifetime;
//! the longest span seen is kept, because an early end (daemon restart, idle
//! timeout) can only shorten a span. A span counts only when this app run saw
//! the login start and the identity stayed active until the expiry: a login
//! that spans an app restart or a switched-off identity reports its expiry
//! late, so its span would be too long. The same holds for an expiry during
//! sleep, which is seen only after the wake. Therefore the login must have been
//! seen without a gap for some minutes before its expiry. The estimated end of
//! the current login is its start plus the learned lifetime. Both values are
//! stored in `login-times.json` next to the settings, so they survive an app
//! restart.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::atomic_file;
use crate::ipc::model::TunnelStatus;
use crate::problem_log::ProblemLog;

/// Login clock shared by the window and the event loop.
pub static LOGIN_CLOCK: LazyLock<LoginClock> = LazyLock::new(LoginClock::default);

/// Failures to save the login times.
static SAVING: ProblemLog = ProblemLog::new();

/// A longer time between two looks at a login is a gap: the computer slept, the
/// clock was changed or the app got no status. The window asks every 15 s, but
/// its timer can be slower while it is hidden.
const MAX_GAP_SECS: u64 = 120;

/// Time without a gap before an expiry counts. After a wake the daemon can
/// need some minutes to notice that the login ended during the sleep. This
/// also leaves out spans that are no lifetime (a quick re-login, a flapping
/// status).
const SETTLED_SECS: u64 = 600;

/// Current time in Unix seconds.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    /// Start of the current login, Unix seconds.
    logins: HashMap<String, u64>,
    /// Longest observed login span, seconds. Versions before 0.5.0 stored
    /// spans with sleep time in them as `lifetimes`; those are not used.
    #[serde(rename = "spans")]
    lifetimes: HashMap<String, u64>,
    #[serde(rename = "lifetimes", skip_serializing)]
    old_lifetimes: HashMap<String, u64>,
    /// Identities that had services at some time, so their user is registered.
    /// A daemon without a pending login is no proof: it reports that for a
    /// moment after each start.
    signed_in: HashSet<String>,
}

#[derive(Default)]
struct State {
    stored: Stored,
    /// Identities seen waiting for a login since the app started.
    waiting: HashMap<String, bool>,
    /// Identities whose current login started in this app run and that
    /// stayed active since; only their span becomes a lifetime.
    watched: HashSet<String>,
    /// When each identity was seen logged in: start of the time without a gap,
    /// and the last look.
    seen: HashMap<String, (u64, u64)>,
}

/// Return the start of the time without a gap up to `now`, or `None` when
/// there is a gap before `now`.
fn steady_since(seen: Option<&(u64, u64)>, now: u64) -> Option<u64> {
    let (since, last) = *seen?;
    (last..=last + MAX_GAP_SECS).contains(&now).then_some(since)
}

#[derive(Default)]
pub struct LoginClock {
    state: Mutex<State>,
    file: OnceLock<PathBuf>,
}

impl LoginClock {
    /// Load stored values from `dir` and store later changes there.
    pub fn attach(&self, dir: &Path) {
        let path = dir.join("login-times.json");
        let mut stored: Stored = fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        // A learned lifetime is proof of a login, also when it was too long.
        let known = std::mem::take(&mut stored.old_lifetimes);
        stored.signed_in.extend(known.into_keys());
        self.lock().stored = stored;
        let _ = self.file.set(path);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Return true when `identifier` was signed in at some time.
    pub fn was_signed_in(&self, identifier: &str) -> bool {
        self.lock().stored.signed_in.contains(identifier)
    }

    /// Update from a fresh status and return the estimated end per identity (Unix seconds).
    pub fn observe(&self, status: &TunnelStatus, now: u64) -> HashMap<String, u64> {
        let mut state = self.lock();
        let before = state.stored.clone();
        let present = |id: &String| status.identities.iter().any(|i| &i.identifier == id);
        state.stored.logins.retain(|id, _| present(id));
        state.stored.lifetimes.retain(|id, _| present(id));
        state.stored.signed_in.retain(|id| present(id));
        // Known users of versions that did not store this yet.
        let known: Vec<String> = state.stored.lifetimes.keys().cloned().collect();
        state.stored.signed_in.extend(known);
        state.waiting.retain(|id, _| present(id));
        state.watched.retain(|id| present(id));
        state.seen.retain(|id, _| present(id));
        for identity in &status.identities {
            let id = &identity.identifier;
            if !identity.services.is_empty() {
                state.stored.signed_in.insert(id.clone());
            }
            if !identity.active {
                state.watched.remove(id);
            }
            if identity.needs_ext_auth {
                let watched = state.watched.remove(id);
                let steady = steady_since(state.seen.remove(id).as_ref(), now)
                    .is_some_and(|since| now - since >= SETTLED_SECS);
                if let Some(start) = state.stored.logins.remove(id) {
                    let span = now.saturating_sub(start);
                    if watched && steady {
                        let best = state.stored.lifetimes.entry(id.clone()).or_default();
                        *best = (*best).max(span);
                    }
                }
                state.waiting.insert(id.clone(), true);
                continue;
            }
            let since = steady_since(state.seen.get(id), now).unwrap_or(now);
            state.seen.insert(id.clone(), (since, now));
            if state.waiting.remove(id).is_some() {
                state.stored.logins.insert(id.clone(), now);
                if identity.active {
                    state.watched.insert(id.clone());
                }
            }
        }
        let ends = state
            .stored
            .logins
            .iter()
            .filter_map(|(id, start)| Some((id.clone(), start + state.stored.lifetimes.get(id)?)))
            .collect();
        if state.stored != before {
            self.save(&state.stored);
        }
        ends
    }

    fn save(&self, stored: &Stored) {
        let Some(path) = self.file.get() else { return };
        let Ok(raw) = serde_json::to_vec(stored) else {
            return;
        };
        match atomic_file::write(path, &raw) {
            Ok(()) => SAVING.works(),
            Err(e) => {
                SAVING.failed(format!("login times not saved: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "/ids/a.json";
    const HOUR: u64 = 3600;

    fn status(needs: bool) -> TunnelStatus {
        status_with(needs, true)
    }

    fn status_with(needs: bool, active: bool) -> TunnelStatus {
        serde_json::from_value(serde_json::json!({
            "Identities": [{"Identifier": ID, "NeedsExtAuth": needs, "Active": active}]
        }))
        .unwrap()
    }

    /// Look at a valid login each minute from `from` until shortly before `to`.
    fn watch(clock: &LoginClock, from: u64, to: u64) {
        for now in (from..to).step_by(60) {
            clock.observe(&status(false), now);
        }
    }

    /// Run one full login cycle: wait, log in at `start`, expire after `span`.
    fn cycle(clock: &LoginClock, start: u64, span: u64) {
        clock.observe(&status(true), start - 10);
        watch(clock, start, start + span);
        clock.observe(&status(true), start + span);
    }

    #[test]
    fn only_an_identity_with_services_counts_as_signed_in() {
        let clock = LoginClock::default();
        // A daemon that has just started reports no pending login yet.
        clock.observe(&status(false), 100);
        clock.observe(&status(true), 110);
        assert!(!clock.was_signed_in(ID));
        let with_service: TunnelStatus = serde_json::from_value(serde_json::json!({
            "Identities": [{"Identifier": ID, "Active": true, "Services": [{"Name": "s"}]}]
        }))
        .unwrap();
        clock.observe(&with_service, 200);
        clock.observe(&status(true), 300);
        assert!(clock.was_signed_in(ID));
        clock.observe(&TunnelStatus::default(), 400);
        assert!(!clock.was_signed_in(ID), "removed identities are forgotten");
    }

    #[test]
    fn first_login_has_no_estimate() {
        let clock = LoginClock::default();
        clock.observe(&status(true), 0);
        assert!(clock.observe(&status(false), 100).is_empty());
    }

    #[test]
    fn learned_lifetime_gives_the_end_of_the_next_login() {
        let clock = LoginClock::default();
        cycle(&clock, 100, 10 * HOUR);
        let ends = clock.observe(&status(false), 50 * HOUR);
        assert_eq!(ends[ID], 60 * HOUR);
    }

    #[test]
    fn longest_span_wins_and_short_spans_are_ignored() {
        let clock = LoginClock::default();
        cycle(&clock, 100, 10 * HOUR);
        cycle(&clock, 20 * HOUR, 4 * HOUR);
        cycle(&clock, 30 * HOUR, 60);
        assert_eq!(clock.observe(&status(false), 40 * HOUR)[ID], 50 * HOUR);
    }

    #[test]
    fn an_expiry_during_sleep_teaches_no_lifetime() {
        // The daemon notices the expiry at once after the wake, or a while later.
        for noticed in [0, 60, 300] {
            let clock = LoginClock::default();
            clock.observe(&status(true), 0);
            watch(&clock, 100, 8 * HOUR);
            let wake = 72 * HOUR;
            watch(&clock, wake, wake + noticed);
            clock.observe(&status(true), wake + noticed);
            assert!(clock.lock().stored.lifetimes.is_empty(), "{noticed}");
        }
    }

    #[test]
    fn sleep_in_the_middle_of_a_login_does_not_matter() {
        let clock = LoginClock::default();
        clock.observe(&status(true), 0);
        watch(&clock, 100, HOUR);
        watch(&clock, 9 * HOUR, 10 * HOUR);
        clock.observe(&status(true), 10 * HOUR);
        assert_eq!(clock.lock().stored.lifetimes[ID], 10 * HOUR - 100);
    }

    #[test]
    fn a_clock_change_teaches_no_lifetime() {
        for new_time in [5 * HOUR, 50 * HOUR] {
            let clock = LoginClock::default();
            clock.observe(&status(true), 0);
            watch(&clock, 100, 10 * HOUR);
            clock.observe(&status(true), new_time);
            assert!(clock.lock().stored.lifetimes.is_empty(), "{new_time}");
        }
    }

    #[test]
    fn lifetimes_of_older_versions_are_dropped_but_prove_a_login() {
        let dir = std::env::temp_dir().join(format!("zd-login-old-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let old = format!(r#"{{"logins":{{"{ID}":100}},"lifetimes":{{"{ID}":259200}}}}"#);
        fs::write(dir.join("login-times.json"), old).unwrap();
        let clock = LoginClock::default();
        clock.attach(&dir);
        assert!(clock.observe(&status(false), 200).is_empty());
        assert!(clock.was_signed_in(ID));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn login_before_app_start_stays_unknown() {
        let clock = LoginClock::default();
        assert!(clock.observe(&status(false), 100).is_empty());
        clock.observe(&status(true), 10 * HOUR);
        assert!(clock.lock().stored.lifetimes.is_empty());
    }

    #[test]
    fn values_survive_an_app_restart() {
        let dir = std::env::temp_dir().join(format!("zd-login-clock-{}", std::process::id()));
        let first = LoginClock::default();
        first.attach(&dir);
        cycle(&first, 100, 8 * HOUR);
        first.observe(&status(false), 20 * HOUR);

        let second = LoginClock::default();
        second.attach(&dir);
        assert_eq!(second.observe(&status(false), 21 * HOUR)[ID], 28 * HOUR);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn login_across_an_app_restart_teaches_no_lifetime() {
        let dir = std::env::temp_dir().join(format!("zd-login-restart-{}", std::process::id()));
        let first = LoginClock::default();
        first.attach(&dir);
        first.observe(&status(true), 0);
        first.observe(&status(false), 100);

        let second = LoginClock::default();
        second.attach(&dir);
        second.observe(&status(true), 72 * HOUR);
        assert!(second.lock().stored.lifetimes.is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn login_of_a_switched_off_identity_teaches_no_lifetime() {
        let clock = LoginClock::default();
        clock.observe(&status(true), 0);
        clock.observe(&status(false), 100);
        clock.observe(&status_with(false, false), HOUR);
        clock.observe(&status_with(false, true), 30 * HOUR);
        clock.observe(&status(true), 31 * HOUR);
        assert!(clock.lock().stored.lifetimes.is_empty());
    }

    #[test]
    fn removed_identity_is_forgotten() {
        let clock = LoginClock::default();
        cycle(&clock, 100, 8 * HOUR);
        clock.observe(&TunnelStatus::default(), 9 * HOUR);
        assert!(clock.lock().stored.lifetimes.is_empty());
    }
}
