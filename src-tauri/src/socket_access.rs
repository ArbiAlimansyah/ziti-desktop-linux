//! Access of the desktop user to the sockets of the packaged tunnel.
//!
//! The directory of the sockets belongs to `ziti:ziti` with mode 0750. A
//! desktop user therefore had to join the group `ziti` and log in again. The
//! helper adds the users of the local desktop sessions to the access list of
//! the directory instead. A user in the background after a switch keeps the
//! access, unlike the access to sound devices that systemd-logind gives. It ends
//! with the session, also when a program of the user keeps running. Connections
//! that are open at that time are not cut.
//!
//! `{"socketAccess": false}` in [`FILE_NAME`] switches all of this off.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use rustix::fs::{fgetxattr, fsetxattr, fstat, open, Mode, OFlags, XattrFlags};
use rustix::io::Errno;
use serde::Deserialize;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const LOGIN: &str = "org.freedesktop.login1";
const ATTRIBUTE: &str = "system.posix_acl_access";

/// Settings of the administrator for the helper, in the directory of the
/// settings for all users.
pub const FILE_NAME: &str = "helper.json";

/// Lowest number of an account of a person. There is no upper limit: company
/// directories use very high numbers. The class of the session keeps the login
/// screen out.
const FIRST_PERSON: u32 = 1000;

// An unknown key is an error: a typing mistake would leave the access on
// without any hint.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    #[serde(default = "on")]
    socket_access: bool,
}

fn on() -> bool {
    true
}

/// Return false when the administrator switched the access off in `file`. A
/// missing file means on; the caller reports a broken one and leaves it on.
pub fn is_switched_on(file: &Path) -> Result<bool, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e.to_string()),
    };
    serde_json::from_str::<Settings>(&text)
        .map(|s| s.socket_access)
        .map_err(|e| e.to_string())
}

/// Return the users with a local desktop session. An error means that the list
/// is not known, so the caller must not take the access of anybody away.
pub fn desktop_users(conn: &Connection) -> zbus::Result<BTreeSet<u32>> {
    let reply = conn.call_method(
        Some(LOGIN),
        "/org/freedesktop/login1",
        Some("org.freedesktop.login1.Manager"),
        "ListSessions",
        &(),
    )?;
    let sessions: Vec<(String, u32, String, String, OwnedObjectPath)> =
        reply.body().deserialize()?;
    let mut users = BTreeSet::new();
    for (_, uid, _, seat, path) in sessions {
        if uid >= FIRST_PERSON && !seat.is_empty() && is_open(session(conn, &path))? {
            users.insert(uid);
        }
    }
    Ok(users)
}

type Properties = HashMap<String, OwnedValue>;

fn session(conn: &Connection, path: &OwnedObjectPath) -> zbus::Result<Properties> {
    conn.call_method(
        Some(LOGIN),
        path,
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &("org.freedesktop.login1.Session",),
    )?
    .body()
    .deserialize()
}

/// Return true for the session of a person who has not logged out. After the
/// logout a session stays in the state `closing` while one of its programs
/// still runs.
fn is_open(session: zbus::Result<Properties>) -> zbus::Result<bool> {
    let session = match session {
        Ok(session) => session,
        // It ended after it was listed.
        Err(zbus::Error::MethodError(name, ..))
            if name.as_str() == "org.freedesktop.DBus.Error.UnknownObject" =>
        {
            return Ok(false)
        }
        Err(e) => return Err(e),
    };
    let text = |key: &str| session.get(key).and_then(|v| <&str>::try_from(v).ok());
    Ok(text("Class") == Some("user") && text("State").is_some_and(|s| s != "closing"))
}

/// Encode the access list `rwx` for the owner, `r-x` for the group and each of
/// `users`, nothing for others (`linux/posix_acl_xattr.h`, version 2).
fn encode(users: &BTreeSet<u32>) -> Vec<u8> {
    const VERSION: u32 = 2;
    const NO_ID: u32 = u32::MAX;
    const RX: u16 = 5;
    let mut out = VERSION.to_le_bytes().to_vec();
    let mut entry = |tag: u16, perm: u16, id: u32| {
        out.extend(tag.to_le_bytes());
        out.extend(perm.to_le_bytes());
        out.extend(id.to_le_bytes());
    };
    entry(0x01, 7, NO_ID); // owner
    for &uid in users {
        entry(0x02, RX, uid);
    }
    entry(0x04, RX, NO_ID); // group
    if !users.is_empty() {
        entry(0x10, RX, NO_ID); // mask
    }
    entry(0x20, 0, NO_ID); // others
    out
}

/// Give exactly `users` access to `dir`. Returns true when the list changed.
/// Only a real directory of the calling user is touched, because `/tmp` is
/// open to everyone.
pub fn grant(dir: &Path, users: &BTreeSet<u32>) -> std::io::Result<bool> {
    let fd = match open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(false), // the tunnel does not run yet
        Err(e) => return Err(e.into()),
    };
    let owner = fstat(&fd)?.st_uid;
    if owner != rustix::process::geteuid().as_raw() {
        // Somebody was faster than the tunnel, which then has no sockets.
        return Err(std::io::Error::other(format!(
            "{} belongs to another user (uid {owner}), so the tunnel cannot use it",
            dir.display()
        )));
    }
    let target = encode(users);
    let mut current = vec![0; 4096];
    let unchanged = match fgetxattr(&fd, ATTRIBUTE, &mut current[..]) {
        Ok(len) => current[..len] == target,
        Err(Errno::NODATA) => users.is_empty(),
        Err(Errno::RANGE) => false,
        Err(e) => return Err(e.into()),
    };
    if unchanged {
        return Ok(false);
    }
    fsetxattr(&fd, ATTRIBUTE, &target, XattrFlags::empty())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn encodes_owner_users_group_mask_and_others() {
        let acl = encode(&BTreeSet::from([1000]));
        assert_eq!(acl.len(), 4 + 5 * 8);
        assert_eq!(&acl[..4], &[2, 0, 0, 0]);
        assert_eq!(&acl[12..20], &[2, 0, 5, 0, 0xe8, 3, 0, 0]);
        assert_eq!(encode(&BTreeSet::new()).len(), 4 + 3 * 8);
    }

    #[test]
    fn grants_and_withdraws_without_opening_the_directory_to_all() {
        let dir = std::env::temp_dir().join(format!("zd-acl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o750)).unwrap();
        let users = BTreeSet::from([1234, 1235]);
        match grant(&dir, &users) {
            // Some test systems have a /tmp without access lists.
            Err(e) if e.raw_os_error() == Some(Errno::OPNOTSUPP.raw_os_error()) => {}
            result => {
                assert!(result.unwrap());
                assert!(!grant(&dir, &users).unwrap());
                let mode = std::fs::metadata(&dir).unwrap().mode();
                assert_eq!(mode & 0o777, 0o750);
                assert!(grant(&dir, &BTreeSet::new()).unwrap());
                assert!(!grant(&dir, &BTreeSet::new()).unwrap());
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The reply of systemd-logind for one session.
    fn reply(class: &str, state: &str) -> zbus::Result<Properties> {
        let text = |s: &str| OwnedValue::from(zbus::zvariant::Str::from(s.to_string()));
        Ok(HashMap::from([
            ("Class".to_string(), text(class)),
            ("State".to_string(), text(state)),
        ]))
    }

    #[test]
    fn a_session_counts_until_the_user_logs_out() {
        for state in ["opening", "online", "active"] {
            assert!(is_open(reply("user", state)).unwrap(), "{state}");
        }
        assert!(!is_open(reply("user", "closing")).unwrap());
        assert!(!is_open(reply("greeter", "active")).unwrap());
        assert!(!is_open(Ok(HashMap::new())).unwrap());
    }

    #[test]
    fn only_an_ended_session_is_skipped_and_other_errors_are_reported() {
        let error = |name: &str| {
            let call = zbus::Message::method_call("/", "GetAll")
                .unwrap()
                .build(&())
                .unwrap();
            let reply = zbus::Message::error(&call.header(), name)
                .unwrap()
                .build(&())
                .unwrap();
            zbus::Error::from(reply)
        };
        let gone = error("org.freedesktop.DBus.Error.UnknownObject");
        assert!(!is_open(Err(gone)).unwrap());
        assert!(is_open(Err(error("org.freedesktop.DBus.Error.NoReply"))).is_err());
        let timeout = std::io::Error::from(std::io::ErrorKind::TimedOut);
        assert!(is_open(Err(timeout.into())).is_err());
    }

    #[test]
    fn only_a_valid_file_switches_the_access_off() {
        let file = std::env::temp_dir().join(format!("zd-helper-{}.json", std::process::id()));
        let read = |text: &str| {
            std::fs::write(&file, text).unwrap();
            is_switched_on(&file)
        };
        assert_eq!(read(r#"{"socketAccess": false}"#), Ok(false));
        assert_eq!(read(r#"{"socketAccess": true}"#), Ok(true));
        assert_eq!(read("{}"), Ok(true));
        assert!(read(r#"{"socketacces": false}"#).is_err());
        assert!(read(r#"{"socketAccess": "no"}"#).is_err());
        assert!(read("socketAccess=false").is_err());
        std::fs::remove_file(&file).unwrap();
        assert_eq!(is_switched_on(&file), Ok(true));
    }

    #[test]
    fn a_directory_of_another_user_is_reported() {
        // Belongs to root and takes no access list, so this is safe as root too.
        assert!(grant(Path::new("/proc"), &BTreeSet::from([1234])).is_err());
    }

    #[test]
    fn a_missing_directory_is_no_error_and_a_link_is_refused() {
        let base = std::env::temp_dir().join(format!("zd-acl-link-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        assert!(!grant(&base.join("none"), &BTreeSet::from([1000])).unwrap());
        let link = base.join("link");
        std::os::unix::fs::symlink(&base, &link).unwrap();
        assert!(grant(&link, &BTreeSet::from([1000])).is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
