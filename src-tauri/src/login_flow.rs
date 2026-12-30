//! Sequences of daemon commands that start a browser login, restart an
//! identity or add one. The Tauri commands call them and open the returned
//! URL.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::identities::check_known;
use crate::ipc::client::{Client, Request};
use crate::ipc::model::{is_authenticated, IdentityInfo, TunnelStatus};
use crate::login;
use crate::login_gate::{LoginGate, OPEN_BROWSER_WINDOW, OPEN_LOGIN_WINDOW};
use crate::pause::lock_switching;

/// Longest waits of the sequences; the tests use shorter ones.
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// Until a restarted or added identity offers its login.
    pub login: Duration,
    /// To retry switching a restarted identity back on.
    pub switch_on: Duration,
    /// Between two attempts.
    pub step: Duration,
}

pub const WAITS: Waits = Waits {
    login: Duration::from_secs(15),
    switch_on: Duration::from_secs(3),
    step: Duration::from_millis(500),
};

/// Read a fresh daemon status.
pub fn fresh_status(client: &Client) -> Result<TunnelStatus, String> {
    client.status().map_err(|e| e.to_string())
}

/// Return true when the login of `identifier` still waits in the browser. The
/// daemon clears `NeedsExtAuth` when the controller accepts the login, but
/// not when the identity is switched off and on. An identity that is not
/// listed is a registration in progress. `ListIdentities` answers only on
/// newer daemons.
fn login_is_open(status: Option<&TunnelStatus>, infos: &[IdentityInfo], identifier: &str) -> bool {
    let accepted = status
        .and_then(|s| s.active_identity(identifier).ok())
        .is_some_and(|i| !i.needs_ext_auth);
    !accepted && !is_authenticated(infos, identifier)
}

/// Start the external login of one identity and return the login URL of the
/// daemon. The arguments must match an active identity with an expired or
/// running external login in a fresh status.
pub fn start_external_login(
    client: &Client,
    gate: &LoginGate,
    waits: Waits,
    identifier: &str,
    provider: Option<&str>,
) -> Result<String, String> {
    let status = fresh_status(client)?;
    let infos = client.list_identities(&status).unwrap_or_default();
    let refreshable = is_authenticated(&infos, identifier)
        && matches!(client.login_expiry(identifier), Ok(Some(_)));
    login::check_login_request(&status, identifier, provider, refreshable)?;
    gate.start(identifier, Instant::now(), OPEN_LOGIN_WINDOW, |other| {
        login_is_open(Some(&status), &infos, other)
    })?;
    let login_url = if refreshable {
        client
            .external_auth(identifier, provider)
            .map_err(|e| e.to_string())
    } else {
        restart_login(client, waits, identifier, provider)
    }?;
    browser_opens(gate, identifier);
    Ok(login_url)
}

/// Count the time of an open login from now on. Its own start always passes.
fn browser_opens(gate: &LoginGate, identifier: &str) {
    let _ = gate.start(identifier, Instant::now(), OPEN_BROWSER_WINDOW, |_| false);
}

/// Switch an identity off and on, then start its external login. The tunnel
/// opens the login at the controller when the identity starts, and the
/// controller drops that open login after a while. A browser login that ends
/// after this point fails with `Unauthorized`. The restart opens a new login
/// at the controller right before the browser opens.
fn restart_login(
    client: &Client,
    waits: Waits,
    identifier: &str,
    provider: Option<&str>,
) -> Result<String, String> {
    restart_identity(client, waits, identifier)?;
    login::retry_until(Instant::now() + waits.login, waits.step, || {
        let status = fresh_status(client)?;
        let waiting = status
            .identities
            .iter()
            .any(|i| i.identifier == identifier && i.active && i.needs_ext_auth);
        if !waiting {
            return Ok(None);
        }
        client
            .external_auth(identifier, provider)
            .map(Some)
            .map_err(|e| e.to_string())
    })
}

/// Switch an identity off and back on. The switch lock keeps a pause from
/// running between the two commands, and the status is read under the lock, so
/// the `on` cannot undo a pause that ran before. The daemon can still run an
/// `off` that got no reply in time, so the `on` follows a failed `off` too. A
/// refused `on` is retried, because a failed restart must not leave the
/// identity off.
fn restart_identity(client: &Client, waits: Waits, identifier: &str) -> Result<(), String> {
    let switch = |on| {
        client
            .send(&Request::IdentityOnOff {
                identifier: identifier.into(),
                on,
            })
            .map_err(|e| e.to_string())
    };
    let _switching = lock_switching();
    fresh_status(client)?.active_identity(identifier)?;
    let off = switch(false);
    let on = login::retry_until(Instant::now() + waits.switch_on, waits.step, || {
        switch(true).map(|_| Some(()))
    });
    off?;
    on.map_err(|e| format!("could not switch the identity back on: {e}"))
}

/// Remove one identity, which must be in a fresh status.
pub fn remove_identity(client: &Client, gate: &LoginGate, identifier: &str) -> Result<(), String> {
    let _switching = lock_switching();
    check_known(&fresh_status(client)?, identifier)?;
    client
        .send(&Request::RemoveIdentity {
            identifier: identifier.into(),
        })
        .map_err(|e| e.to_string())?;
    // Nobody can finish its login any more, so it must not block the next one.
    gate.release(identifier);
    Ok(())
}

/// Claim the single browser login for `key` during `window`.
fn claim_login(
    client: &Client,
    gate: &LoginGate,
    key: &str,
    window: Duration,
) -> Result<(), String> {
    let status = fresh_status(client).ok();
    let infos = status
        .as_ref()
        .and_then(|status| client.list_identities(status).ok())
        .unwrap_or_default();
    gate.start(key, Instant::now(), window, |other| {
        login_is_open(status.as_ref(), &infos, other)
    })
}

/// Register a new identity at the controller and return its identifier and
/// login URL.
pub fn enroll_new_identity(
    client: &Client,
    gate: &LoginGate,
    name: &str,
    url: &str,
    provider: Option<&str>,
) -> Result<(String, String), String> {
    // The daemon names the identity file only in its reply.
    let pending = format!("new:{name}");
    claim_login(client, gate, &pending, OPEN_BROWSER_WINDOW)?;
    let reply = client.enroll_by_url(name, url, provider);
    gate.release(&pending);
    let (identifier, login_url) = reply.map_err(|e| e.to_string())?;
    claim_login(client, gate, &identifier, OPEN_BROWSER_WINDOW)?;
    Ok((identifier, login_url))
}

/// Add an identity that exists at the controller and return its identifier and
/// login URL.
pub fn add_known_identity(
    client: &Client,
    gate: &LoginGate,
    waits: Waits,
    name: String,
    url: String,
    provider: Option<&str>,
) -> Result<(String, String), String> {
    let file = format!("{name}.json");
    client
        .send(&Request::AddIdentityByUrl {
            file_name: name,
            url,
            provider: None,
            enroll: false,
        })
        .map_err(|e| e.to_string())?;
    sign_in_added(client, gate, waits, &file, provider).map_err(|e| {
        format!("The identity was added, but the sign-in did not start: {e}. Use its login button.")
    })
}

/// Wait until the daemon asks the added identity to sign in, then start it.
/// Without a `provider` the first one that the controller offers is used, like
/// the login button does.
fn sign_in_added(
    client: &Client,
    gate: &LoginGate,
    waits: Waits,
    file: &str,
    provider: Option<&str>,
) -> Result<(String, String), String> {
    let (identifier, offered) =
        login::retry_until(Instant::now() + waits.login, waits.step, || {
            Ok(fresh_status(client)?
                .identities
                .into_iter()
                .find(|i| {
                    Path::new(&i.identifier).file_name() == Some(file.as_ref())
                        && i.active
                        && i.needs_ext_auth
                })
                .map(|i| (i.identifier, i.ext_auth_providers.into_iter().next())))
        })?;
    let provider = provider.map(str::to_owned).or(offered);
    claim_login(client, gate, &identifier, OPEN_LOGIN_WINDOW)?;
    match client.external_auth(&identifier, provider.as_deref()) {
        Ok(login_url) => {
            browser_opens(gate, &identifier);
            Ok((identifier, login_url))
        }
        Err(e) => {
            gate.release(&identifier);
            Err(e.to_string())
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::ipc::fake_daemon::{identity, FakeDaemon, LOGIN_URL};

    const A: &str = "/ids/a.json";
    const B: &str = "/ids/b.json";
    const URL: &str = "https://ziti.example.com/";
    const SHORT: Waits = Waits {
        login: Duration::from_millis(100),
        switch_on: Duration::from_millis(100),
        step: Duration::from_millis(5),
    };

    fn login(daemon: &FakeDaemon, gate: &LoginGate, identifier: &str) -> Result<String, String> {
        start_external_login(&daemon.client(), gate, SHORT, identifier, None)
    }

    #[test]
    fn a_login_blocks_others_only_as_long_as_the_browser_page_works() {
        let daemon = FakeDaemon::new(vec![identity(A, true)]);
        let gate = LoginGate::default();
        login(&daemon, &gate, A).unwrap();
        let now = Instant::now();
        assert!(gate.is_open(A, now + Duration::from_secs(59)));
        assert!(!gate.is_open(A, now + OPEN_BROWSER_WINDOW));
    }

    #[test]
    fn login_restarts_the_identity_first() {
        let daemon = FakeDaemon::new(vec![identity(A, true)]);
        assert_eq!(login(&daemon, &LoginGate::default(), A).unwrap(), LOGIN_URL);
        assert_eq!(
            daemon.sent(),
            [
                "IdentityOnOff /ids/a.json false",
                "IdentityOnOff /ids/a.json true",
                "ExternalAuth /ids/a.json",
            ]
        );
    }

    #[test]
    fn a_finished_login_lets_the_next_identity_in() {
        let daemon = FakeDaemon::new(vec![identity(A, true), identity(B, true)]);
        let gate = LoginGate::default();
        login(&daemon, &gate, A).unwrap();
        let err = login(&daemon, &gate, B).unwrap_err();
        assert!(err.contains("still open"), "{err}");
        // The controller accepts the login of A.
        daemon.status().identities[0].needs_ext_auth = false;
        login(&daemon, &gate, B).unwrap();
    }

    #[test]
    fn a_registration_blocks_until_its_identity_is_listed() {
        let daemon = FakeDaemon::new(vec![identity(B, true)]);
        let gate = LoginGate::default();
        let added = enroll_new_identity(&daemon.client(), &gate, "a", URL, Some("idp")).unwrap();
        assert_eq!(added, (A.to_owned(), LOGIN_URL.to_owned()));
        assert!(login(&daemon, &gate, B).is_err());
        daemon.status().identities.push(identity(A, false));
        login(&daemon, &gate, B).unwrap();
    }

    #[test]
    fn a_failed_registration_does_not_block_others() {
        let daemon =
            FakeDaemon::refusing(vec![identity(B, true)], |c| c.starts_with("AddIdentity"));
        let gate = LoginGate::default();
        assert!(enroll_new_identity(&daemon.client(), &gate, "a", URL, None).is_err());
        login(&daemon, &gate, B).unwrap();
    }

    #[test]
    fn an_added_identity_signs_in_at_once() {
        let daemon = FakeDaemon::new(vec![]);
        let gate = LoginGate::default();
        let added = add_known_identity(
            &daemon.client(),
            &gate,
            SHORT,
            "a".into(),
            URL.into(),
            Some("idp"),
        );
        assert_eq!(added.unwrap(), (A.to_owned(), LOGIN_URL.to_owned()));
        assert_eq!(
            daemon.sent(),
            ["AddIdentity a", "ExternalAuth /ids/a.json idp"]
        );
    }

    #[test]
    fn a_refused_switch_on_is_tried_again() {
        let mut refused = false;
        let daemon = FakeDaemon::refusing(vec![identity(A, true)], move |c| {
            c.ends_with("true") && !std::mem::replace(&mut refused, true)
        });
        login(&daemon, &LoginGate::default(), A).unwrap();
        assert!(daemon.status().identities[0].active);
    }

    #[test]
    fn a_failed_switch_off_still_switches_on() {
        let daemon = FakeDaemon::refusing(vec![identity(A, true)], |c| c.ends_with("false"));
        assert!(restart_identity(&daemon.client(), SHORT, A).is_err());
        assert_eq!(
            daemon.sent(),
            [
                "IdentityOnOff /ids/a.json false",
                "IdentityOnOff /ids/a.json true",
            ]
        );
    }

    #[test]
    fn a_restart_does_not_undo_a_pause() {
        let daemon = FakeDaemon::new(vec![identity(A, true)]);
        // A pause got the switch lock before the restart.
        daemon.status().identities[0].active = false;
        assert!(restart_identity(&daemon.client(), SHORT, A).is_err());
        assert!(daemon.sent().is_empty(), "{:?}", daemon.sent());
    }

    #[test]
    fn a_daemon_that_never_asks_for_a_login_gives_an_error() {
        let daemon = FakeDaemon::new(vec![identity(A, false)]);
        let err = restart_login(&daemon.client(), SHORT, A, None).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(daemon.status().identities[0].active);
    }

    #[test]
    fn a_removed_identity_does_not_block_the_next_login() {
        let daemon = FakeDaemon::new(vec![identity(A, true), identity(B, true)]);
        let gate = LoginGate::default();
        login(&daemon, &gate, A).unwrap();
        remove_identity(&daemon.client(), &gate, A).unwrap();
        login(&daemon, &gate, B).unwrap();
        assert!(remove_identity(&daemon.client(), &gate, "/etc/passwd").is_err());
    }
}
