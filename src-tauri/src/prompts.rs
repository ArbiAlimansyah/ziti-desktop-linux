//! Notices for identities that need the user: a new sign-in or an MFA code.
//!
//! They come from the status, not from the events of the daemon. An event that
//! was sent before the app connected is lost, for example during the boot.

use std::collections::HashSet;

use crate::ipc::events::{clean, identity_name, Notice, NoticeKind};
use crate::ipc::model::{Identity, TunnelStatus};
use crate::mfa::MfaView;

/// Longest time before the end of an MFA code to warn about it. The daemon
/// reports a code that ends at the same time, so the status is read then.
const ENDING_SECS: i64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Prompt {
    SignIn,
    CodeEnding,
    Code,
}

impl Prompt {
    fn is_needed(self, identity: &Identity) -> bool {
        match self {
            Prompt::SignIn => identity.needs_ext_auth,
            Prompt::CodeEnding => {
                let left = identity.mfa_min_timeout_rem.unwrap_or(-1);
                let whole = identity.mfa_min_timeout.unwrap_or(-1);
                identity.mfa_enabled && left > 0 && left <= (whole / 2).min(ENDING_SECS)
            }
            Prompt::Code => {
                let mfa = MfaView::from(identity);
                // After a wake or an unlock only the posture check asks.
                mfa.needed || (mfa.enabled && mfa.posture_failing)
            }
        }
    }

    fn notice(self, identity: &Identity) -> Notice {
        let (title, text) = match self {
            Prompt::SignIn => (
                "Sign-in needed",
                "the login has ended, services are paused until you sign in again in Ziti Desktop.",
            ),
            Prompt::CodeEnding => (
                "MFA code ends soon",
                "enter a new code in Ziti Desktop within a few minutes, or services stop.",
            ),
            // Without MFA on this computer the daemon does not say whether the
            // user has to set it up or has done so on another one.
            Prompt::Code if !identity.mfa_enabled => (
                "MFA needed",
                "open Ziti Desktop to set up MFA or to enter a code.",
            ),
            Prompt::Code => (
                "MFA code needed",
                "enter a code in Ziti Desktop to use the services.",
            ),
        };
        let name = match identity.name.as_str() {
            "" => identity_name(Some(&identity.identifier)),
            name => clean(name),
        };
        Notice {
            kind: NoticeKind::SignIn,
            title: title.into(),
            body: format!("{name}: {text}"),
        }
    }
}

/// What each identity waits for. It is kept while the daemon is away, so a
/// restart of the daemon does not repeat a notice.
#[derive(Default)]
pub struct Prompts(HashSet<(String, Prompt)>);

impl Prompts {
    /// Compare with a fresh status and return the notices for new needs. A
    /// sign-in gives one only when `sign_in_ended` returns true for the
    /// identity: it was signed in before, and the user does not sign in right
    /// now.
    pub fn update(
        &mut self,
        status: &TunnelStatus,
        sign_in_ended: impl Fn(&str) -> bool,
    ) -> Vec<Notice> {
        let mut notices = Vec::new();
        // An identity that is off keeps its state: the app switches it off and
        // on for a login.
        for identity in status.identities.iter().filter(|i| i.active) {
            for prompt in [Prompt::SignIn, Prompt::CodeEnding, Prompt::Code] {
                let key = (identity.identifier.clone(), prompt);
                if prompt.is_needed(identity) {
                    let is_new = self.0.insert(key);
                    let is_expected =
                        prompt == Prompt::SignIn && !sign_in_ended(&identity.identifier);
                    if is_new && !is_expected {
                        notices.push(prompt.notice(identity));
                    }
                } else if !identity.services.is_empty() {
                    // Without services this proves nothing: a daemon that has
                    // just started needs a moment to ask.
                    self.0.remove(&key);
                }
            }
        }
        notices
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::model::{PostureCheck, Service};

    fn identity(name: &str) -> Identity {
        Identity {
            name: name.into(),
            identifier: format!("/ids/{name}.json"),
            active: true,
            ..Default::default()
        }
    }

    fn signed_in(name: &str) -> Identity {
        Identity {
            services: vec![Service::default()],
            ..identity(name)
        }
    }

    fn waiting(name: &str) -> Identity {
        Identity {
            needs_ext_auth: true,
            ..identity(name)
        }
    }

    /// Return the titles and names of the notices.
    fn look(prompts: &mut Prompts, identities: Vec<Identity>) -> Vec<String> {
        look_with(prompts, identities, |_| true)
    }

    fn look_with(
        prompts: &mut Prompts,
        identities: Vec<Identity>,
        sign_in_ended: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let status = TunnelStatus {
            identities,
            ..Default::default()
        };
        prompts
            .update(&status, sign_in_ended)
            .into_iter()
            .map(|n| format!("{}, {}", n.title, n.body.split(':').next().unwrap()))
            .collect()
    }

    #[test]
    fn a_login_that_ended_before_the_app_connected_gives_a_notice() {
        let mut prompts = Prompts::default();
        assert_eq!(
            look(&mut prompts, vec![waiting("a"), signed_in("b")]),
            ["Sign-in needed, a"]
        );
        assert!(look(&mut prompts, vec![waiting("a"), signed_in("b")]).is_empty());
    }

    #[test]
    fn each_identity_gets_its_own_notice() {
        let mut prompts = Prompts::default();
        look(&mut prompts, vec![signed_in("a"), signed_in("b")]);
        assert_eq!(
            look(&mut prompts, vec![waiting("a"), waiting("b")]),
            ["Sign-in needed, a", "Sign-in needed, b"]
        );
    }

    #[test]
    fn a_restarted_daemon_does_not_repeat_the_notice() {
        let mut prompts = Prompts::default();
        look(&mut prompts, vec![waiting("a")]);
        // The daemon has just started and does not know about the login yet.
        assert!(look(&mut prompts, vec![identity("a")]).is_empty());
        assert!(look(&mut prompts, vec![waiting("a")]).is_empty());
        // After a login the next end counts again.
        look(&mut prompts, vec![signed_in("a")]);
        assert_eq!(
            look(&mut prompts, vec![waiting("a")]),
            ["Sign-in needed, a"]
        );
    }

    #[test]
    fn a_restarted_daemon_that_lost_the_login_gives_a_notice() {
        let mut prompts = Prompts::default();
        look(&mut prompts, vec![signed_in("a")]);
        look(&mut prompts, vec![identity("a")]);
        assert_eq!(
            look(&mut prompts, vec![waiting("a")]),
            ["Sign-in needed, a"]
        );
    }

    #[test]
    fn an_expected_sign_in_gives_no_notice() {
        let mut prompts = Prompts::default();
        look(&mut prompts, vec![signed_in("a")]);
        let expected = |_: &str| false;
        assert!(look_with(&mut prompts, vec![waiting("a")], expected).is_empty());
        // The user gave up; the window still shows the state.
        assert!(look(&mut prompts, vec![waiting("a")]).is_empty());
    }

    #[test]
    fn an_identity_that_is_off_is_left_alone() {
        let mut prompts = Prompts::default();
        look(&mut prompts, vec![signed_in("a")]);
        let off = Identity {
            active: false,
            ..waiting("a")
        };
        assert!(look(&mut prompts, vec![off]).is_empty());
        assert_eq!(
            look(&mut prompts, vec![waiting("a")]),
            ["Sign-in needed, a"]
        );
    }

    #[test]
    fn a_code_is_asked_for_also_during_a_sign_in() {
        let mut prompts = Prompts::default();
        let expected = |_: &str| false;
        look_with(&mut prompts, vec![waiting("a")], expected);
        let mut code = identity("a");
        code.mfa_needed = true;
        assert_eq!(
            look_with(&mut prompts, vec![code.clone()], expected),
            ["MFA needed, a"]
        );
        assert!(look_with(&mut prompts, vec![code.clone()], expected).is_empty());
        code.mfa_enabled = true;
        assert_eq!(
            look_with(&mut Prompts::default(), vec![code], expected),
            ["MFA code needed, a"]
        );
    }

    #[test]
    fn a_failing_posture_check_asks_for_a_code_only_with_mfa() {
        let mut failing = signed_in("a");
        failing.services[0].posture_checks = vec![PostureCheck {
            query_type: "MFA".into(),
            is_passing: Some(false),
        }];
        assert!(look(&mut Prompts::default(), vec![failing.clone()]).is_empty());
        failing.mfa_enabled = true;
        assert_eq!(
            look(&mut Prompts::default(), vec![failing]),
            ["MFA code needed, a"]
        );
    }

    #[test]
    fn a_code_that_ends_soon_gives_one_warning() {
        let with_time = |left: i64, whole: i64| Identity {
            mfa_enabled: true,
            mfa_min_timeout_rem: Some(left),
            mfa_min_timeout: Some(whole),
            ..signed_in("a")
        };
        let mut prompts = Prompts::default();
        assert!(look(&mut prompts, vec![with_time(301, 3600)]).is_empty());
        assert_eq!(
            look(&mut prompts, vec![with_time(300, 3600)]),
            ["MFA code ends soon, a"]
        );
        assert!(look(&mut prompts, vec![with_time(120, 3600)]).is_empty());
        look(&mut prompts, vec![with_time(3600, 3600)]);
        assert_eq!(look(&mut prompts, vec![with_time(300, 3600)]).len(), 1);
        // A new code with a short timeout is no reason for a warning.
        let mut prompts = Prompts::default();
        assert!(look(&mut prompts, vec![with_time(240, 240)]).is_empty());
        assert_eq!(look(&mut prompts, vec![with_time(120, 240)]).len(), 1);
        // No timeout.
        assert!(look(&mut Prompts::default(), vec![with_time(-1, -1)]).is_empty());
    }

    #[test]
    fn the_name_of_the_status_is_shown_and_made_safe() {
        let mut named = waiting("a");
        named.name = "<b>ops".into();
        let status = TunnelStatus {
            identities: vec![named],
            ..Default::default()
        };
        let body = &Prompts::default().update(&status, |_| true)[0].body;
        assert!(body.starts_with("&lt;b&gt;ops: "), "{body}");
    }
}
