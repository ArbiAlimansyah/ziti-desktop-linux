//! Disconnect all identities at once and reconnect exactly those later.
//!
//! The daemon has no command that stops the tunnel, so a pause switches every
//! active identity off and stores their identifiers in a file. The file is the
//! list to reconnect. The tunnel counts as paused while the file exists and no
//! identity is active: the user can switch an identity on or add one during a
//! pause, and its traffic must not run under a "stopped" label.

use crate::atomic_file;
use crate::identities::check_known;
use crate::ipc::client::{Client, Request};
use crate::ipc::model::TunnelStatus;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};

/// Serializes identity switches of a pause, of a login restart and of the user.
static SWITCHING: Mutex<()> = Mutex::new(());

/// Hold this while sending a group of `IdentityOnOff` commands.
pub fn lock_switching() -> MutexGuard<'static, ()> {
    SWITCHING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Return true while identities are being switched. A status from this time
/// shows a state in between.
pub fn is_switching() -> bool {
    matches!(SWITCHING.try_lock(), Err(TryLockError::WouldBlock))
}

/// Return the identifiers of the active identities.
pub fn active_ids(status: &TunnelStatus) -> Vec<String> {
    status
        .identities
        .iter()
        .filter(|i| i.active)
        .map(|i| i.identifier.clone())
        .collect()
}

/// Keep the saved identifiers that the daemon still knows.
pub fn ids_to_restore(saved: &[String], status: &TunnelStatus) -> Vec<String> {
    saved
        .iter()
        .filter(|id| status.identities.iter().any(|i| &i.identifier == *id))
        .cloned()
        .collect()
}

/// Switch each listed identity with `switch` and return the identifiers it
/// refused, each with its error. One refusal does not stop the others.
pub fn switch_each(
    ids: Vec<String>,
    mut switch: impl FnMut(&str) -> Result<(), String>,
) -> Vec<(String, String)> {
    ids.into_iter()
        .filter_map(|id| switch(&id).err().map(|e| (id, e)))
        .collect()
}

/// File that lists the identities a pause switched off.
pub struct PauseStore {
    path: PathBuf,
}

impl PauseStore {
    pub fn new(dir: &Path) -> Self {
        Self {
            path: dir.join("paused-identities.json"),
        }
    }

    /// Return true when a pause was started and has not ended completely.
    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    /// Return true when the tunnel is paused: the file exists and no identity
    /// is active. Without a `status` of the daemon the file alone decides.
    pub fn is_paused(&self, status: Option<&TunnelStatus>) -> bool {
        self.exists() && status.is_none_or(|s| active_ids(s).is_empty())
    }

    /// Read the saved identifiers; a missing file gives `None`, a file that
    /// does not parse an `InvalidData` error.
    pub fn load(&self) -> io::Result<Option<Vec<String>>> {
        match fs::read(&self.path) {
            Ok(raw) => serde_json::from_slice(&raw)
                .map(Some)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, ids: &[String]) -> io::Result<()> {
        atomic_file::write(
            &self.path,
            &serde_json::to_vec(ids).map_err(io::Error::other)?,
        )
    }

    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

fn switch(client: &Client, identifier: &str, on: bool) -> Result<(), String> {
    client
        .send(&Request::IdentityOnOff {
            identifier: identifier.into(),
            on,
        })
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Switch every active identity off and remember them, or switch the
/// remembered ones back on. The store is written before the first identity
/// goes off, so a crash in between still allows a reconnect. Every identity
/// is tried.
///
/// Identities that are still in the store from an earlier pause stay in it.
/// After a refused reconnect the store keeps the refused identities: a new
/// start tries them again, and so does a stop with a start after it when
/// other identities did connect.
pub fn set_paused(client: &Client, store: &PauseStore, paused: bool) -> Result<(), String> {
    let _switching = lock_switching();
    let status = client.status().map_err(|e| e.to_string())?;
    let saved = store.load();
    let damaged = matches!(&saved, Err(e) if e.kind() == io::ErrorKind::InvalidData);
    let saved = if damaged { Ok(None) } else { saved };
    let mut ids = ids_to_restore(
        &saved.map_err(|e| e.to_string())?.unwrap_or_default(),
        &status,
    );
    let failed = if paused {
        let active = active_ids(&status);
        if active.is_empty() {
            return if store.exists() {
                Ok(())
            } else {
                Err("no identity is switched on".into())
            };
        }
        let new: Vec<String> = active
            .iter()
            .filter(|id| !ids.contains(id))
            .cloned()
            .collect();
        ids.extend(new);
        store.save(&ids).map_err(|e| e.to_string())?;
        switch_each(active, |id| switch(client, id, false))
    } else {
        let failed = switch_each(ids, |id| switch(client, id, true));
        let left: Vec<String> = failed.iter().map(|(id, _)| id.clone()).collect();
        if left.is_empty() {
            store.clear()
        } else {
            store.save(&left)
        }
        .map_err(|e| e.to_string())?;
        if damaged {
            // The pause ends anyway, or every further try would fail as well.
            return Err(
                "the list of identities to reconnect is damaged, switch them on by hand".into(),
            );
        }
        failed
    };
    match failed.as_slice() {
        [] => Ok(()),
        [(id, e), ..] => Err(format!(
            "{} of the identities did not switch, first {id}: {e}",
            failed.len()
        )),
    }
}

/// Switch one identity, which must be in a fresh status, on or off. A pause
/// ends when the user has switched its last identity on by hand.
pub fn switch_identity(
    client: &Client,
    store: &PauseStore,
    identifier: &str,
    on: bool,
) -> Result<(), String> {
    let _switching = lock_switching();
    let status = client.status().map_err(|e| e.to_string())?;
    check_known(&status, identifier)?;
    switch(client, identifier, on)?;
    if let (true, Ok(Some(saved))) = (on, store.load()) {
        let active = active_ids(&status);
        if ids_to_restore(&saved, &status)
            .iter()
            .all(|id| id == identifier || active.contains(id))
        {
            store.clear().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::model::Identity;

    fn status(ids: &[(&str, bool)]) -> TunnelStatus {
        TunnelStatus {
            service_version: Default::default(),
            ip_info: None,
            identities: ids
                .iter()
                .map(|(id, active)| Identity {
                    identifier: (*id).into(),
                    active: *active,
                    ..Default::default()
                })
                .collect(),
        }
    }

    #[test]
    fn only_active_identities_are_paused() {
        assert_eq!(
            active_ids(&status(&[("a", true), ("b", false), ("c", true)])),
            ["a", "c"]
        );
    }

    #[test]
    fn removed_identities_are_not_restored() {
        let saved = vec!["a".to_string(), "gone".to_string()];
        assert_eq!(
            ids_to_restore(&saved, &status(&[("a", false), ("b", false)])),
            ["a"]
        );
    }

    #[test]
    fn store_keeps_ids_until_cleared() {
        let dir = std::env::temp_dir().join(format!("ziti-pause-test-{}", std::process::id()));
        let store = PauseStore::new(&dir);
        assert!(!store.exists());
        assert_eq!(store.load().unwrap(), None);
        store.save(&["a".into(), "b".into()]).unwrap();
        assert!(store.exists());
        assert_eq!(
            store.load().unwrap(),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        store.clear().unwrap();
        assert!(!store.exists());
        store.clear().unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn switch_each_tries_every_identity_and_returns_the_refused_ones() {
        let mut tried = vec![];
        let failed = switch_each(vec!["a".into(), "b".into(), "c".into()], |id| {
            tried.push(id.to_string());
            if id == "a" {
                Err("refused".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(tried, ["a", "b", "c"]);
        assert_eq!(failed, [("a".to_string(), "refused".to_string())]);
    }

    #[cfg(unix)]
    mod with_daemon {
        use super::super::*;
        use crate::ipc::fake_daemon::{identity, FakeDaemon};

        fn off(identifier: &str) -> crate::ipc::model::Identity {
            crate::ipc::model::Identity {
                active: false,
                ..identity(identifier, false)
            }
        }

        fn active(daemon: &FakeDaemon) -> Vec<String> {
            active_ids(&daemon.status())
        }

        fn is_paused(daemon: &FakeDaemon, store: &PauseStore) -> bool {
            store.is_paused(Some(&daemon.status()))
        }

        #[test]
        fn pause_and_reconnect_leave_other_identities_off() {
            let daemon = FakeDaemon::new(vec![identity("a", false), off("b")]);
            let (client, store) = (daemon.client(), PauseStore::new(daemon.dir()));
            set_paused(&client, &store, true).unwrap();
            assert!(is_paused(&daemon, &store));
            set_paused(&client, &store, false).unwrap();
            assert!(!is_paused(&daemon, &store));
            assert_eq!(active(&daemon), ["a"]);
        }

        #[test]
        fn an_identity_switched_on_during_a_pause_can_be_stopped() {
            let daemon = FakeDaemon::new(vec![identity("a", false), identity("b", false)]);
            let (client, store) = (daemon.client(), PauseStore::new(daemon.dir()));
            set_paused(&client, &store, true).unwrap();
            switch_identity(&client, &store, "b", true).unwrap();
            // Another one is added.
            daemon.status().identities.push(identity("c", false));
            assert!(!is_paused(&daemon, &store));

            set_paused(&client, &store, true).unwrap();
            assert!(is_paused(&daemon, &store));
            assert_eq!(store.load().unwrap().unwrap(), ["a", "b", "c"]);
            set_paused(&client, &store, false).unwrap();
            assert_eq!(active(&daemon), ["a", "b", "c"]);
        }

        #[test]
        fn a_refused_reconnect_works_after_a_stop_and_a_start() {
            let mut refused = false;
            let daemon =
                FakeDaemon::refusing(vec![identity("a", false), identity("b", false)], move |c| {
                    c == "IdentityOnOff b true" && !std::mem::replace(&mut refused, true)
                });
            let (client, store) = (daemon.client(), PauseStore::new(daemon.dir()));
            set_paused(&client, &store, true).unwrap();
            let err = set_paused(&client, &store, false).unwrap_err();
            assert!(err.starts_with("1 of the identities"), "{err}");
            assert_eq!(active(&daemon), ["a"]);
            assert!(!is_paused(&daemon, &store));

            set_paused(&client, &store, true).unwrap();
            set_paused(&client, &store, false).unwrap();
            assert_eq!(active(&daemon), ["a", "b"]);
            assert!(!store.exists());
        }

        #[test]
        fn a_refused_stop_does_not_count_as_paused() {
            let daemon =
                FakeDaemon::refusing(vec![identity("a", false), identity("b", false)], |c| {
                    c == "IdentityOnOff a false"
                });
            let (client, store) = (daemon.client(), PauseStore::new(daemon.dir()));
            assert!(set_paused(&client, &store, true).is_err());
            assert!(!is_paused(&daemon, &store));
            set_paused(&client, &store, false).unwrap();
            assert_eq!(active(&daemon), ["a", "b"]);
        }

        #[test]
        fn a_pause_ends_when_its_last_identity_is_switched_on_by_hand() {
            let daemon = FakeDaemon::new(vec![identity("a", false), identity("b", false)]);
            let (client, store) = (daemon.client(), PauseStore::new(daemon.dir()));
            set_paused(&client, &store, true).unwrap();
            switch_identity(&client, &store, "a", true).unwrap();
            assert!(store.exists());
            switch_identity(&client, &store, "b", true).unwrap();
            assert!(!store.exists());
            assert!(switch_identity(&client, &store, "/etc/passwd", true).is_err());
        }

        #[test]
        fn there_is_no_pause_without_an_active_identity() {
            let daemon = FakeDaemon::new(vec![off("a")]);
            let (client, store) = (daemon.client(), PauseStore::new(daemon.dir()));
            assert!(set_paused(&client, &store, true).is_err());
            assert!(!store.exists());
        }

        #[test]
        fn a_damaged_list_is_reported_once_and_ends_the_pause() {
            let daemon = FakeDaemon::new(vec![off("a")]);
            let (client, store) = (daemon.client(), PauseStore::new(daemon.dir()));
            // An empty file after a power loss, and a truncated one.
            for damaged in ["", "[\"a\", \"b"] {
                fs::write(daemon.dir().join("paused-identities.json"), damaged).unwrap();
                assert!(is_paused(&daemon, &store));
                let err = set_paused(&client, &store, false).unwrap_err();
                assert!(err.contains("damaged"), "{err}");
                assert!(!store.exists());
            }
            assert!(daemon.sent().is_empty());
        }

        #[test]
        fn a_new_pause_replaces_a_damaged_list() {
            let daemon = FakeDaemon::new(vec![identity("a", false)]);
            let (client, store) = (daemon.client(), PauseStore::new(daemon.dir()));
            fs::write(daemon.dir().join("paused-identities.json"), "").unwrap();
            set_paused(&client, &store, true).unwrap();
            assert_eq!(store.load().unwrap().unwrap(), ["a"]);
        }

        #[test]
        fn without_a_status_the_file_decides() {
            let daemon = FakeDaemon::new(vec![]);
            let store = PauseStore::new(daemon.dir());
            assert!(!store.is_paused(None));
            store.save(&["a".into()]).unwrap();
            assert!(store.is_paused(None));
        }
    }
}
