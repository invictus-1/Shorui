//! What Shorui kept for itself under `%LOCALAPPDATA%`, and how the uninstaller takes it away. Settings and
//! the bookshelf stay unless explicitly selected.

use crate::words::{fill, tr};
use std::{
    fs,
    path::Path,
    time::Duration,
};

const RECORDS: [&str; 5] = ["settings.txt", "books/reader.json", "books/shelf.json", "books/shelf.bak", "books/shelf-check.json"];

fn recognized(key: &str, bytes: &[u8]) -> bool {
    if key == RECORDS[0] {
        let Ok(text) = std::str::from_utf8(bytes) else { return false };
        let mut lines = text.lines();
        let prefix = ["open_zoom", "sidebar", "auto_update", "highlight", "last_check", "restore_session",
            "two_page", "editing", "ocr", "ocr_engine", "night", "books"];
        for field in prefix {
            let Some((name,value)) = lines.next().and_then(|s| s.split_once('=')) else { return false };
            if name != field || !match field {
                "open_zoom" => matches!(value, "fit_width" | "fit_page" | "actual"),
                "ocr_engine" => !value.is_empty(),
                "highlight" | "last_check" => value.parse::<u64>().is_ok(),
                _ => matches!(value, "true" | "false"),
            } { return false; }
        }
        return lines.all(|s| s.split_once('=').is_some_and(|(k,v)|
            matches!(k, "aloud_speed" | "voice" | "drawing" | "language" | "window" | "update_found" | "update_later" | "session" | "recent") && !v.is_empty()));
    }
    use serde_json::Value;
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else { return false };
    let Some(obj) = v.as_object() else { return false };
    let only = |keys: &[&str]| obj.keys().all(|k| keys.contains(&k.as_str()));
    let id = |s: &Value| s.as_str().is_some_and(|s| s.len()==32 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    match key {
        "books/shelf-check.json" => only(&["revision","visible"]) && v["revision"].is_u64()
            && v["visible"].as_array().is_some_and(|ids| ids.iter().all(id)),
        "books/reader.json" => only(&["font","size","line","width","margin","align","paper","mode","fill","columns",
            "direction","furigana","fit","light","editing","sort","side","colored","colors","lang"])
            && v["paper"].is_string() && v["mode"].is_string() && v["size"].is_number()
            && v["editing"].is_boolean() && v["furigana"].is_boolean() && v["colors"].is_object(),
        "books/shelf.json" | "books/shelf.bak" => only(&["revision","books","folders","with_pdfs"])
            && obj.get("revision").is_none_or(Value::is_u64)
            && ["folders","with_pdfs"].iter().all(|k| v[*k].as_array().is_some_and(|a| a.iter().all(Value::is_string)))
            && v["books"].as_array().is_some_and(|a| a.iter().all(|b| id(&b["id"]) && b["path"].is_string()
                && b["hidden"].is_boolean() && b["tags"].is_array() && b["opened"].is_u64()
                && b["title"].is_string() && b["format"].is_string() && b["progress"].is_number())),
        _ => false,
    }
}

/// Only on explicit request. Never walk the shelf or follow a path stored in a record.
/// Check and mark the same open file, so a replacement cannot inherit the decision.
pub fn records(root: &Path) -> bool {
    use std::{io::Read, os::windows::{fs::{MetadataExt, OpenOptionsExt}, io::AsRawHandle}};
    use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FileDispositionInfo, SetFileInformationByHandle}};
    let mut complete = true;
    // The check of the shelf goes only with the shelf: kept alone, the next start would warn of an older
    // bookshelf that isn't there. (RECORDS has the shelf first.)
    let mut shelf_gone = false;
    for key in RECORDS {
        let p = root.join(key);
        if !no_links(&p) { return false; }
        if key == "books/shelf-check.json" && !shelf_gone {
            complete &= matches!(p.try_exists(), Ok(false));
            continue;
        }
        let Ok(_held) = crate::cache_guard::hold_chain(p.parent().unwrap()) else {
            if matches!(p.try_exists(),Ok(false)) { shelf_gone |= key == "books/shelf.json"; continue; }
            return false;
        };
        let handle = fs::File::options().access_mode(0x80010000).share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(&p);
        let f = match handle {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => { shelf_gone |= key == "books/shelf.json"; continue }
            Err(_) => { complete = false; continue; }
            Ok(f) => f,
        };
        let mut data = Vec::new();
        let limit = 16 << 20;
        if !f.metadata().is_ok_and(|m| m.is_file() && m.file_attributes() & 0x400 == 0 && m.len() <= limit)
            || (&f).take(limit+1).read_to_end(&mut data).is_err() || !recognized(key,&data)
            || !no_links(&p) {
            complete = false;
            continue;
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the exclusive file and disposition both remain live through this call.
        let marked = unsafe { SetFileInformationByHandle(HANDLE(f.as_raw_handle()), FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(), size_of::<FILE_DISPOSITION_INFO>() as u32) }.is_ok();
        shelf_gone |= marked && key == "books/shelf.json";
        complete &= marked;
    }
    complete
}

#[test]
fn the_shelf_check_goes_only_with_the_shelf() {
    let root = std::env::temp_dir().join(format!("shorui-records-{}", std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir_all(root.join("books")).unwrap();
    let check = root.join("books/shelf-check.json");
    // A shelf that isn't recognised stays, and so does its check: alone it would warn of an older shelf.
    fs::write(root.join("books/shelf.json"), r#"{"mine":1}"#).unwrap();
    fs::write(&check, r#"{"revision":2,"visible":[]}"#).unwrap();
    assert!(!records(&root));
    assert!(root.join("books/shelf.json").exists() && check.exists());
    fs::write(root.join("books/shelf.json"), r#"{"books":[],"folders":[],"with_pdfs":[]}"#).unwrap();
    assert!(records(&root));
    assert!(!root.join("books/shelf.json").exists() && !check.exists());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn record_identification() {
    let empty = br#"{"books":[],"folders":[],"with_pdfs":[]}"#;
    assert!(recognized("books/shelf.bak",empty));
    for path in ["books/marks/reader.json","notes.txt","books/shelf-damaged.json","other"] {
        assert!(!recognized(path,empty));
    }
    assert!(!recognized("books/shelf.json",br#"{"books":[{"path":"a.pdf"}],"folders":[],"with_pdfs":[]}"#));
    assert!(!recognized("books/shelf-check.json",br#"{"revision":2,"visible":["path"]}"#));
    assert!(recognized("books/shelf-check.json",br#"{"revision":2,"visible":[]}"#));
    assert!(!recognized("books/reader.json",br#"{"notes":"mine"}"#));
    assert!(!recognized("settings.txt",b"sidebar=true"));
    assert!(recognized("settings.txt",b"open_zoom=actual\nsidebar=true\nauto_update=true\nhighlight=2\nlast_check=1\nrestore_session=true\ntwo_page=false\nediting=false\nocr=false\nocr_engine=windows\nnight=false\nbooks=true\ndrawing=1|2|14\naloud_speed=1.25\nvoice=de|Microsoft Hedda\nvoice=ja|Microsoft Haruka\nlanguage=de\nwindow=1,2,3,4,0\n"));
    let reader = |more: &str| format!(r#"{{"size":1,"paper":"dark","mode":"pages","editing":false,"furigana":true,"colors":{{}}{more}}}"#);
    assert!(recognized("books/reader.json",reader(r#","lang":"de""#).as_bytes()));
    assert!(!recognized("books/reader.json",reader(r#","tongue":"de""#).as_bytes()));
}

/// The list of problems, and the folder several windows share it through (`problems/src/problem_share.rs`).
const LIST: &str = "Problems";
const NOTES: &str = "Problem notes";
/// All the list is made of.
const FILES: [&str; 3] = ["problems.txt", "problems.tmp", "open.txt"];

/// The folder itself is a real one, not a link (a symbolic link or a junction). The folders above it may be
/// links: a profile moved to another drive is still the user's own. A folder that isn't there yet is fine if
/// the nearest one above it is a folder; one that can't be read is not.
pub fn ordinary_folder(path: &Path) -> bool {
    if !path.is_absolute() || path.components().any(|p| matches!(p, std::path::Component::ParentDir)) {
        return false;
    }
    match fs::symlink_metadata(path) {
        Ok(m) => m.is_dir() && !m.file_type().is_symlink(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => path.ancestors().skip(1).find_map(|p| match fs::metadata(p) {
            Ok(m) => Some(m.is_dir()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => Some(false),
        }).unwrap_or(false),
        Err(_) => false,
    }
}

pub fn data_folders(data: &Path) -> bool {
    ordinary_folder(data) && [LIST, NOTES, "ocr-cache", "ocr", "dictionary", "webview"].iter().all(|d| ordinary_folder(&data.join(d)))
}

#[test]
fn only_plain_data_folders() {
    let id = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("shelf-path-{id}"));
    fs::create_dir(&dir).unwrap();
    assert!(data_folders(&dir));
    assert!(!ordinary_folder(Path::new("relative")));
    assert!(!ordinary_folder(&dir.join("a/../b")));
    fs::File::create_new(dir.join(NOTES)).unwrap();
    assert!(!data_folders(&dir));
    assert!(!ordinary_folder(&dir.join(NOTES).join("child")));
}

/// The folder `file` is in is a real one, not a link to somewhere else.
pub fn no_links(file: &Path) -> bool {
    file.parent().is_some_and(ordinary_folder)
}

/// A symbolic link or a junction: something that points somewhere else. Other reparse points, like
/// OneDrive's files that are only in the cloud, are the files themselves.
pub fn is_link(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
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

/// Removes the list's own files and then its empty folders, never whatever else is in them. Leave linked
/// folders alone. True if nothing of the list is left.
fn forget_problems(data: &Path, _admin: bool) -> bool {
    // Another program may be reading one of them, so this is tried for a moment.
    for wait in [0, 250, 250, 500] {
        std::thread::sleep(Duration::from_millis(wait));
        for f in ours(data) {
            // Asked every time: a link could have been put there in between.
            if no_links(&f) && !is_link(&f) {
                let _ = fs::remove_file(f);
            }
        }
        for d in [LIST, NOTES].map(|d| data.join(d)) {
            if no_links(&d) && !is_link(&d) {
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
/// the neural engine, the dictionary, and what WebView2 kept. In either mode stop before entering a redirected folder. Says what had to stay, or nothing.
pub fn forget(data: &Path, admin: bool) -> String {
    if fs::symlink_metadata(data).is_err() {
        return String::new();
    }
    if !data_folders(data) {
        return fill("{folder} leads to another folder through a link, so nothing in it was deleted.", &[("folder", &data.display())]);
    }
    let mut kept = Vec::new();
    if !forget_problems(data,admin) { kept.push(tr("problem records||in a list of what stayed")); }
    for name in ["ocr-cache","ocr","dictionary","webview"] {
        let folder = data.join(name);
        if matches!(fs::symlink_metadata(&folder), Err(e) if e.kind()==std::io::ErrorKind::NotFound) { continue; }
        if ordinary_folder(&folder) && name=="ocr-cache" {
            for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
                let _ = crate::cache_guard::remove_scan(&entry.path());
            }
        }
        if ordinary_folder(&folder) && matches!(name, "ocr"|"dictionary") {
            let _ = crate::cache_guard::engines(&folder,false);
        }
        // No inventory for WebView data. Only empty folders can go.
        if ordinary_folder(&folder) && fs::read_dir(&folder).is_ok_and(|mut d| d.next().is_none()) {
            let _ = fs::remove_dir(&folder);
        }
        if !matches!(fs::symlink_metadata(&folder), Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            kept.push(name);
        }
    }
    if ordinary_folder(data) && fs::read_dir(data).is_ok_and(|mut d| d.next().is_none()) {
        let _ = fs::remove_dir(data);
    }
    if kept.is_empty() { String::new() } else {
        fill("Files in use or unverified stayed in %LOCALAPPDATA%\\Shorui under {names}. They may contain reading data.", &[("names", &kept.join(", "))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, process::Command};

    const OURS: [&str; 5] = ["Problems/problems.txt", "Problems/problems.tmp", "Problems/open.txt", "Problem notes/leader", "Problem notes/note-12-20-0.txt"];
    const REST: [&str; 4] = ["ocr-cache/a.bin", "ocr/b.dll", "dictionary/d.bin", "webview/x/c"];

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
    fn unknown_files_in_cache_folders_stay() {
        let root = fresh("all");
        let data = root.join("Shorui");
        assert_eq!(forget(&data, false), "");
        for admin in [false, true] {
            fill(&data);
            let kept = forget(&data, admin);
            assert!(["ocr-cache","ocr","dictionary","webview"].iter().all(|d| kept.contains(d)));
            assert_eq!(there(&data, &REST),REST.len());
        }
        fill(&data);
        let theirs = ["Problems/diary.txt", "Problem notes/diary.txt", "Problem notes/2026-12-13.txt", "Problem notes/note-1-2.txt", "mine.txt"];
        for f in theirs {
            fs::write(data.join(f), "x").unwrap();
        }
        assert!(forget(&data, false).contains("unverified"));
        assert_eq!((there(&data, &OURS), there(&data, &REST), there(&data, &theirs)), (0, REST.len(), theirs.len()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn links_lead_nowhere() {
        let root = fresh("links");
        let (data, other) = (root.join("Shorui"), root.join("other"));
        let all = OURS.len() + REST.len();
        let whole = |d: &Path| there(d, &OURS) + there(d, &REST) == all;

        // The data folder itself. An administrator's rights aren't used behind it, and that is said.
        fill(&other);
        link(&data, &other);
        assert!(forget(&data, true).contains("through a link"));
        assert!(whole(&other));
        // A folder above it that is a link (a profile on another drive) is no stop: what is reached is still
        // the data folder itself, and only Shorui's own files in it go.
        link(&root.join("up"), &root);
        assert!(!forget(&root.join("up/other"), true).contains("through a link"));
        assert_eq!((there(&other, &OURS), there(&other, &REST)), (0, REST.len()));
        fs::remove_dir(root.join("up")).unwrap();
        fill(&other);
        assert!(forget(&data, false).contains("through a link"));
        assert!(whole(&other) && is_link(&data));
        fs::remove_dir(&data).unwrap();

        // The same stop applies to a redirected data subfolder.
        for admin in [false, true] {
            let data = root.join(format!("check-{admin}"));
            fill(&other);
            fs::create_dir_all(&data).unwrap();
            for f in [LIST, NOTES, "ocr-cache", "ocr", "dictionary", "webview"] {
                link(&data.join(f), &other.join(f));
            }
            assert!(forget(&data, admin).contains("through a link"));
            assert!(whole(&other) && data.exists());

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
            assert!(forget(&data, false).contains("unverified"));
            assert_eq!(there(&data,&REST), REST.len());
            assert_eq!(there(&data,&OURS), usize::from(f != REST[0]));
            drop(held);
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
