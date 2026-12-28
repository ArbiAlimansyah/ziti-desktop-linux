//! Optional prefill of the "Add by URL" form.
//!
//! An administrator may put `enrollment.json` into the app config directory, so
//! users do not have to type the controller address and provider name:
//! `{"controllerUrl": "https://controller.example.com", "provider": "idp"}`

use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "enrollment.json";

#[derive(Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EnrollmentDefaults {
    pub controller_url: String,
    pub provider: String,
}

/// Read the prefill from `dir`; a missing or invalid file gives empty fields.
pub fn load(dir: &Path) -> EnrollmentDefaults {
    std::fs::read_to_string(dir.join(FILE_NAME))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_file_and_falls_back_to_empty_fields() {
        let dir = std::env::temp_dir().join(format!("zd-defaults-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir), EnrollmentDefaults::default());
        std::fs::write(dir.join(FILE_NAME), r#"{"provider":"idp"}"#).unwrap();
        assert_eq!(load(&dir).provider, "idp");
        assert_eq!(load(&dir).controller_url, "");
        std::fs::write(dir.join(FILE_NAME), "not json").unwrap();
        assert_eq!(load(&dir), EnrollmentDefaults::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
