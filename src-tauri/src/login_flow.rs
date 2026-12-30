//! Sequences of daemon commands that start a browser login, restart an
//! identity or add one. The Tauri commands call them and open the returned
//! URL.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::ipc::client::{Client, Request};
use crate::ipc::model::{is_authenticated, TunnelStatus};
use crate::login;
use crate::login_gate::{LoginGate, OPEN_ENROLLMENT_WINDOW, OPEN_LOGIN_WINDOW};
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
        !is_authenticated(&infos, other)
    })?;
    if refreshable {
        return client
            .external_auth(identifier, provider)
            .map_err(|e| e.to_string());
    }
    restart_login(client, waits, identifier, provider)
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
/// running between the two commands, so the `on` cannot undo a pause. A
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
    switch(false)?;
    login::retry_until(Instant::now() + waits.switch_on, waits.step, || {
        switch(true).map(|_| Some(()))
    })
    .map_err(|e| format!("could not switch the identity back on: {e}"))
}

/// Claim the single browser login for `key` during `window`.
fn claim_login(
    client: &Client,
    gate: &LoginGate,
    key: &str,
    window: Duration,
) -> Result<(), String> {
    let infos = fresh_status(client)
        .ok()
        .and_then(|status| client.list_identities(&status).ok())
        .unwrap_or_default();
    gate.start(key, Instant::now(), window, |other| {
        !is_authenticated(&infos, other)
    })
}

/// Register a new identity at the controller and return its login URL.
pub fn enroll_new_identity(
    client: &Client,
    gate: &LoginGate,
    name: &str,
    url: &str,
    provider: Option<&str>,
) -> Result<String, String> {
    // The daemon names the identity file only in its reply.
    let pending = format!("new:{name}");
    claim_login(client, gate, &pending, OPEN_ENROLLMENT_WINDOW)?;
    let reply = client.enroll_by_url(name, url, provider);
    gate.release(&pending);
    let (identifier, login_url) = reply.map_err(|e| e.to_string())?;
    claim_login(client, gate, &identifier, OPEN_ENROLLMENT_WINDOW)?;
    Ok(login_url)
}

/// Add an identity that exists at the controller and return its login URL.
pub fn add_known_identity(
    client: &Client,
    gate: &LoginGate,
    waits: Waits,
    name: String,
    url: String,
    provider: Option<&str>,
) -> Result<String, String> {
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
) -> Result<String, String> {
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
    client
        .external_auth(&identifier, provider.as_deref())
        .map_err(|e| {
            gate.release(&identifier);
            e.to_string()
        })
}
