//! Desktop notice for names that bypass the tunnel. The window decides when to
//! ask for it, because it repeats each bad check first.

use std::sync::Mutex;

use crate::dns::check::DnsState;
use crate::ipc::events::{clean, Notice, NoticeKind};

/// State of the last notice; `None` after a good check.
#[derive(Default)]
pub struct DnsAlert(Mutex<Option<DnsState>>);

impl DnsAlert {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<DnsState>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start over after a good check, so the next problem gives a notice again.
    pub fn follow(&self, state: DnsState) {
        if matches!(state, DnsState::Ok | DnsState::Idle) {
            *self.lock() = None;
        }
    }

    /// Return the notice for the result of a check when its state is a problem
    /// and not the one of the last notice.
    pub fn notice(&self, state: DnsState, contested_by: Option<&str>) -> Option<Notice> {
        self.follow(state);
        let (title, body) = match state {
            DnsState::Bypassed => (
                "Some addresses bypass the Tunnel",
                "The network answered for names of the Tunnel, so sites can time out or refuse you."
                    .to_owned(),
            ),
            DnsState::Contested => (
                "Another connection handles addresses of the Tunnel",
                format!(
                    "The interface {} claims the same names. If it belongs to another VPN, switch that off when a service does not answer.",
                    clean(contested_by.unwrap_or("of another program"))
                ),
            ),
            _ => return None,
        };
        let last = self.lock().replace(state);
        (last != Some(state)).then(|| Notice {
            kind: NoticeKind::Dns,
            title: title.into(),
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_problem_gives_one_notice_until_the_check_is_good() {
        let alert = DnsAlert::default();
        assert!(alert.notice(DnsState::Bypassed, None).is_some());
        assert!(alert.notice(DnsState::Bypassed, None).is_none());
        assert!(alert.notice(DnsState::Contested, None).is_some());
        // Not enough to say that the problem is over.
        alert.follow(DnsState::NotRouted);
        assert!(alert.notice(DnsState::Contested, None).is_none());
        alert.follow(DnsState::Ok);
        assert!(alert.notice(DnsState::Contested, None).is_some());
    }

    #[test]
    fn a_contested_name_shows_the_interface() {
        let notice = DnsAlert::default().notice(DnsState::Contested, Some("wg0"));
        assert!(notice.unwrap().body.contains("interface wg0 claims"));
    }

    #[test]
    fn other_states_give_no_notice() {
        for state in [
            DnsState::Ok,
            DnsState::Idle,
            DnsState::Unsupported,
            DnsState::NotRouted,
        ] {
            assert_eq!(DnsAlert::default().notice(state, None), None);
        }
    }
}
