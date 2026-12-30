//! Detection of an update that was installed while the app runs. The window is
//! only hidden when it closes, so an old program can run for weeks.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The program file at the start of the app.
pub struct ProgramFile {
    path: PathBuf,
    id: Option<FileId>,
}

/// Device and inode of a file. A package manager puts a new file in place.
type FileId = (u64, u64);

#[cfg(unix)]
fn file_id(path: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

/// Other systems do not replace the file of a running program.
#[cfg(not(unix))]
fn file_id(_path: &Path) -> Option<FileId> {
    None
}

impl ProgramFile {
    pub fn at(path: PathBuf) -> Self {
        Self {
            id: file_id(&path),
            path,
        }
    }

    /// Return true when another file has taken the place of the program. A
    /// missing file is no update, there is nothing to start.
    pub fn was_replaced(&self) -> bool {
        let now = file_id(&self.path);
        self.id.is_some() && now.is_some() && now != self.id
    }
}

/// Return the arguments for a restart that the user asked for in the window,
/// from all arguments of this run. The window has to come back.
pub fn restart_args(all: &[OsString], hidden: &str) -> Vec<OsString> {
    all.iter()
        .skip(1)
        .filter(|a| *a != hidden)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn a_new_file_in_the_same_place_is_an_update() {
        let dir = std::env::temp_dir().join(format!("zd-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, new) = (dir.join("app"), dir.join("app.new"));
        std::fs::write(&path, "old").unwrap();
        let program = ProgramFile::at(path.clone());
        assert!(!program.was_replaced());
        std::fs::write(&new, "new").unwrap();
        std::fs::rename(&new, &path).unwrap();
        assert!(program.was_replaced());
        std::fs::remove_file(&path).unwrap();
        assert!(!program.was_replaced());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_restart_shows_the_window() {
        let args = ["/usr/bin/app", "--hidden", "--other"].map(OsString::from);
        assert_eq!(restart_args(&args, "--hidden"), ["--other"]);
        assert!(restart_args(&[], "--hidden").is_empty());
    }
}
