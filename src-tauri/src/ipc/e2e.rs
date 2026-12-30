//! End-to-end tests against a real `ziti-edge-tunnel run-host` daemon.
//!
//! Ignored by default. `scripts/e2e/run.sh` starts a quickstart network and the
//! daemon, then runs `cargo test -- --ignored e2e_` with these variables:
//! `ZD_E2E_SOCKET` (command socket), `ZD_E2E_JWT` (one-time enrollment token file),
//! `ZD_E2E_SERVICE` (service name the identity may dial),
//! `ZD_E2E_TUNNEL_VERSION` (release of the daemon). The daemon starts with two
//! identities: one with a certificate, and one that has never signed in.

use super::client::{Client, Request};
use super::model::is_authenticated;
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set; run scripts/e2e/run.sh"))
}

fn client() -> Client {
    let socket = env("ZD_E2E_SOCKET");
    let uid = std::fs::metadata(&socket).expect("socket exists").uid();
    Client::new(&socket).with_trusted_uids(vec![uid])
}

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timeout waiting for {what}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
#[ignore]
fn e2e_identity_lifecycle() {
    let client = client();
    let jwt = std::fs::read_to_string(env("ZD_E2E_JWT")).expect("jwt file");
    let service = env("ZD_E2E_SERVICE");

    client
        .send(&Request::AddIdentity {
            file_name: "e2e-client".into(),
            jwt: jwt.trim().into(),
        })
        .expect("enroll");

    let id = wait_for("identity with service", || {
        let status = client.status().ok()?;
        status
            .identities
            .into_iter()
            // the host identity may show the same service
            .find(|i| i.identifier.ends_with("/e2e-client.json"))
            .filter(|i| i.loaded && i.services.iter().any(|s| s.name == service))
    });
    assert!(id.active);
    assert!(!id.needs_ext_auth);

    client
        .send(&Request::IdentityOnOff {
            identifier: id.identifier.clone(),
            on: false,
        })
        .expect("switch off");
    wait_for("identity off", || {
        let status = client.status().ok()?;
        status
            .identities
            .iter()
            .any(|i| i.identifier == id.identifier && !i.active)
            .then_some(())
    });

    client
        .send(&Request::RemoveIdentity {
            identifier: id.identifier.clone(),
        })
        .expect("remove");
    wait_for("identity removed", || {
        let status = client.status().ok()?;
        (!status
            .identities
            .iter()
            .any(|i| i.identifier == id.identifier))
        .then_some(())
    });
}

/// Daemon 1.22.1 crashes when it lists an identity that has not signed in, so
/// the app must not ask it. A newer daemon must list it and stay alive.
#[test]
#[ignore]
fn e2e_lists_an_identity_that_has_not_signed_in() {
    let client = client();
    let version = env("ZD_E2E_TUNNEL_VERSION");
    let new = wait_for("identity that asks for a sign-in", || {
        let status = client.status().ok()?;
        assert!(status.service_version.version.contains(&version));
        status.identities.into_iter().find(|i| i.needs_ext_auth)
    })
    .identifier;

    if version == "1.22.1" {
        let status = client.status().expect("status");
        assert!(client.list_identities(&status).expect("no list").is_empty());
    } else {
        let (infos, host) = wait_for("signed-in identity in the list", || {
            let status = client.status().ok()?;
            let infos = client.list_identities(&status).expect("identity list");
            let host = infos
                .iter()
                .map(|i| i.config.clone())
                .find(|id| is_authenticated(&infos, id))?;
            Some((infos, host))
        });
        assert!(infos.iter().any(|i| i.config == new));
        assert!(!is_authenticated(&infos, &new));
        // It uses a certificate, so there is no login that could expire.
        assert_eq!(client.login_expiry(&host).expect("dump"), None);
    }
    client.status().expect("the daemon still runs");
}

#[test]
#[ignore]
fn e2e_rejects_unknown_provider() {
    let client = client();
    let result = client.external_auth("does-not-exist.json", Some("no-such-provider"));
    assert!(result.is_err(), "daemon accepted an unknown identity");
}
