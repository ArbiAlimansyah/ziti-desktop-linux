//! Access of the desktop user to the sockets of the packaged tunnel.
//!
//! The directory of the sockets belongs to `ziti:ziti` with mode 0750. A
//! desktop user therefore had to join the group `ziti` and log in again. The
//! helper adds the users of the local desktop sessions to the access list of
//! the directory instead, the way systemd-logind does it for sound devices. A
//! user loses the access when the session ends.

use std::collections::BTreeSet;
use std::path::Path;

use rustix::fs::{fgetxattr, fsetxattr, fstat, open, Mode, OFlags, XattrFlags};
use rustix::io::Errno;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const LOGIN: &str = "org.freedesktop.login1";
const ATTRIBUTE: &str = "system.posix_acl_access";

/// Lowest number of an account of a person. There is no upper limit: company
/// directories use very high numbers. The class of the session keeps the login
/// screen out.
const FIRST_PERSON: u32 = 1000;

/// Return the users with a local desktop session.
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
    Ok(sessions
        .into_iter()
        .filter(|(_, uid, _, seat, path)| {
            *uid >= FIRST_PERSON
                && !seat.is_empty()
                && session_class(conn, path).as_deref() == Some("user")
        })
        .map(|(_, uid, ..)| uid)
        .collect())
}

fn session_class(conn: &Connection, session: &OwnedObjectPath) -> Option<String> {
    let reply = conn
        .call_method(
            Some(LOGIN),
            session,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.login1.Session", "Class"),
        )
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    String::try_from(value).ok()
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
    if fstat(&fd)?.st_uid != rustix::process::geteuid().as_raw() {
        return Ok(false);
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
