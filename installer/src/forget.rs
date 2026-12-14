//! What Shorui kept for itself under `%LOCALAPPDATA%`, and how the uninstaller takes it away. Settings and
//! the bookshelf are elsewhere (`%APPDATA%\Shorui`) and stay.

use std::{
    fs,
    path::Path,
    time::Duration,
};

/// The list of problems, and the folder several windows share it through (`problems/src/problem_share.rs`).
const LIST: &str = "Problems";
const NOTES: &str = "Problem notes";
/// All the list is made of.
const FILES: [&str; 3] = ["problems.txt", "problems.tmp", "open.txt"];

/// Every folder on the way to `file` is a real one, not a link to somewhere else.
pub fn no_links(file: &Path) -> bool {
    file.ancestors().skip(1).all(|d| fs::symlink_metadata(d).is_ok_and(|m| m.is_dir()))
}

pub fn is_link(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir() && !m.is_file())
}

/// "note-1234-20-0.txt", as Shorui names such a note, or the file that says which window keeps the list.
fn is_note(name: &str) -> bool {
    let stem = name.strip_suffix(".txt").or_else(|| name.strip_suffix(".tmp")).and_then(|s| s.strip_prefix("note-"));
    let numbers = |s: &str| s.split('-').count() == 3 && s.split('-').all(|n| (1..=10).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()));
    name == "leader" || stem.is_some_and(numbers)
}

/// The files of the list and the notes that are there. None in a folder that is a link: Shorui writes nothing
/// behind one, so what is there isn't Shorui's.
fn ours(data: &Path) -> Vec<std::path::PathBuf> {
    let real = |d: &Path| fs::symlink_metadata(d).is_ok_and(|m| m.is_dir());
    let (list, notes) = (data.join(LIST), data.join(NOTES));
    let mut all = Vec::new();
    if real(&list) {
        all.extend(FILES.iter().map(|f| list.join(f)).filter(|f| fs::symlink_metadata(f).is_ok()));
    }
    if real(&notes) {
        let found = fs::read_dir(&notes).into_iter().flatten().flatten();
        all.extend(found.filter(|e| e.file_name().to_str().is_some_and(is_note)).map(|e| e.path()));
    }
    all
}

/// Removes the list's own files and then its empty folders, never whatever else is in them. Where a folder is
/// a link, only the link goes. True if nothing of the list is left.
fn forget_problems(data: &Path, admin: bool) -> bool {
    // Another program may be reading one of them, so this is tried for a moment.
    for wait in [0, 250, 250, 500] {
        std::thread::sleep(Duration::from_millis(wait));
        for f in ours(data) {
            // Asked every time: a link could have been put there in between.
            if !admin || no_links(&f) {
                let _ = fs::remove_file(f);
            }
        }
        for d in [LIST, NOTES].map(|d| data.join(d)) {
            if !admin || no_links(&d) {
                // Only an empty folder, or a link.
                let _ = fs::remove_dir(d);
            }
        }
        if ours(data).is_empty() {
            return true;
        }
    }
    false
}

/// Takes away what Shorui kept in `data` (`%LOCALAPPDATA%\Shorui`): the list of problems, text read from scans,
/// the neural engine, and what WebView2 kept. As administrator nothing behind a link, which anyone could have
/// put there to lead this to a folder that isn't theirs. Says what had to stay, or nothing.
pub fn forget(data: &Path, admin: bool) -> String {
    if fs::symlink_metadata(data).is_err() {
        return String::new();
    }
    if admin && !no_links(&data.join("x")) {
        return format!("{} leads to another folder through a link, so with administrator rights nothing in it was deleted.", data.display());
    }
    let mut gone = forget_problems(data, admin);
    for folder in ["ocr-cache", "ocr", "webview"].map(|f| data.join(f)) {
        // What showed the books may take a moment to end.
        for wait in [0, 250, 500, 1000] {
            std::thread::sleep(Duration::from_millis(wait));
            if is_link(&folder) {
                // The link, never what it leads to.
                let _ = fs::remove_dir(&folder);
            } else if !admin || no_links(&folder) {
                let _ = fs::remove_dir_all(&folder);
            }
            if fs::symlink_metadata(&folder).is_err() {
                break;
            }
        }
        gone &= fs::symlink_metadata(&folder).is_err();
    }
    // If it is a link, Windows would remove it even with something behind it.
    if fs::read_dir(data).is_ok_and(|mut d| d.next().is_none()) {
        let _ = fs::remove_dir(data);
    }
    if gone { String::new() } else { format!("Some of what it kept couldn't be deleted, as another program is using it: {}", data.display()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, process::Command};

    const OURS: [&str; 5] = ["Problems/problems.txt", "Problems/problems.tmp", "Problems/open.txt", "Problem notes/leader", "Problem notes/note-12-20-0.txt"];
    const REST: [&str; 3] = ["ocr-cache/a.bin", "ocr/b.dll", "webview/x/c"];

    fn fill(data: &Path) {
        for f in OURS.iter().chain(&REST) {
            fs::create_dir_all(data.join(f).parent().unwrap()).unwrap();
            fs::write(data.join(f), "x").unwrap();
        }
    }

    fn there(data: &Path, files: &[&str]) -> usize {
        files.iter().filter(|f| data.join(f).exists()).count()
    }

    pub fn link(at: &Path, to: &Path) {
        assert!(Command::new("cmd").args(["/c", "mklink", "/J"]).arg(at).arg(to).output().unwrap().status.success());
    }

    fn fresh(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("shorui-forget-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn everything_of_ours_goes_and_nothing_else() {
        let root = fresh("all");
        let data = root.join("Shorui");
        assert_eq!(forget(&data, false), "");
        for admin in [false, true] {
            fill(&data);
            assert_eq!(forget(&data, admin), "");
            assert!(!data.exists());
        }
        fill(&data);
        let theirs = ["Problems/diary.txt", "Problem notes/diary.txt", "Problem notes/2026-12-13.txt", "Problem notes/note-1-2.txt", "mine.txt"];
        for f in theirs {
            fs::write(data.join(f), "x").unwrap();
        }
        assert_eq!(forget(&data, false), "");
        assert_eq!((there(&data, &OURS), there(&data, &REST), there(&data, &theirs)), (0, 0, theirs.len()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn links_lead_nowhere() {
        let root = fresh("links");
        let (data, other) = (root.join("Shorui"), root.join("other"));
        let all = OURS.len() + REST.len();
        let whole = |d: &Path| there(d, &OURS) + there(d, &REST) == all;

        // The data folder, or one above it. An administrator's rights aren't used behind it, and that is said.
        fill(&other);
        link(&data, &other);
        link(&root.join("up"), &root);
        for d in [&data, &root.join("up/other")] {
            assert!(forget(d, true).contains("through a link"));
            assert!(whole(&other));
        }
        fs::remove_dir(root.join("up")).unwrap();
        // With the person's own rights it is their own link: what is Shorui's goes, the rest stays.
        fs::write(other.join("mine.txt"), "x").unwrap();
        assert_eq!(forget(&data, false), "");
        assert!(there(&other, &OURS) + there(&other, &REST) == 0 && other.join("mine.txt").exists() && is_link(&data));
        fs::remove_dir(&data).unwrap();

        // The folders inside: only the link goes.
        for admin in [false, true] {
            fill(&other);
            fs::create_dir_all(&data).unwrap();
            for f in [LIST, NOTES, "ocr-cache", "ocr", "webview"] {
                link(&data.join(f), &other.join(f));
            }
            assert_eq!(forget(&data, admin), "");
            assert!(whole(&other) && !data.exists());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_stays_is_said() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = fresh("held");
        let data = root.join("Shorui");
        for f in [OURS[0], OURS[4], REST[0]] {
            fill(&data);
            let held = fs::File::options().read(true).share_mode(1).open(data.join(f)).unwrap();
            assert!(forget(&data, false).contains("couldn't be deleted"));
            assert_eq!(there(&data, &OURS) + there(&data, &REST), 1);
            drop(held);
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
