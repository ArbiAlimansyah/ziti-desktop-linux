//! Optional prefill of the "Add by URL" form and of the welcome card.
//!
//! An administrator may put `enrollment.json` into [`SYSTEM_DIR`] for all users
//! of the computer, or into the app config directory of one user, so nobody has
//! to type the controller address and provider name:
//! `{"controllerUrl": "https://controller.example.com", "provider": "idp"}`

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::identities::{check_file_name, checked_controller_url};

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
    /// Path of an existing settings file that cannot be used, and why.
    #[serde(skip_deserializing)]
    pub problem: Option<String>,
}

const KEYS: [&str; 3] = ["controllerUrl", "provider", "name"];

/// Read the prefill of the user, or the one of the system when the user has
/// none that can be used. Without any, the address and the provider are empty.
/// The first file that exists but cannot be used is named in `problem`.
pub fn load(user_dir: &Path, system_dir: &Path) -> EnrollmentDefaults {
    let mut problem = None;
    let mut found = EnrollmentDefaults::default();
    for dir in [user_dir, system_dir] {
        let path = dir.join(FILE_NAME);
        match read(&path) {
            Ok(Some(defaults)) => {
                found = defaults;
                break;
            }
            Ok(None) => {}
            Err(reason) => {
                let text = format!("{}: {reason}", path.display());
                eprintln!("settings file not used: {text}");
                problem.get_or_insert(text);
            }
        }
    }
    found.problem = problem;
    if check_file_name(&found.name).is_err() {
        found.name = account_name();
    }
    found
}

/// Read one settings file; `None` when it does not exist. The error never
/// holds a part of the content.
fn read(path: &Path) -> Result<Option<EnrollmentDefaults>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let invalid = |e: serde_json::Error| {
        // The text of a data error quotes the value.
        let reason = if e.is_data() {
            "a setting has the wrong type"
        } else {
            "not valid JSON"
        };
        format!("{reason}, line {} column {}", e.line(), e.column())
    };
    let defaults: EnrollmentDefaults = serde_json::from_str(&text).map_err(invalid)?;
    let keys: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&text).map_err(invalid)?;
    // Not an error: a later version can know more settings than this one.
    let unknown = keys.keys().filter(|k| !KEYS.contains(&k.as_str())).count();
    if unknown > 0 {
        eprintln!(
            "{}: {unknown} unknown settings, known are {}",
            path.display(),
            KEYS.join(", ")
        );
    }
    if defaults.controller_url.is_empty() {
        return Err("controllerUrl is missing".into());
    }
    if checked_controller_url(&defaults.controller_url).is_err() {
        return Err("controllerUrl is not a full https:// address".into());
    }
    Ok(Some(defaults))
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
        fn path(&self, dir: &str) -> String {
            self.0.join(dir).join(FILE_NAME).display().to_string()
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
    fn a_file_that_cannot_be_used_is_reported_without_its_content() {
        let dirs = Dirs::new("defaults-problem");
        assert_eq!(dirs.load().problem, None);
        for (text, reason) in [
            (
                r#"{"controllerUrl":"https://a.example",}"#,
                "not valid JSON",
            ),
            (r#"{"controllerUrl":["sesame"]}"#, "wrong type"),
            (r#"["sesame"]"#, "wrong type"),
            (
                r#"{"controllerURL":"https://sesame.example"}"#,
                "is missing",
            ),
            (r#"{"controllerUrl":"sesame.example"}"#, "https://"),
        ] {
            dirs.write("system", text);
            let found = dirs.load();
            let problem = found.problem.unwrap();
            assert!(problem.starts_with(&dirs.path("system")), "{problem}");
            assert!(problem.contains(reason), "{problem}");
            assert!(!problem.contains("sesame"), "{problem}");
            assert_eq!(found.controller_url, "");
        }
    }

    #[test]
    fn a_broken_file_of_the_user_is_reported_next_to_the_system_settings() {
        let dirs = Dirs::new("defaults-both");
        dirs.write("system", r#"{"controllerUrl":"https://system.example"}"#);
        dirs.write("user", "not json");
        let found = dirs.load();
        assert_eq!(found.controller_url, "https://system.example");
        assert!(found.problem.unwrap().starts_with(&dirs.path("user")));
    }

    #[test]
    fn unknown_settings_do_not_stop_the_known_ones() {
        let dirs = Dirs::new("defaults-unknown");
        dirs.write(
            "system",
            r#"{"controllerUrl":"https://system.example","problem":"x","later":1}"#,
        );
        let found = dirs.load();
        assert_eq!(found.controller_url, "https://system.example");
        assert_eq!(found.problem, None);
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
