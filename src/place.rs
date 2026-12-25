//! Where Shorui keeps its things: in the user's profile, or for a portable copy in a folder beside the exe.
//!
//! A copy is portable when a file called portable.txt lies beside the exe. One that was installed never is: it has
//! its uninstaller there, which counts more, so nobody can turn it into one by accident.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

const MARK: &str = "portable.txt";
const DATA: &str = "Data";

fn beside(dir: &Path) -> Option<PathBuf> {
    (dir.join(MARK).is_file() && !dir.join("uninstall.exe").exists()).then(|| dir.join(DATA))
}

/// The folder of a portable copy, or None. It is looked for once.
pub fn portable() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| beside(std::env::current_exe().ok()?.parent()?)).as_deref()
}

/// The one folder for everything, if this isn't the usual Shorui: a portable copy, or a test run with
/// SHORUI_CONFIG_DIR.
pub fn own() -> Option<PathBuf> {
    std::env::var_os("SHORUI_CONFIG_DIR").map(PathBuf::from).or_else(|| portable().map(Path::to_path_buf))
}

/// Settings and the bookshelf.
pub fn settings() -> Option<PathBuf> {
    own().or_else(|| Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Shorui")))
}

/// What can be made again: engines, text read from scans, what WebView2 keeps.
pub fn data() -> Option<PathBuf> {
    own().or_else(|| Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Shorui")))
}

/// A portable copy on a stick that is locked, or in a folder like "Program Files": nothing can be kept there.
pub fn locked() -> bool {
    portable().is_some_and(|dir| !writable(dir))
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!("write-check-{}", std::process::id()));
    let made = std::fs::create_dir_all(dir).and_then(|()| std::fs::File::create_new(&probe));
    let _ = made.as_ref().is_ok_and(|_| std::fs::remove_file(&probe).is_ok());
    made.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_beside_the_exe_decides() {
        let dir = crate::testing::folder().join("place");
        std::fs::create_dir_all(&dir).unwrap();
        let (mark, uninstaller) = (dir.join(MARK), dir.join("uninstall.exe"));
        assert_eq!(beside(&dir), None);
        std::fs::write(&mark, "").unwrap();
        assert_eq!(beside(&dir), Some(dir.join("Data")));
        // The installed Shorui stays what it is.
        std::fs::write(&uninstaller, "").unwrap();
        assert_eq!(beside(&dir), None);
        assert!(!dir.join("Data").exists());
    }

    #[test]
    fn a_locked_folder_is_noticed() {
        let dir = crate::testing::folder().join("place-locked");
        assert!(writable(&dir));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        // A file where the folder should be.
        std::fs::write(dir.join("file"), "").unwrap();
        assert!(!writable(&dir.join("file")));
    }

    /// A test run keeps everything in its own folder.
    #[test]
    fn a_test_run_has_its_own_folder() {
        let dir = crate::testing::folder();
        assert_eq!((settings(), data(), crate::settings::folder()), (Some(dir.clone()), Some(dir.clone()), Some(dir.clone())));
        assert_eq!(crate::ocr::data_dir(), dir);
    }
}
