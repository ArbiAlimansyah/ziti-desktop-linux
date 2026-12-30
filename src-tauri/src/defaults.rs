//! Optional prefill of the "Add by URL" form and of the welcome card.
//!
//! An administrator may put `enrollment.json` into [`SYSTEM_DIR`] for all users
//! of the computer, or into the app config directory of one user, so nobody has
//! to type the controller address and provider name:
//! `{"controllerUrl": "https://controller.example.com", "provider": "idp"}`

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::identities::check_file_name;

const FILE_NAME: &str = "enrollment.json";

/// Directory of the settings for all users.
#[cfg(unix)]
pub const SYSTEM_DIR: &str = "/etc/ziti-desktop";
#[cfg(windows)]
pub const SYSTEM_DIR: &str = r"C:\ProgramData\ziti-desktop";

/// Name of the identity when the account name of the user cannot be used.
const FALLBACK_NAME: &str = "my-identity";

#[derive(Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnrollmentDefaults {
    pub controller_url: String,
    pub provider: String,
    /// Suggested name of the identity on this computer.
    pub name: String,
}

/// Read the prefill of the user, or the one of the system when the user has
/// none. Missing and invalid files give empty fields.
pub fn load(user_dir: &Path, system_dir: &Path) -> EnrollmentDefaults {
    let mut found = [user_dir, system_dir]
        .into_iter()
        .filter_map(read)
        .find(|d| !d.controller_url.is_empty())
        .unwrap_or_default();
    if check_file_name(&found.name).is_err() {
        found.name = account_name();
    }
    found
}

fn read(dir: &Path) -> Option<EnrollmentDefaults> {
    let text = std::fs::read_to_string(dir.join(FILE_NAME)).ok()?;
    serde_json::from_str(&text).ok()
}

/// The account name of the user as identity name.
fn account_name() -> String {
    ["USER", "USERNAME"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|name| check_file_name(name).is_ok())
        .unwrap_or_else(|| FALLBACK_NAME.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dirs(std::path::PathBuf);

    impl Dirs {
        fn new(test: &str) -> Self {
            let base = std::env::temp_dir().join(format!("zd-{test}-{}", std::process::id()));
            for name in ["user", "system"] {
                std::fs::create_dir_all(base.join(name)).unwrap();
            }
            Self(base)
        }
        fn write(&self, dir: &str, text: &str) {
            std::fs::write(self.0.join(dir).join(FILE_NAME), text).unwrap();
        }
        fn load(&self) -> EnrollmentDefaults {
            load(&self.0.join("user"), &self.0.join("system"))
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_and_invalid_files_give_empty_fields() {
        let dirs = Dirs::new("defaults-empty");
        assert_eq!(dirs.load().controller_url, "");
        assert!(check_file_name(&dirs.load().name).is_ok());
        dirs.write("user", "not json");
        assert_eq!(dirs.load().controller_url, "");
    }

    #[test]
    fn the_system_file_is_used_until_the_user_has_one() {
        let dirs = Dirs::new("defaults-system");
        dirs.write(
            "system",
            r#"{"controllerUrl":"https://system.example","provider":"idp"}"#,
        );
        assert_eq!(dirs.load().controller_url, "https://system.example");
        assert_eq!(dirs.load().provider, "idp");
        dirs.write("user", r#"{"provider":"other"}"#);
        assert_eq!(dirs.load().controller_url, "https://system.example");
        dirs.write("user", r#"{"controllerUrl":"https://user.example"}"#);
        assert_eq!(dirs.load().controller_url, "https://user.example");
        assert_eq!(dirs.load().provider, "");
    }

    #[test]
    fn a_name_the_daemon_would_refuse_is_replaced() {
        let dirs = Dirs::new("defaults-name");
        dirs.write(
            "user",
            r#"{"controllerUrl":"https://user.example","name":"../x"}"#,
        );
        assert!(check_file_name(&dirs.load().name).is_ok());
        dirs.write(
            "user",
            r#"{"controllerUrl":"https://user.example","name":"laptop"}"#,
        );
        assert_eq!(dirs.load().name, "laptop");
    }
}
