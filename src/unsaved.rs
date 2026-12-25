//! Which PDFs are open with something that isn't in the file yet: marks, a redaction, any other change. Whatever takes the
//! file from the disk asks here first, or it would give away words that were just cut.
//!
//! Every open Shorui has to know, so a window makes a sign that has a name in Windows. Nothing is written to the disk,
//! the name doesn't tell which file it is, and Windows takes the sign away when that Shorui ends, also by a crash.

use crate::words::key;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::{Path, PathBuf}};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HANDLE},
        System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE},
    },
    core::HSTRING,
};

pub const WHY: &str = key("This PDF has marks or changes that aren't saved yet. Shorui converts files as they are on the disk, so redact or save it first.");

/// The same for every way to write where the file is.
fn name(path: &Path) -> HSTRING {
    let whole = std::fs::canonicalize(path).or_else(|_| std::path::absolute(path)).unwrap_or(path.into());
    HSTRING::from(format!("Local\\Shorui-unsaved-{:x}", Sha256::digest(whole.to_string_lossy().to_lowercase())))
}

/// Some Shorui has this one open with changes. Also when Windows doesn't let us look.
pub fn held(path: &Path) -> bool {
    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &name(path)) } {
        Ok(sign) => {
            let _ = unsafe { CloseHandle(sign) };
            true
        }
        Err(e) => e.code() != ERROR_FILE_NOT_FOUND.to_hresult(),
    }
}

/// The signs of one window.
#[derive(Default)]
pub struct Signs(HashMap<PathBuf, Option<HANDLE>>);

impl Signs {
    /// These have changes now, and no others.
    pub fn set<'a>(&mut self, now: impl Iterator<Item = &'a Path> + Clone) {
        self.0.retain(|path, sign| now.clone().any(|n| n == path) || {
            sign.take().map(|s| unsafe { CloseHandle(s) });
            false
        });
        for path in now {
            if !self.0.contains_key(path) {
                self.0.insert(path.into(), unsafe { CreateMutexW(None, false, &name(path)) }.ok());
            }
        }
    }
}

impl Drop for Signs {
    fn drop(&mut self) {
        self.set(std::iter::empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The other Shorui of the test below: holds the sign until it is ended.
    #[test]
    #[ignore = "see a_sign_is_seen_by_others_and_gone_after_a_crash"]
    fn another_one() {
        let path = PathBuf::from(std::env::var_os("SHORUI_HELD").unwrap());
        let mut signs = Signs::default();
        signs.set([path.as_path()].into_iter());
        std::fs::write(path.with_extension("ready"), "").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    #[test]
    fn a_sign_is_seen_by_others_and_gone_after_a_crash() {
        let dir = std::env::temp_dir().join(format!("shorui-unsaved-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("x")).unwrap();
        let path = dir.join("Held one.pdf");
        std::fs::write(&path, "").unwrap();
        let others = dir.join("x").join("..").join("HELD ONE.PDF");
        assert!(!held(&path));
        let me = std::env::current_exe().unwrap();
        let mut other = std::process::Command::new(me)
            .args(["unsaved::tests::another_one", "--ignored", "--exact"]).env("SHORUI_HELD", &path).stdout(std::process::Stdio::null()).spawn().unwrap();
        for _ in 0..600 {
            if path.with_extension("ready").exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let seen = (held(&path), held(&others), held(&dir.join("other.pdf")));
        // Ended from outside, as by a crash.
        other.kill().unwrap();
        other.wait().unwrap();
        assert_eq!(seen, (true, true, false));
        assert!(!held(&path));
        // One's own, for as long as there is something.
        let mut signs = Signs::default();
        signs.set([path.as_path()].into_iter());
        assert!(held(&others));
        signs.set(std::iter::empty());
        assert!(!held(&path));
        let _ = std::fs::remove_dir_all(dir);
    }
}
