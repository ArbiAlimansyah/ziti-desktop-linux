//! Wake and unlock signals from systemd-logind, forwarded to the daemon as
//! `StatusChange`. The daemon has no own sleep or lock detection; without
//! these reports an MFA posture check with `--wake` or `--unlock` never asks
//! for a new code.

use crate::ipc::client::Request;
use std::time::Duration;

/// Wait before a watcher that ended starts again. It doubles up to the longest
/// one, so a system without logind is not asked all the time.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const FIRST_WAIT: Duration = Duration::from_secs(5);
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const LONGEST_WAIT: Duration = Duration::from_secs(600);

/// Return the wait after a watcher ran for `ran`, with the wait before that run.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn next_wait(before: Duration, ran: Duration) -> Duration {
    if ran > LONGEST_WAIT {
        FIRST_WAIT
    } else {
        (before * 2).min(LONGEST_WAIT)
    }
}

/// A logind signal that matters for MFA posture checks.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // logind exists only on Linux
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    /// `PrepareForSleep` with its argument: true before sleep, false after wake.
    PrepareForSleep(bool),
    /// New value of the session property `LockedHint`.
    LockedHint(bool),
}

/// Map a logind signal to the daemon request, or `None` for a signal the
/// daemon does not need (going to sleep, locking the screen).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn status_change(event: PowerEvent) -> Option<Request> {
    match event {
        PowerEvent::PrepareForSleep(false) => Some(Request::StatusChange {
            woke: true,
            unlocked: false,
        }),
        PowerEvent::LockedHint(false) => Some(Request::StatusChange {
            woke: false,
            unlocked: true,
        }),
        PowerEvent::PrepareForSleep(true) | PowerEvent::LockedHint(true) => None,
    }
}

#[cfg(target_os = "linux")]
mod logind {
    use super::PowerEvent;
    use std::collections::HashMap;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    const SERVICE: &str = "org.freedesktop.login1";

    /// Call `on_event` for each wake from sleep until the system bus closes.
    pub fn watch_sleep(on_event: impl Fn(PowerEvent)) -> zbus::Result<()> {
        let conn = Connection::system()?;
        let proxy = Proxy::new(
            &conn,
            SERVICE,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )?;
        for message in proxy.receive_signal("PrepareForSleep")? {
            let (start,): (bool,) = message.body().deserialize()?;
            on_event(PowerEvent::PrepareForSleep(start));
        }
        Ok(())
    }

    /// Call `on_event` for each change of `LockedHint` of the session that
    /// runs the app, until the system bus closes. logind emits the signal on
    /// the real session object path, never on the `auto` alias, so the alias
    /// is resolved first with `GetSession`. For a process outside a session
    /// scope (an autostarted app), `auto` resolves to the display session of
    /// the user.
    pub fn watch_lock(on_event: impl Fn(PowerEvent)) -> zbus::Result<()> {
        let conn = Connection::system()?;
        let manager = Proxy::new(
            &conn,
            SERVICE,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )?;
        let session: OwnedObjectPath = manager.call("GetSession", &("auto",))?;
        let proxy = Proxy::new(&conn, SERVICE, session, "org.freedesktop.DBus.Properties")?;
        for message in proxy.receive_signal("PropertiesChanged")? {
            let (interface, changed, _invalidated): (
                String,
                HashMap<String, OwnedValue>,
                Vec<String>,
            ) = message.body().deserialize()?;
            if interface != "org.freedesktop.login1.Session" {
                continue;
            }
            if let Some(locked) = changed
                .get("LockedHint")
                .and_then(|v| bool::try_from(v).ok())
            {
                on_event(PowerEvent::LockedHint(locked));
            }
        }
        Ok(())
    }
}

/// Run `watch` again and again: it ends when the bus closes, or at once when
/// logind does not know the session yet.
#[cfg(target_os = "linux")]
fn keep_watching(what: &str, watch: impl Fn() -> zbus::Result<()>) {
    let mut wait = FIRST_WAIT / 2;
    loop {
        let start = std::time::Instant::now();
        let end = match watch() {
            Ok(()) => "the system bus closed".into(),
            Err(e) => e.to_string(),
        };
        wait = next_wait(wait, start.elapsed());
        eprintln!("{what} stopped, next try in {} s: {end}", wait.as_secs());
        std::thread::sleep(wait);
    }
}

/// Start the logind watchers; each forwards wake and unlock to `send`, on a
/// thread of its own, so a slow daemon does not hold up the next signal.
pub fn watch(send: impl Fn(Request) + Clone + Send + 'static) {
    #[cfg(target_os = "linux")]
    {
        let forward = move |event| {
            if let Some(request) = status_change(event) {
                let send = send.clone();
                std::thread::spawn(move || send(request));
            }
        };
        let on_sleep = forward.clone();
        std::thread::spawn(move || {
            keep_watching("wake detection", || logind::watch_sleep(&on_sleep));
        });
        std::thread::spawn(move || {
            keep_watching("unlock detection", || logind::watch_lock(&forward));
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_and_unlock_become_status_changes() {
        assert_eq!(
            status_change(PowerEvent::PrepareForSleep(false)),
            Some(Request::StatusChange {
                woke: true,
                unlocked: false
            })
        );
        assert_eq!(
            status_change(PowerEvent::LockedHint(false)),
            Some(Request::StatusChange {
                woke: false,
                unlocked: true
            })
        );
    }

    #[test]
    fn a_failing_watcher_waits_longer_each_time() {
        let failed = Duration::from_millis(10);
        let mut wait = next_wait(FIRST_WAIT / 2, failed);
        assert_eq!(wait, FIRST_WAIT);
        for _ in 0..20 {
            wait = next_wait(wait, failed);
        }
        assert_eq!(wait, LONGEST_WAIT);
        // It worked for hours before the bus closed.
        assert_eq!(next_wait(wait, LONGEST_WAIT * 10), FIRST_WAIT);
    }

    #[test]
    fn sleep_and_lock_send_nothing() {
        assert_eq!(status_change(PowerEvent::PrepareForSleep(true)), None);
        assert_eq!(status_change(PowerEvent::LockedHint(true)), None);
    }
}
