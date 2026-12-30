//! Login item of the app on Linux.
//!
//! The package can start the app for all users with a file in
//! [`SYSTEM_DIR`]. A file of the same name in the autostart directory of a user
//! replaces it, so a user switches it off with a file that says `Hidden=true`
//! (freedesktop.org autostart specification). Without the system file the
//! login item is the file that `tauri-plugin-autostart` writes for the user.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::atomic_file;

/// Directory of the login items for all users.
pub const SYSTEM_DIR: &str = "/etc/xdg/autostart";

pub struct LoginItem {
    name: String,
    user: PathBuf,
    system: PathBuf,
}

impl LoginItem {
    /// `name` is the application name that `tauri-plugin-autostart` uses.
    pub fn new(user_dir: &Path, system_dir: &Path, name: &str) -> Self {
        let file = format!("{name}.desktop");
        Self {
            name: name.into(),
            user: user_dir.join(&file),
            system: system_dir.join(&file),
        }
    }

    /// Return true when the desktop starts the app at login.
    pub fn is_on(&self) -> bool {
        starts(&self.user).or_else(|| starts(&self.system)) == Some(true)
    }

    /// Switch the login item of the system on or off for this user. Returns
    /// false when there is none, so the user needs a file of its own.
    pub fn switch_system_item(&self, on: bool) -> io::Result<bool> {
        if starts(&self.system) != Some(true) {
            return Ok(false);
        }
        if !on {
            let text = format!(
                "[Desktop Entry]\nType=Application\nName={}\nHidden=true\n",
                self.name
            );
            atomic_file::write(&self.user, text.as_bytes())?;
        } else if starts(&self.user) == Some(false) {
            fs::remove_file(&self.user)?;
        }
        Ok(true)
    }
}

/// Return whether the desktop starts the login item `path`, `None` when there
/// is no such file. The second key is what the GNOME settings write.
fn starts(path: &Path) -> Option<bool> {
    let raw = fs::read(path).ok()?;
    let off = String::from_utf8_lossy(&raw)
        .lines()
        .filter_map(|line| line.split_once('='))
        .any(|(key, value)| {
            matches!(
                (key.trim(), value.trim()),
                ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false")
            )
        });
    Some(!off)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM: &str = "[Desktop Entry]\nType=Application\nExec=ziti-desktop --hidden\n";

    struct Dirs(PathBuf);

    impl Dirs {
        fn new(test: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("zd-autostart-{test}-{}", std::process::id()));
            fs::create_dir_all(base.join("system")).unwrap();
            Self(base)
        }
        /// The directory of the user does not exist yet, like on a new account.
        fn item(&self) -> LoginItem {
            LoginItem::new(&self.0.join("user"), &self.0.join("system"), "ziti-desktop")
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_system_item_can_be_switched_off_and_on_by_the_user() {
        let dirs = Dirs::new("system");
        let item = dirs.item();
        fs::write(&item.system, ITEM).unwrap();
        assert!(item.is_on());

        assert!(item.switch_system_item(false).unwrap());
        assert!(!item.is_on());
        let text = fs::read_to_string(dirs.0.join("user/ziti-desktop.desktop")).unwrap();
        assert!(text.contains("Hidden=true"), "{text}");

        assert!(item.switch_system_item(true).unwrap());
        assert!(item.is_on());
        assert!(!item.user.exists());
        assert_eq!(fs::read_to_string(&item.system).unwrap(), ITEM);
    }

    #[test]
    fn a_file_of_the_user_from_an_older_version_is_overridden_too() {
        let dirs = Dirs::new("older");
        let item = dirs.item();
        fs::write(&item.system, ITEM).unwrap();
        fs::create_dir_all(item.user.parent().unwrap()).unwrap();
        fs::write(&item.user, ITEM).unwrap();
        item.switch_system_item(true).unwrap();
        assert!(item.is_on() && item.user.exists());
        // Without the override the system item would start the app again.
        item.switch_system_item(false).unwrap();
        assert!(!item.is_on());
    }

    #[test]
    fn without_a_system_item_the_file_of_the_user_decides() {
        let dirs = Dirs::new("user");
        let item = dirs.item();
        assert!(!item.is_on());
        assert!(!item.switch_system_item(true).unwrap());
        assert!(!item.switch_system_item(false).unwrap());
        assert!(!item.user.exists());
        fs::create_dir_all(item.user.parent().unwrap()).unwrap();
        fs::write(&item.user, ITEM).unwrap();
        assert!(item.is_on());
        fs::write(
            &item.user,
            format!("{ITEM}X-GNOME-Autostart-enabled=false\n"),
        )
        .unwrap();
        assert!(!item.is_on());
    }
}
