// SPDX-License-Identifier: GPL-3.0-only

//! A book you add is copied first and read afterwards. If it is refused then, its copy would stay for good:
//! nothing on the shelf leads to it, and after a damaged list it would come back as a book. So it goes again,
//! but only when nothing speaks against it. In doubt it stays.
//!
//! Needs nothing of the app, so its tests run anywhere: `rustc --edition 2024 --test android/core/src/refused.rs`

use std::{
    fs::File,
    hash::{DefaultHasher, Hasher},
    io::Read,
    path::Path,
};

/// Takes the copy `file` away, with the folder in `own` that was made for it alone. True if it's gone.
///
/// `on_shelf`: whether any book on the shelf is this file; `None` if the list can't say for sure.
/// `broken`: reads it as a book, and says whether it was refused for what is in it.
pub fn clear(own: &Path, file: &Path, on_shelf: impl Fn() -> Option<bool>, broken: impl Fn(&Path) -> bool) -> bool {
    let Some(dir) = file.parent() else { return false };
    if on_shelf() != Some(false) || !alone(own, dir, file) {
        return false;
    }
    // A file that couldn't be read for a moment looks broken too. So all of it has to be readable before and
    // after, with the same in it, and it has to be refused both times.
    let Some(first) = contents(file) else { return false };
    for _ in 0..2 {
        if !broken(file) || contents(file) != Some(first) {
            return false;
        }
    }
    if on_shelf() != Some(false) || !alone(own, dir, file) || std::fs::remove_file(file).is_err() {
        return false;
    }
    let _ = std::fs::remove_dir(dir);
    true
}

/// Whether `file` is a plain file and the only thing in `dir`, a real folder right in `own`.
fn alone(own: &Path, dir: &Path, file: &Path) -> bool {
    let folder = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_dir());
    if dir.parent() != Some(own) || !folder(own) || !folder(dir) {
        return false;
    }
    let Ok(mut all) = dir.read_dir() else { return false };
    let Some(Ok(one)) = all.next() else { return false };
    all.next().is_none() && one.path() == file && one.file_type().is_ok_and(|t| t.is_file())
}

/// How long it is and what is in it, if all of it can be read.
fn contents(file: &Path) -> Option<(u64, u64)> {
    let mut f = File::open(file).ok()?;
    let (mut hash, mut all, mut b) = (DefaultHasher::new(), 0, vec![0; 1 << 16]);
    loop {
        let n = f.read(&mut b).ok()?;
        if n == 0 {
            break;
        }
        hash.write(&b[..n]);
        all += n as u64;
    }
    (f.metadata().ok()?.len() == all).then(|| (all, hash.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, path::PathBuf};

    fn own(name: &str) -> PathBuf {
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let own = std::env::temp_dir().join(format!("shorui-refused-{name}-{stamp}")).join("own");
        std::fs::create_dir_all(&own).unwrap();
        own
    }

    fn copy(own: &Path, dir: &str, text: &str) -> PathBuf {
        let file = own.join(dir).join("Book.epub");
        std::fs::create_dir(own.join(dir)).unwrap();
        std::fs::write(&file, text).unwrap();
        file
    }

    const OFF: fn() -> Option<bool> = || Some(false);
    /// As the engine would: refused for what is in it.
    fn bad(f: &Path) -> bool {
        std::fs::read_to_string(f).unwrap().starts_with("broken")
    }

    #[test]
    fn a_refused_book_leaves_nothing_and_the_others_stay() {
        let own = own("gone");
        let (broken, good) = (copy(&own, "a", "broken"), copy(&own, "b", "good"));
        assert!(clear(&own, &broken, OFF, bad));
        assert!(!own.join("a").exists());
        assert!(!clear(&own, &good, OFF, bad));
        assert_eq!(std::fs::read_to_string(&good).unwrap(), "good");
    }

    #[test]
    fn one_on_the_shelf_or_with_a_list_in_doubt_stays() {
        let own = own("shelf");
        let file = copy(&own, "a", "broken");
        assert!(!clear(&own, &file, || Some(true), bad));
        assert!(!clear(&own, &file, || None, bad));
        // It came to the shelf while it was looked at.
        let asked = Cell::new(0);
        let later = || {
            asked.set(asked.get() + 1);
            Some(asked.get() > 1)
        };
        assert!(!clear(&own, &file, later, bad));
        assert!(file.is_file());
    }

    #[test]
    fn one_that_only_failed_for_a_moment_stays() {
        let own = own("moment");
        let file = copy(&own, "a", "good");
        let times = Cell::new(0);
        let once = |_: &Path| {
            times.set(times.get() + 1);
            times.get() == 1
        };
        assert!(!clear(&own, &file, OFF, once));
        assert_eq!(times.get(), 2);
        // Something still writes to it.
        let growing = |f: &Path| std::fs::write(f, format!("{}.", std::fs::read_to_string(f).unwrap())).is_ok();
        assert!(!clear(&own, &file, OFF, growing));
        // It can't be read at all.
        assert!(!clear(&own, &own.join("a").join("Other.epub"), OFF, |_| true));
        assert!(file.is_file());
    }

    #[test]
    fn only_a_copy_in_a_folder_of_its_own_goes() {
        let own = own("place");
        let two = copy(&own, "two", "broken");
        std::fs::write(own.join("two").join("Notes.txt"), "mine").unwrap();
        let outside = copy(own.parent().unwrap(), "outside", "broken");
        let deep = copy(&own.join("two"), "deep", "broken");
        let bare = own.join("Bare.epub");
        std::fs::write(&bare, "broken").unwrap();
        for f in [two, outside, deep, bare] {
            assert!(!clear(&own, &f, OFF, bad), "{f:?}");
            assert!(f.is_file(), "{f:?}");
        }
    }
}
