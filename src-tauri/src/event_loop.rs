//! Event socket loop: activity log, desktop notices and refresh signals to
//! the window.

use crate::activity;
use crate::ipc::client::{connect_events, Client, DEFAULT_COMMAND_SOCKET};
use crate::ipc::contact::Contact;
use crate::ipc::events::{
    changes_view, notice_for, read_events, Notice, NoticePrefs, Throttle, DEFAULT_EVENT_SOCKET,
};
use crate::ipc::model::{Event, TunnelStatus};
use crate::login_clock::{unix_now, LOGIN_CLOCK};
use crate::login_flow::fresh_status;
use crate::login_gate::LOGIN_GATE;
use crate::pause_control;
use crate::problem_log::ProblemLog;
use crate::prompts::Prompts;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tauri::Emitter;
use tauri_plugin_notification::NotificationExt;

/// Tunnel events of this app session, filled by the event thread.
pub static EVENT_LOG: LazyLock<activity::EventLog> = LazyLock::new(Default::default);

/// Notice switches from the settings page.
pub static NOTICE_PREFS: NoticePrefs = NoticePrefs::new();

/// Which identities have lost their controller.
pub static CONTACT: LazyLock<Contact> = LazyLock::new(Default::default);

/// Failures of the connection to the event socket.
pub static EVENT_LINK: ProblemLog = ProblemLog::new();

/// Failures to read the status.
pub static STATUS_LINK: ProblemLog = ProblemLog::new();

/// Failures to show a notice.
static NOTICES: ProblemLog = ProblemLog::new();

/// Shortest gap between two notices of the same kind for one identity.
const NOTICE_GAP: Duration = Duration::from_secs(30);

/// Shortest gap between two status reads after events.
const REFRESH_GAP: Duration = Duration::from_secs(1);

/// Wait time before a new connection attempt after the daemon went away.
const RECONNECT_GAP: Duration = Duration::from_secs(5);

/// Read a fresh status and note a failure for the support.
pub fn read_status(client: &Client) -> Result<TunnelStatus, String> {
    let status = fresh_status(client);
    match &status {
        Ok(_) => STATUS_LINK.works(),
        Err(e) => {
            STATUS_LINK.failed(format!("tunnel status not available: {e}"));
        }
    }
    status
}

/// Follow the event socket, show a notice for relevant events and tell the
/// window to refresh. Reconnects after the daemon restarts.
pub fn follow_events(app: AppHandle) {
    let (wake, wakes) = channel();
    let handle = app.clone();
    std::thread::spawn(move || {
        let mut prompts = Prompts::default();
        let mut failed = false;
        run_after(&wakes, REFRESH_GAP, RECONNECT_GAP, || {
            let read = refresh(&handle, &mut prompts);
            // While reads fail the window retries on its own.
            if read || !failed {
                let _ = handle.emit("tunnel-event", ());
            }
            failed = !read;
            read
        });
    });
    loop {
        match connect_events(Path::new(DEFAULT_EVENT_SOCKET)) {
            Ok(stream) => {
                EVENT_LINK.works();
                // Events before this connection were missed.
                let _ = wake.send(());
                let mut notices = Throttle::new(NOTICE_GAP);
                let end = read_events(stream, |event| {
                    handle_event(&app, &event, &mut notices, &wake)
                });
                CONTACT.forget_all();
                EVENT_LINK.failed(match end {
                    Ok(()) => "the tunnel closed the event connection".into(),
                    Err(e) => format!("tunnel events ended: {e}"),
                });
            }
            Err(e) => {
                EVENT_LINK.failed(format!("tunnel events not available: {e}"));
            }
        }
        std::thread::sleep(RECONNECT_GAP);
    }
}

/// Call `run` for each wake, with `gap` between two calls. Wakes during the gap
/// give one call at its end, so the last one of a burst is never lost. When
/// `run` returns false it is called again after `retry`, also without a wake.
/// Returns when the senders are gone.
fn run_after(wakes: &Receiver<()>, gap: Duration, retry: Duration, mut run: impl FnMut() -> bool) {
    let mut done = true;
    loop {
        let wake = if done {
            wakes.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            wakes.recv_timeout(retry)
        };
        if wake == Err(RecvTimeoutError::Disconnected) {
            return;
        }
        while wakes.try_recv().is_ok() {}
        done = run();
        std::thread::sleep(gap);
    }
}

/// Log one event, show its notice when allowed and ask for a refresh.
fn handle_event(app: &AppHandle, event: &Event, notices: &mut Throttle, wake: &Sender<()>) {
    let now = Instant::now();
    if let Some(entry) = activity::entry_for(event, activity::now_ms()) {
        EVENT_LOG.push(entry);
        let _ = app.emit("activity", ());
    }
    CONTACT.follow(event, now);
    if let Some(notice) = notice_for(event) {
        let key = format!(
            "{}|{}",
            notice.title,
            event.identity_id().unwrap_or_default()
        );
        if notices.allow(&key, now) {
            show(app, &notice);
        }
    }
    if changes_view(event) {
        let _ = wake.send(());
    }
}

/// Read the status after events: record logins and expiries and tell the user
/// about a needed sign-in. This also runs while the window is closed. Returns
/// false when the status could not be read.
fn refresh(app: &AppHandle, prompts: &mut Prompts) -> bool {
    let status = read_status(&Client::new(DEFAULT_COMMAND_SOCKET));
    if let Ok(status) = &status {
        LOGIN_CLOCK.observe(status, unix_now());
        CONTACT.forget_inactive(status);
        pause_control::follow_status(app, status);
        let now = Instant::now();
        let notices = prompts.update(status, |id| {
            LOGIN_CLOCK.was_signed_in(id) && !LOGIN_GATE.is_open(id, now)
        });
        for notice in notices {
            show(app, &notice);
        }
    }
    status.is_ok()
}

/// Show a desktop notice, unless the user has switched its kind off.
pub fn show(app: &AppHandle, notice: &Notice) {
    if !NOTICE_PREFS.allows(notice.kind) {
        return;
    }
    let shown = app
        .notification()
        .builder()
        .title(&notice.title)
        .body(&notice.body)
        .show();
    match shown {
        Ok(()) => NOTICES.works(),
        Err(e) => {
            NOTICES.failed(format!("desktop notice not shown: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_gives_a_first_and_a_last_run() {
        let (wake, wakes) = channel();
        let (run, runs) = channel();
        let worker = std::thread::spawn(move || {
            let gap = Duration::from_millis(200);
            run_after(&wakes, gap, gap, || {
                run.send(Instant::now()).unwrap();
                true
            });
        });
        let wait = Duration::from_secs(5);
        wake.send(()).unwrap();
        let first = runs.recv_timeout(wait).unwrap();
        for _ in 0..5 {
            wake.send(()).unwrap();
        }
        let last_wake = Instant::now();
        let second = runs.recv_timeout(wait).unwrap();
        assert!(second >= last_wake);
        assert!(second - first >= Duration::from_millis(200));
        drop(wake);
        worker.join().unwrap();
        assert!(runs.recv().is_err(), "one run covers the whole burst");
    }

    #[test]
    fn a_failed_run_is_repeated_without_a_new_wake() {
        let (wake, wakes) = channel();
        let (run, runs) = channel();
        let worker = std::thread::spawn(move || {
            let mut count = 0;
            let short = Duration::from_millis(10);
            run_after(&wakes, short, short, || {
                count += 1;
                run.send(count).unwrap();
                count == 3
            });
        });
        wake.send(()).unwrap();
        let wait = Duration::from_secs(5);
        for expected in 1..=3 {
            assert_eq!(runs.recv_timeout(wait), Ok(expected));
        }
        assert!(runs.recv_timeout(Duration::from_millis(200)).is_err());
        drop(wake);
        worker.join().unwrap();
    }
}
