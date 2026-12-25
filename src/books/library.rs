//! The shelf: which books there are, where you are in each, and what you marked.
//!
//! Books stay where they are; only a list of them, small covers and your marks are kept, in
//! `%APPDATA%\Shorui\books`. A book is known by its contents, so one that was moved or renamed
//! gets its place and marks back when it is added again.

use crate::words::{self, fill, key, tr};
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    book::{self, Book},
    files,
};
use crate::settings::write_safely;
use shorui_problems::{Detail, Problem, note};

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub path: PathBuf,
    pub title: String,
    pub author: String,
    pub series: String,
    pub number: f32,
    pub language: String,
    pub format: String,
    pub cover: bool,
    /// Unix times.
    pub added: u64,
    pub opened: u64,
    /// From 0 to 1.
    pub progress: f32,
    pub finished: bool,
    /// Which chapter, and how many letters into it.
    pub chapter: u32,
    pub offset: u32,
    /// Taken off the shelf by hand: a folder brings it back only when asked to.
    pub hidden: bool,
    /// When that was.
    pub removed: u64,
    /// Categories, as you named them.
    pub tags: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Shelf {
    /// Absent in older lists. The companion counter survives a restore of just this file.
    pub revision: u64,
    pub books: Vec<Entry>,
    /// Looked through for new books whenever the shelf opens.
    pub folders: Vec<PathBuf>,
    /// Those of them whose PDFs come to the shelf, too.
    pub with_pdfs: Vec<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    revision: u64,
    visible: Vec<String>,
}

impl Checkpoint {
    fn for_shelf(s: &Shelf) -> Self {
        Self { revision: s.revision, visible: s.books.iter().filter(|b| !b.hidden).map(|b| b.id.clone()).collect() }
    }

    fn missing_from(&self, s: &Shelf) -> usize {
        let shown: std::collections::HashSet<_> = s.books.iter().filter(|b| !b.hidden).map(|b| &b.id).collect();
        self.visible.iter().filter(|id| !shown.contains(id)).count()
    }
}

#[derive(Serialize, Clone)]
pub struct Difference {
    reason: &'static str,
    shown: usize,
    later: usize,
    backup: usize,
    waiting: usize,
}

/// Anything the page keeps as it likes: marks of one book, or the reading settings.
pub type Notes = serde_json::Value;

pub struct Library {
    dir: PathBuf,
    /// One change at a time in this window. [`Library::lock`] is for the other ones.
    busy: Mutex<()>,
    /// Where copies of added books are, and whether the list was looked at ([`Library::missing`]).
    #[cfg(any(test, not(windows)))]
    own: std::sync::OnceLock<PathBuf>,
    #[cfg(any(test, not(windows)))]
    sure: std::sync::atomic::AtomicBool,
    /// There were copies at the start: a list gone together with its copy lost them.
    #[cfg(any(test, not(windows)))]
    had: std::sync::atomic::AtomicBool,
}

/// Opens a file so that others can't, or not for writing (`share`), as Windows does it. On Android
/// there is one Shorui, and [`Library::busy`] is enough.
fn alone(o: &mut std::fs::OpenOptions, share: u32) -> &mut std::fs::OpenOptions {
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(o, share);
    #[cfg(not(windows))]
    let _ = share;
    o
}

/// Keep a damaged version without replacing any earlier one. The original remains
/// until a successful save. Never move a different window's newly saved file.
fn keep_damaged(first: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::io::ErrorKind::AlreadyExists;
    for n in 1..=1000 {
        let path = if n == 1 { first.to_owned() } else {
            let stem = first.file_stem().and_then(|s| s.to_str()).ok_or(std::io::ErrorKind::InvalidInput)?;
            first.with_file_name(format!("{stem}-{n}.json"))
        };
        match std::fs::File::create_new(&path) {
            Ok(mut out) => {
                out.write_all(bytes)?;
                return out.sync_all();
            }
            Err(e) if e.kind() == AlreadyExists => {
                if path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
                    && std::fs::read(path).is_ok_and(|previous| previous == bytes) {
                    return Ok(())
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(AlreadyExists.into())
}

#[test]
fn an_eleventh_damaged_copy_is_kept() {
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("reader-backup-{stamp}"));
    std::fs::create_dir(&dir).unwrap();
    let first = dir.join("shelf-damaged.json");
    for n in 1..=11 {
        let bytes = format!("partial {n}");
        keep_damaged(&first, bytes.as_bytes()).unwrap();
        keep_damaged(&first, bytes.as_bytes()).unwrap();
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 11);
    assert_eq!(std::fs::read(dir.join("shelf-damaged-10.json")).unwrap(), b"partial 10");
    assert_eq!(std::fs::read(dir.join("shelf-damaged-11.json")).unwrap(), b"partial 11");
}

/// Books found in one folder.
const MOST_FOUND: usize = 20_000;
const MOST_NOTES: usize = 16 << 20;
const BUSY: &str = key("Another program is holding Shorui's files. Try again in a moment.");
/// `keep_damaged` found all its names taken: nothing more can be kept aside, so nothing is written over.
const FULL: &str = key("Shorui has kept 1000 damaged copies of this in its folder and can't keep more. Move some of the \"damaged\" files out of it, then try again.");
/// Says that `shelf-check.json` is there but isn't a check Shorui can read.
const CHECK_DAMAGED: &str = "damaged check";

impl Library {
    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(dir.join("covers"));
        let _ = std::fs::create_dir_all(dir.join("marks"));
        let me = Self {
            dir,
            busy: Mutex::new(()),
            #[cfg(any(test, not(windows)))]
            own: Default::default(),
            #[cfg(any(test, not(windows)))]
            sure: Default::default(),
            #[cfg(any(test, not(windows)))]
            had: Default::default(),
        };
        me.after_crash();
        me
    }

    /// Held while something is read, changed and written back, because a second window has the same
    /// files. Let go of when dropped, and by Windows if Shorui ends. An error if the other window
    /// has it for ten seconds: going on without it could throw away what that one saves.
    ///
    /// Whoever wants it first takes the place at the front, waits there, and then gives that place up.
    /// Without it, a window that saves one thing after the other always found the lock free again at
    /// once, and the other one could miss it for the whole ten seconds.
    fn lock(&self) -> Result<std::fs::File, String> {
        let mut how = std::fs::File::options();
        alone(how.write(true).create(true).truncate(false), 0);
        #[cfg(windows)]
        let _front = {
            use std::os::windows::fs::OpenOptionsExt;
            // It may write (GENERIC_WRITE) and delete (DELETE), and the file goes with its handle.
            self.one_at_a_time("lock-next", how.clone().access_mode(0x4001_0000).custom_flags(0x0400_0000))?
        };
        self.one_at_a_time("lock", &how)
    }

    fn one_at_a_time(&self, name: &str, how: &std::fs::OpenOptions) -> Result<std::fs::File, String> {
        let start = std::time::Instant::now();
        loop {
            match how.open(self.dir.join(name)) {
                Ok(f) => return Ok(f),
                // 5 and 32: someone has it, or is looking at it.
                Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) && start.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(3)),
                Err(e) => {
                    note(Problem::ShelfSave, &e);
                    return Err(if e.raw_os_error() == Some(32) { tr(BUSY).into() } else { fill("The bookshelf couldn't be saved: {why}", &[("why", &e)]) });
                }
            }
        }
    }

    fn list(&self) -> PathBuf {
        self.dir.join("shelf.json")
    }

    /// The check written with the last save. [`CHECK_DAMAGED`] if it can't be understood (`change` then counts the
    /// shelf as out of date and writes a fresh one), [`BUSY`] if it can't be read right now.
    fn checkpoint(&self) -> Result<Option<Checkpoint>, String> {
        match std::fs::read(self.dir.join("shelf-check.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| CHECK_DAMAGED.into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(tr(BUSY).into()),
        }
    }

    fn out_of_date(&self, s: &Shelf) -> bool {
        match self.checkpoint() {
            Ok(Some(last)) => last.revision != s.revision || last.missing_from(s) > 0,
            Ok(None) => s.revision != 0,
            Err(_) => true,
        }
    }

    /// Read-only. Never repair files or start a parser just to display the comparison.
    pub fn compare(&self) -> (Shelf, Option<Difference>) {
        let raw = std::fs::read(self.list());
        let primary = raw.as_ref().ok().and_then(|b| serde_json::from_slice::<Shelf>(b).ok());
        let absent = raw.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        let backup_path = self.dir.join("shelf.bak");
        let checked = self.checkpoint();
        let last = checked.as_ref().ok().and_then(Option::as_ref);
        let pending = std::fs::read(self.dir.join("missing.json")).ok()
            .and_then(|b| serde_json::from_slice::<Vec<PathBuf>>(&b).ok()).unwrap_or_default();
        let reason = match &primary {
            None if absent && !backup_path.exists() && matches!(checked, Ok(None)) && pending.is_empty() => return (Shelf::default(), None),
            None if absent => "missing",
            None => "unavailable",
            Some(s) if checked.is_err() || (s.revision != 0 && last.is_none()) => "unchecked",
            Some(s) if last.is_some_and(|c| c.revision != s.revision || c.missing_from(s) > 0) => "older",
            Some(s) if s.books.is_empty() && backup_path.exists() => "empty",
            Some(_) if !pending.is_empty() => "waiting",
            Some(_) => return (primary.unwrap_or_default(), None),
        };
        let backup = std::fs::read(backup_path).ok().and_then(|b| serde_json::from_slice::<Shelf>(&b).ok()).unwrap_or_default();
        let shown = primary.unwrap_or_else(|| backup.clone());
        let difference = Difference {
            reason, shown: shown.books.iter().filter(|b| !b.hidden).count(),
            later: last.map_or(0, |c| c.missing_from(&shown)),
            backup: Checkpoint::for_shelf(&backup).missing_from(&shown),
            waiting: pending.len(),
        };
        (shown, Some(difference))
    }

    pub fn shelf(&self) -> Shelf {
        self.read().unwrap_or_default()
    }

    /// The copy from some other day, for a list that is gone or broke. `None` when there is one but it can't be read right now.
    fn copy(&self) -> Option<Shelf> {
        let mut why = Detail::None;
        for _ in 0..20 {
            match std::fs::read(self.dir.join("shelf.bak")) {
                Ok(b) => return Some(serde_json::from_slice(&b).unwrap_or_default()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Shelf::default()),
                Err(e) => {
                    why = (&e).into();
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        note(Problem::ShelfRead, why);
        None
    }

    /// `None` when there is a list, or only its copy, but it can't be read right now.
    fn read(&self) -> Option<Shelf> {
        let mut why = Detail::None;
        for _ in 0..20 {
            match std::fs::read(self.list()) {
                Ok(b) => {
                    return serde_json::from_slice(&b).ok().or_else(|| {
                        // Even a shelf checked at startup can break while it is open.
                        #[cfg(any(test, not(windows)))]
                        self.sure.store(false, std::sync::atomic::Ordering::Relaxed);
                        note(Problem::ShelfDamaged, Detail::None);
                        keep_damaged(&self.dir.join("shelf-damaged.json"), &b).ok()?;
                        self.copy()
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // A brand new shelf has neither file. Its first book isn't a lost one.
                    #[cfg(any(test, not(windows)))]
                    if self.dir.join("shelf.bak").exists() || self.had.load(std::sync::atomic::Ordering::Relaxed) {
                        self.sure.store(false, std::sync::atomic::Ordering::Relaxed);
                    }
                    return self.copy();
                }
                // A backup program may be busy with it.
                Err(e) => {
                    why = (&e).into();
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        note(Problem::ShelfRead, why);
        None
    }

    /// Changes the shelf. Always from what is on disk, because a second window has one too.
    pub fn change<T>(&self, f: impl FnOnce(&mut Shelf) -> T) -> Result<T, String> {
        let _busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let _lock = self.lock()?;
        // Read first: falling back to yesterday's copy invalidates the earlier check.
        let mut s = self.read().ok_or_else(|| if self.dir.join("shelf-damaged-1000.json").exists() { tr(FULL) } else { tr(BUSY) })?;
        // A check that can't be understood (a crash, or another program) says nothing: it is kept aside like a
        // damaged shelf, the shelf counts as out of date (so lost copies are written down first), and a fresh
        // check is written with this save. Otherwise no change could ever be saved again.
        let (previous, stale) = match self.checkpoint() {
            Err(e) if e == CHECK_DAMAGED => {
                note(Problem::ShelfCheckDamaged, Detail::None);
                let file = self.dir.join("shelf-check.json");
                let bytes = std::fs::read(&file).map_err(|_| tr(BUSY))?;
                keep_damaged(&self.dir.join("shelf-check-damaged.json"), &bytes)
                    .map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { tr(FULL) } else { tr(BUSY) })?;
                (None, true)
            }
            previous => (previous?, self.out_of_date(&s)),
        };
        // Can't be reached in practice; if it ever is, the count just stays where it is.
        let revision = s.revision.max(previous.map_or(0, |c| c.revision)).saturating_add(1);
        // A list that broke may not be replaced before it is written down which books it lost.
        #[cfg(any(test, not(windows)))]
        if self.own.get().is_some() && (stale || !self.sure.load(std::sync::atomic::Ordering::Relaxed)
            || (s.books.is_empty() && self.dir.join("shelf.bak").exists())) {
            self.missing()?;
        }
        let out = f(&mut s);
        s.revision = revision;
        let b = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
        // A copy from some other day.
        let bak = self.dir.join("shelf.bak");
        let age = std::fs::metadata(&bak).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if !stale && age.is_none_or(|a| a > Duration::from_secs(86_400)) {
            if let Ok(previous) = std::fs::read(self.list())
                && serde_json::from_slice::<Shelf>(&previous).is_ok_and(|old| !old.books.is_empty()) {
                // Only a copy: if it can't be written, the one before stays whole and the shelf is still saved.
                let _ = write_safely(&bak, &previous, None).inspect_err(|e| note(Problem::ShelfCopy, e));
            }
        }
        // Publish the counter first. A crash between writes leaves a detectable gap.
        let checkpoint = serde_json::to_vec(&Checkpoint::for_shelf(&s)).map_err(|e| e.to_string())?;
        write_safely(&self.dir.join("shelf-check.json"), &checkpoint, None)
            .inspect_err(|e| note(Problem::ShelfSave, e)).map_err(|e| fill("The bookshelf couldn't be saved: {why}", &[("why", &e)]))?;
        write_safely(&self.list(), &b, None).inspect_err(|e| note(Problem::ShelfSave, e)).map_err(|e| fill("The bookshelf couldn't be saved: {why}", &[("why", &e)]))?;
        Ok(out)
    }

    // ---- copies nobody else has
    //
    // On Android, an added book is copied into a folder of its own, and often that is the only copy.
    // Those the list doesn't know are cleared away after a while. But a list that broke is followed
    // by its copy from some other day, which doesn't know the newest books. So their folders are
    // written down first ("missing.json"): they stay until the book is back on the shelf.

    /// `own`: where the folders with the copies are. Clears away those that nobody can get back to
    /// any more: of books taken off the shelf, and old ones that were replaced by the same book
    /// under another name. True if books have to come back ([`Library::put_back`]).
    #[cfg(any(test, not(windows)))]
    pub fn tidy(&self, own: PathBuf) -> bool {
        let own = self.own.get_or_init(|| own);
        self.had.store(folders(own).is_ok_and(|f| !f.is_empty()), std::sync::atomic::Ordering::Relaxed);
        // The list can't say what it lost, or that can't be written down: everything stays.
        let Ok(missing) = self.missing() else { return false };
        let books = self.shelf().books;
        for dir in folders(own).unwrap_or_default().into_iter().filter(|d| !books.is_empty() && !missing.contains(d)) {
            let Some(file) = only_copy(own, &dir) else { continue };
            // A week says nothing about whether this was someone's only copy.
            let made = file.metadata().and_then(|m| m.modified()).ok();
            let old = made.and_then(|t| t.elapsed().ok()).is_some_and(|a| a > Duration::from_secs(7 * 86_400));
            let gone = match books.iter().find(|b| b.path == file) {
                // A copy that is newer than that was added again since. An older list doesn't know.
                Some(b) => b.hidden && id(&file).as_ref() == Some(&b.id) && match b.removed {
                    0 => old,
                    at => made.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).is_some_and(|t| t.as_secs() <= at),
                },
                None => {
                    old && books.iter().any(|b| !b.hidden && b.path.file_name() == file.file_name()
                        && b.path.parent().is_some_and(|p| only_copy(own, p).as_ref() == Some(&b.path))
                        && identical(&file, &b.path))
                }
            };
            if gone {
                let _ = std::fs::remove_file(&file);
                let _ = std::fs::remove_dir(&dir);
            }
        }
        !missing.is_empty()
    }

    /// The folders with copies of books the list lost. Finds out whether it broke, and writes down
    /// what is missing before anything can be saved over it. An error if either isn't possible.
    #[cfg(any(test, not(windows)))]
    fn missing(&self) -> Result<Vec<PathBuf>, String> {
        use std::io::ErrorKind::NotFound;
        let (mut missing, mut broke) = match std::fs::read(self.dir.join("missing.json")) {
            Ok(b) => serde_json::from_slice::<Vec<PathBuf>>(&b).map_or((Vec::new(), true), |m| (m, false)),
            Err(e) if e.kind() == NotFound => (Vec::new(), false),
            Err(e) => return Err(e.to_string()),
        };
        broke |= match std::fs::read(self.list()) {
            Ok(b) => serde_json::from_slice::<Shelf>(&b).map_or(true, |s| s.books.is_empty() || self.out_of_date(&s)),
            Err(e) if e.kind() == NotFound => true,
            Err(e) => return Err(e.to_string()),
        };
        if broke {
            let all = self.own.get().map_or(Ok(Vec::new()), |own| folders(own)).map_err(|e| e.to_string())?;
            let books = self.read().ok_or(tr(BUSY))?.books;
            // One taken off has no copy after the next start. If it's still there, it may have been
            // put back on the shelf after the list's copy was made.
            let on: Vec<_> = books.iter().filter(|b| !b.hidden).filter_map(|b| b.path.parent()).collect();
            let lost: Vec<_> = all.into_iter().filter(|d| !on.contains(&d.as_path()) && !missing.contains(d)).collect();
            missing.extend(lost);
            let current = std::fs::read(self.dir.join("missing.json")).ok().and_then(|b| serde_json::from_slice::<Vec<PathBuf>>(&b).ok());
            if current.as_ref() != Some(&missing) && !missing.is_empty() {
                self.set_missing(&missing)?;
            }
        }
        self.sure.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(missing)
    }

    #[cfg(any(test, not(windows)))]
    fn set_missing(&self, missing: &[PathBuf]) -> Result<(), String> {
        let file = self.dir.join("missing.json");
        if missing.is_empty() {
            return match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let b = serde_json::to_vec(missing).map_err(|e| e.to_string())?;
        write_safely(&file, &b, None).map_err(|e| e.to_string())
    }

    /// Puts the books the list lost back on the shelf, one after the other. One that can't be read
    /// keeps its copy and is tried again at the next start. `news`: the shelf has changed.
    #[cfg(any(test, not(windows)))]
    pub fn put_back(&self, now: u64, mut news: impl FnMut()) {
        let Ok(mut missing) = self.missing() else { return };
        let trouble = self.trouble();
        for (i, dir) in missing.clone().into_iter().enumerate() {
            let Some(own) = self.own.get() else { return };
            if dir.parent() != Some(own.as_path()) { continue; }
            let back = match only_copy(own, &dir) {
                // One that can't be opened comes back by its title, like one Shorui didn't survive twice:
                // otherwise it would stay off the shelf for good.
                Some(file) if trouble.get(&file).is_none_or(|n| *n < 2) => {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.back(file.clone(), now))).unwrap_or(false)
                        || self.restore_title(file, now)
                }
                Some(file) => self.restore_title(file, now),
                // Gone, or an empty folder: nothing is waiting there any more (`tidy` takes the folder).
                None => match dir.symlink_metadata() {
                    Err(e) => e.kind() == std::io::ErrorKind::NotFound,
                    Ok(m) => m.is_dir() && !m.is_symlink() && dir.read_dir().is_ok_and(|mut d| d.next().is_none()),
                },
            };
            if back {
                missing.retain(|d| *d != dir);
                // At once: it may be taken off the shelf again, and then it has to stay off.
                let _ = self.set_missing(&missing);
            }
            if i % 24 == 23 {
                news();
            }
        }
        news();
    }

    /// Android may have ended the process twice while reading the book. Avoid another
    /// automatic parse. The cover can wait until the user adds the book by hand.
    #[cfg(any(test, not(windows)))]
    fn restore_title(&self, file: PathBuf, now: u64) -> bool {
        let format = match book::format(&file) {
            Some("fbz") => "fb2",
            Some("azw" | "prc") => "mobi",
            Some(f) => f,
            None => return false,
        };
        let Some(id) = id(&file) else { return false };
        let title = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        self.change(|s| {
            if let Some(book) = s.books.iter_mut().find(|e| e.id == id) {
                if book.hidden || !files::exists(&book.path) {
                    book.path = file;
                    book.hidden = false;
                }
            } else {
                s.books.push(Entry { id, path: file, title, added: now, format: format.into(), ..Default::default() });
            }
        }).is_ok()
    }

    /// True if this book is on the shelf now.
    #[cfg(any(test, not(windows)))]
    fn back(&self, file: PathBuf, now: u64) -> bool {
        let id = match self.shelf().books.into_iter().find(|b| b.path == file) {
            Some(b) if !b.hidden => return true,
            Some(b) => b.id,
            None => match self.add_all(&[file.clone()], false, now).pop() {
                Some(Ok(b)) if b.hidden => b.id,
                Some(Ok(_)) => return true,
                _ => return false,
            },
        };
        self.change(|s| s.books.iter_mut().filter(|b| b.id == id).for_each(|b| (b.path, b.hidden) = (file.clone(), false))).is_ok()
    }

    // ---- books that bring Shorui down
    //
    // A book found in a folder is read by itself, so one that ends Shorui would do it again at every
    // start. Its name is written down before it is read. If it's still there at the next start,
    // that counts against it, and the second time the book is left alone until it's added by hand.

    fn trouble(&self) -> HashMap<PathBuf, u8> {
        std::fs::read(self.dir.join("trouble.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn set_trouble(&self, t: &HashMap<PathBuf, u8>) {
        if let Ok(b) = serde_json::to_vec(t) {
            let _ = write_safely(&self.dir.join("trouble.json"), &b, None);
        }
    }

    fn after_crash(&self) {
        let mut trouble = self.trouble();
        let before = trouble.len();
        let mut found = false;
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("trying-")) {
            // A window that is still reading holds on to its file.
            if !e.file_type().is_ok_and(|t| t.is_file()) || !our_attempt(&e.file_name().to_string_lossy()) { continue }
            let mut name = String::new();
            let Ok(mut f) = alone(std::fs::File::options().read(true), 0).open(e.path()) else { continue };
            if f.read_to_string(&mut name).is_ok() && !name.is_empty() && before < 10_000 {
                let count = trouble.entry(name.into()).or_default();
                *count = count.saturating_add(1);
                found = true;
            }
            drop(f);
            let _ = std::fs::remove_file(e.path());
        }
        if found {
            self.set_trouble(&trouble);
        }
    }

    /// Writes down which book is being read, until it is dropped.
    fn trying(&self, path: &Path) -> Trying {
        let file = self.dir.join(format!("trying-{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        // Others may look at it, but not take it away.
        let held = alone(std::fs::File::options().write(true).create_new(true), 1).open(&file).ok();
        if let (Some(mut f), Some(p)) = (held.as_ref(), path.to_str()) {
            let _ = std::io::Write::write_all(&mut f, p.as_bytes());
        }
        Trying(file, held)
    }

    /// Puts books in a category, or takes them out of it.
    pub fn tag(&self, ids: &[&str], tag: &str, on: bool) -> Result<(), String> {
        let tag = tag_name(tag).ok_or(tr("Give the category a name."))?;
        let ids: std::collections::HashSet<_> = ids.iter().copied().collect();
        self.change(|s| {
            for b in s.books.iter_mut().filter(|b| ids.contains(b.id.as_str())) {
                b.tags.retain(|t| *t != tag);
                if on {
                    b.tags.push(tag.clone());
                }
            }
        })
    }

    /// Gives a category another name. Without one it is taken off all books.
    pub fn retag(&self, from: &str, to: &str) -> Result<(), String> {
        let to = tag_name(to);
        self.change(|s| {
            for b in s.books.iter_mut().filter(|b| b.tags.iter().any(|t| t == from)) {
                b.tags.retain(|t| t != from && Some(t) != to.as_ref());
                b.tags.extend(to.clone());
            }
        })
    }

    pub fn find(&self, id: &str) -> Option<Entry> {
        self.shelf().books.into_iter().find(|b| b.id == id)
    }

    /// Puts books on the shelf, or finds them there, with the list written once. `by_hand`: not
    /// from a folder. `now`: the same for all books that come together.
    pub fn add_all(&self, paths: &[PathBuf], by_hand: bool, now: u64) -> Vec<Result<Entry, String>> {
        let known = self.shelf().books;
        // The book, whether that is news, and which one it was before if the file has other contents now.
        let read = |path: &PathBuf| -> Result<(Entry, bool, Option<(String, bool)>), String> {
            let path = files::absolute(path);
            // The list couldn't be written with such a name in it.
            path.to_str().ok_or(tr("Windows can't write this file name properly. Rename it and add it again."))?;
            let id = id(&path).ok_or(tr("The file can't be read."))?;
            let k = known.iter().find(|b| b.id == id);
            if let Some(k) = k.filter(|k| !by_hand && (k.hidden || k.path == path || files::exists(&k.path))) {
                return Ok((k.clone(), false, None));
            }
            let _trying = (!by_hand).then(|| self.trying(&path));
            let b = std::panic::catch_unwind(|| book::open(&path)).map_err(|_| tr(book::DAMAGED))??;
            let format = match book::format(&path) {
                Some("fbz") => "fb2",
                Some("azw" | "prc") => "mobi",
                f => f.unwrap_or(""),
            };
            let cover = self.make_cover(&id, &b);
            // The one without changes first: the other one stays anyway.
            let before = known.iter().filter(|k| k.id != id && k.path == path && k.title == b.meta.title).min_by_key(|k| self.is_changed(k));
            let before = before.map(|k| (k.id.clone(), self.same(k, &id, &path, &b)));
            let e = Entry {
                cover,
                id,
                format: format.into(),
                path,
                title: b.meta.title,
                author: b.meta.author,
                language: b.meta.language,
                series: b.meta.series,
                number: if b.meta.number.is_finite() { b.meta.number } else { 0.0 },
                added: now,
                ..Default::default()
            };
            Ok((e, true, before))
        };
        let found: Vec<_> = paths.iter().map(read).collect();
        // Nobody asked for those in a folder.
        for (p, f) in paths.iter().zip(&found).filter(|_| by_hand) {
            if let Err(why) = f {
                unopened(p, why);
            }
        }
        if !found.iter().flatten().any(|f| f.1) {
            return found.into_iter().map(|f| f.map(|f| f.0)).collect();
        }
        if by_hand {
            let mut t = self.trouble();
            let known = t.len();
            t.retain(|p, _| !paths.contains(p));
            if t.len() < known {
                self.set_trouble(&t);
            }
        }
        let good: Vec<_> = found.iter().map(|f| f.is_ok()).collect();
        let saved = self.change(|s| {
            let mut put = |(e, new, before): (Entry, bool, Option<(String, bool)>)| match s.books.iter_mut().find(|b| b.id == e.id) {
                Some(b) if new => {
                    // Known by its contents: your place in it stays.
                    let Entry { added, opened, progress, finished, chapter, offset, .. } = *b;
                    let tags = std::mem::take(&mut b.tags);
                    *b = Entry { added, opened, progress, finished, chapter, offset, tags, ..e };
                    b.clone()
                }
                Some(b) => b.clone(),
                None => {
                    // The same file with other contents, from a program that tidies books, say.
                    if let Some((b, same)) = before.and_then(|(id, same)| Some((s.books.iter_mut().find(|b| b.id == id)?, same))) {
                        let e = if same {
                            if let (Some(old), Some(new)) = (self.file("marks", &b.id, "json"), self.file("marks", &e.id, "json")) {
                                if !new.exists() {
                                    let _ = std::fs::copy(old, new);
                                }
                            }
                            let Entry { added, opened, progress, finished, chapter, offset, .. } = *b;
                            Entry { added, opened, progress, finished, chapter, offset, tags: b.tags.clone(), ..e }
                        } else {
                            e
                        };
                        // What was changed in the old one doesn't fit the new one, so it stays beside it.
                        if self.is_changed(b) {
                            s.books.push(e.clone());
                        } else {
                            *b = e.clone();
                        }
                        return e;
                    }
                    s.books.push(e.clone());
                    e
                }
            };
            found.into_iter().map(|f| f.map(&mut put)).collect()
        });
        saved.unwrap_or_else(|e| good.into_iter().map(|ok| Err(if ok { e.clone() } else { book::DAMAGED.into() })).collect())
    }

    /// Whether something was changed in this book on the shelf.
    pub fn is_changed(&self, e: &Entry) -> bool {
        self.edited(&e.id, "pdf").is_some_and(|f| f.is_file()) || self.edited(&e.id, "json").is_some_and(|f| super::edit::changed(&f))
    }

    /// Whether a file that has other contents than `old` is still the same book. One that has its title
    /// from inside is. Of the others only the file has the same name.
    fn same(&self, old: &Entry, id: &str, path: &Path, b: &Book) -> bool {
        if path.file_stem().is_none_or(|s| s.to_string_lossy() != b.meta.title) {
            return true;
        }
        if b.kind != book::Kind::Flow {
            return self.cover(&old.id).is_some_and(|c| self.cover(id) == Some(c));
        }
        let Ok(marks) = self.notes(&old.id) else { return true };
        let bare = |t: &str| t.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let words: Vec<_> = marks["highlights"].as_array().into_iter().flatten().filter_map(|h| h["text"].as_str()).map(bare).filter(|t| !t.is_empty()).collect();
        words.is_empty() || b.spine.iter().filter_map(|c| b.source.get(&c.href)).any(|f| {
            let text = bare(&super::xml::parse(&book::decode(&f.bytes)).text());
            words.iter().any(|w| text.contains(w))
        })
    }

    /// Book files in a folder that aren't on the shelf yet.
    pub fn look(&self, folder: &Path) -> Vec<PathBuf> {
        let s = self.shelf();
        let pdfs = s.with_pdfs.iter().any(|f| f == folder);
        let mut known: std::collections::HashSet<PathBuf> = s.books.into_iter().map(|b| b.path).collect();
        known.extend(self.trouble().into_iter().filter(|t| t.1 > 1).map(|t| t.0));
        let mut out = files::list(folder, MOST_FOUND, |p| book::format(p).is_some_and(|f| if f == "pdf" { pdfs } else { f != "txt" && book::KINDS.contains(&f) }) && !known.contains(p));
        out.sort();
        out
    }

    fn file(&self, kind: &str, id: &str, ext: &str) -> Option<PathBuf> {
        // Ids come back from the page: nothing but hex digits may reach a path.
        (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| self.dir.join(kind).join(format!("{id}.{ext}")))
    }

    pub fn cover(&self, id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.file("covers", id, "jpg")?).ok()
    }

    /// Something was blacked out in this file, so the shelf's picture of its first page goes at once. True if the shelf
    /// has the file: then [`Library::renew`] is to come.
    #[cfg(windows)]
    pub fn forget_cover(&self, path: &Path) -> bool {
        let of: Vec<_> = self.shelf().books.into_iter().filter(|b| same_file(&b.path, path)).collect();
        of.iter().filter_map(|b| self.file("covers", &b.id, "jpg")).for_each(|f| drop(std::fs::remove_file(f)));
        !of.is_empty()
    }

    /// The same file has other contents now: a new picture, and your place in it stays.
    #[cfg(windows)]
    pub fn renew(&self, path: &Path, now: u64) {
        let of: Vec<_> = self.shelf().books.into_iter().filter(|b| same_file(&b.path, path)).collect();
        let book = std::panic::catch_unwind(|| book::open(path)).ok().and_then(Result::ok);
        // The old entries get it too. By it the shelf knows that it's still the same one.
        let drawn: Vec<_> = of.iter().map(|b| (b.id.clone(), book.as_ref().is_some_and(|new| self.make_cover(&b.id, new)))).collect();
        if drawn.iter().any(|d| !d.1) {
            let _ = self.change(|s| s.books.iter_mut().for_each(|b| b.cover &= !drawn.iter().any(|(id, ok)| *id == b.id && !ok)));
        }
        if let Some(b) = of.iter().find(|b| !b.hidden).filter(|_| book.is_some()) {
            self.add_all(std::slice::from_ref(&b.path), false, now);
        }
    }

    fn make_cover(&self, id: &str, b: &Book) -> bool {
        let Some(file) = self.file("covers", id, "jpg") else { return false };
        let picture = b.cover.as_ref().and_then(|c| b.source.get(c)).and_then(|f| shrink(&f.bytes));
        picture.is_some_and(|p| write_safely(&file, &p, None).is_ok())
    }

    /// Where the changed copy of a book is, if there is one.
    pub fn edited(&self, id: &str, ext: &str) -> Option<PathBuf> {
        self.file("edited", id, ext)
    }

    /// Pages of a comic with your text drawn on them, for a copy that is being made.
    pub fn drawn(&self) -> PathBuf {
        self.dir.join("drawn")
    }

    /// A folder for files on their way out of Shorui.
    pub fn out(&self) -> PathBuf {
        self.dir.join("out")
    }

    fn notes_file(&self, id: &str) -> Option<PathBuf> {
        if id == "reader" { Some(self.dir.join("reader.json")) } else { self.file("marks", id, "json") }
    }

    /// The marks of a book, or the reading settings (`reader`). An error if there are some that
    /// can't be read right now: taking that for none would lose them at the next save.
    pub fn notes(&self, id: &str) -> Result<Notes, String> {
        let Some(file) = self.notes_file(id) else { return Ok(Notes::Null) };
        for _ in 0..20 {
            match std::fs::read(&file) {
                Ok(b) => {
                    if let Ok(saved) = serde_json::from_slice(&b) { return Ok(saved) }
                    shorui_problems::notes_damaged();
                    keep_damaged(&file.with_extension("damaged.json"), &b)
                        .map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { tr(FULL) } else { tr(BUSY) })?;
                    return Ok(Notes::Null);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Notes::Null),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        shorui_problems::notes_unread();
        Err(tr(BUSY).into())
    }

    /// Saves notes. `base` is what the page started from: what another window changed since then
    /// is kept. Gives back what is now saved.
    pub fn set_notes(&self, id: &str, base: &Notes, v: &Notes) -> Result<Notes, String> {
        let file = self.notes_file(id).ok_or(tr("No such book."))?;
        let _busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let _lock = self.lock()?;
        let v = merge(base, v, &self.notes(id)?);
        let b = serde_json::to_vec(&v).map_err(|e| e.to_string())?;
        if b.len() > MOST_NOTES {
            return Err(tr("Too many notes.").into());
        }
        write_safely(&file, &b, None).inspect_err(shorui_problems::not_saved).map_err(|e| e.to_string())?;
        Ok(v)
    }
}

/// When a file was written and how long it is, or nothing if it isn't there: whether another window changed it.
pub(super) fn stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// `mine`, made from `base`, put together with what someone else made from it. Lists are merged
/// item by item; of anything else, the one that was changed wins, and mine if both were.
fn merge(base: &Notes, mine: &Notes, theirs: &Notes) -> Notes {
    if theirs == base || theirs.is_null() {
        return mine.clone();
    }
    match (mine, theirs) {
        (Notes::Object(m), Notes::Object(t)) => {
            let keys: std::collections::BTreeSet<_> = m.keys().chain(t.keys()).collect();
            let get = |v: &Notes, k: &str| v.get(k).cloned().unwrap_or(Notes::Null);
            keys.into_iter().map(|k| (k.clone(), merge(&get(base, k), &get(mine, k), &get(theirs, k)))).collect::<serde_json::Map<_, _>>().into()
        }
        (Notes::Array(m), Notes::Array(t)) => {
            let none = Vec::new();
            let b = base.as_array().unwrap_or(&none);
            let mut out: Vec<_> = t.iter().filter(|x| m.contains(x) || !b.contains(x)).cloned().collect();
            for x in m.iter().filter(|x| !b.contains(x)) {
                if !out.contains(x) {
                    out.push(x.clone());
                }
            }
            out.into()
        }
        _ if mine == base => theirs.clone(),
        _ => mine.clone(),
    }
}

/// A file someone wanted to open couldn't be: for the problem log. Not if it is gone, or locked by
/// whoever made it: nothing went wrong there.
pub fn unopened(path: &Path, why: &str) {
    let gone = || words::is(why, book::GONE) || files::open(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    // They are fine, and only not for Shorui, or not without their password.
    let locked = why == "password" || [crate::convert::from_text::LOCKED, book::PROTECTED, crate::render::SECURED].iter().any(|k| words::is(why, k));
    if !locked && !gone() {
        shorui_problems::unreadable();
    }
}

/// See [`Library::trying`]. Any plain file of that name in the shelf's own folder: how the rest of the name looks
/// depends on how Rust writes a thread's number, which may change.
fn our_attempt(name: &str) -> bool {
    name.starts_with("trying-")
}

struct Trying(PathBuf, Option<std::fs::File>);

impl Drop for Trying {
    fn drop(&mut self) {
        if self.1.take().is_some() {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// One plain file directly inside a private copy directory. An error, a link or a
/// second entry makes its ownership uncertain, even if a saved list claims it.
#[cfg(any(test, not(windows)))]
fn only_copy(own: &Path, dir: &Path) -> Option<PathBuf> {
    if dir.parent()? != own || !own.symlink_metadata().ok()?.is_dir() || !dir.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let mut contents = dir.read_dir().ok()?;
    let item = contents.next()?.ok()?;
    (contents.next().is_none() && item.file_type().ok()?.is_file()).then(|| item.path())
}

#[cfg(any(test, not(windows)))]
fn identical(first: &Path, second: &Path) -> bool {
    if first == second { return false }
    let (Ok(mut a), Ok(mut b)) = (std::fs::File::open(first), std::fs::File::open(second)) else { return false };
    let (Ok(left), Ok(right)) = (a.metadata(), b.metadata()) else { return false };
    if left.len() != right.len() { return false }
    let (mut x, mut y) = (vec![0; 65536], vec![0; 65536]);
    let mut remaining = left.len();
    while remaining > 0 {
        let n = remaining.min(x.len() as u64) as usize;
        if a.read_exact(&mut x[..n]).is_err() || b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return false;
        }
        remaining -= n as u64;
    }
    a.metadata().is_ok_and(|m| m.len() == left.len()) && b.metadata().is_ok_and(|m| m.len() == right.len())
}

#[test]
fn uncertain_copies_never_qualify() {
    use std::io::Write;
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let own = std::env::temp_dir().join(format!("reader-copies-{stamp}"));
    std::fs::create_dir(&own).unwrap();
    let make = |name: &str, bytes: &[u8]| {
        let dir = own.join(name);
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("Book.txt");
        std::fs::File::create_new(&file).unwrap().write_all(bytes).unwrap();
        assert_eq!(only_copy(&own, &dir).as_ref(), Some(&file));
        file
    };
    let a = make("a", b"book one");
    let b = make("b", b"book two");
    let c = make("c", b"book one");
    assert!(!identical(&a,&b));
    assert!(identical(&a,&c));
    assert!(!identical(&a,&a));
    assert!(our_attempt("trying-42-ThreadId2") && our_attempt("trying-1-x"));
    assert!(!our_attempt("shelf.json"));
    assert!(only_copy(&own.join("a"), &own.join("b")).is_none());
    std::fs::File::create_new(own.join("a/private")).unwrap();
    assert!(only_copy(&own,&own.join("a")).is_none());
}

/// The folders in this one.
#[cfg(any(test, not(windows)))]
fn folders(own: &Path) -> std::io::Result<Vec<PathBuf>> {
    let all = match std::fs::read_dir(own) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        all => all?,
    };
    let mut out = Vec::new();
    for e in all {
        let e = e?;
        if e.file_type()?.is_dir() {
            out.push(e.path());
        }
    }
    Ok(out)
}

fn tag_name(s: &str) -> Option<String> {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    (!s.is_empty()).then_some(s)
}

/// The same for the same contents: size, start and end, which hold a zip's list with checksums.
#[cfg(windows)]
fn same_file(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| files::absolute(p).to_string_lossy().to_lowercase();
    plain(a) == plain(b)
}

fn id(path: &Path) -> Option<String> {
    const PIECE: u64 = 1 << 20;
    let mut f = files::open(path).ok()?;
    let len = f.metadata().ok().filter(|m| m.is_file())?.len();
    let mut h = Sha256::new();
    h.update(len.to_le_bytes());
    let mut b = Vec::new();
    (&mut f).take(PIECE).read_to_end(&mut b).ok()?;
    if len > PIECE {
        f.seek(SeekFrom::Start(len.saturating_sub(PIECE).max(PIECE))).ok()?;
        f.take(PIECE).read_to_end(&mut b).ok()?;
    }
    h.update(&b);
    Some(h.finalize()[..16].iter().map(|b| format!("{b:02x}")).collect())
}

/// A picture from a book, unless it would take too much memory.
pub fn picture(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut r = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(12_000), Some(12_000), Some(if cfg!(windows) { 400 << 20 } else { 120 << 20 }));
    r.limits(limits);
    r.decode().ok()
}

/// Transparent pictures are meant for white paper.
pub fn on_paper(img: &image::DynamicImage) -> image::RgbImage {
    let mut paper = image::RgbaImage::from_pixel(img.width(), img.height(), image::Rgba([255; 4]));
    image::imageops::overlay(&mut paper, &img.to_rgba8(), 0, 0);
    image::DynamicImage::ImageRgba8(paper).to_rgb8()
}

/// A cover as a small JPEG.
pub(super) fn shrink(bytes: &[u8]) -> Option<Vec<u8>> {
    let img = picture(bytes)?;
    if img.width() < 40 || img.height() < 40 {
        return None;
    }
    let mut out = Vec::new();
    let small = if img.width() > 400 || img.height() > 1200 { img.resize(400, 1200, image::imageops::FilterType::CatmullRom) } else { img };
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 86).encode_image(&on_paper(&small)).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_two_interruptions_show_the_title_without_parsing() {
        use std::io::Write;
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let base = std::env::temp_dir().join(format!("reader-resume-{stamp}"));
        std::fs::create_dir(&base).unwrap();
        let data = base.join("data");
        let own = base.join("copies");
        let folder = own.join("a");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("Evening.epub");
        // Deliberately just a label. A parser cannot read a book from these bytes.
        std::fs::File::create_new(&path).unwrap().write_all(b"sample").unwrap();
        let lib = Library::new(data.clone());
        lib.own.set(own.clone()).unwrap();
        lib.set_trouble(&[(path.clone(), 2)].into());
        // Leave a second unresolved folder on the recovery list (two files: whose they are is uncertain), and an
        // empty one, where nothing is waiting any more: it leaves the list, so the notice can go.
        let pending = own.join("b");
        std::fs::create_dir(&pending).unwrap();
        for n in ["one.txt", "two.txt"] {
            std::fs::write(pending.join(n), "x").unwrap();
        }
        let empty = own.join("c");
        std::fs::create_dir(&empty).unwrap();
        lib.set_missing(&[folder.clone(), pending.clone(), empty]).unwrap();
        std::fs::copy(data.join("missing.json"),base.join("initial.json")).unwrap();
        lib.put_back(1, || ());
        let shown = lib.shelf().books;
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].title, "Evening");
        assert!(!shown[0].hidden && !shown[0].cover);
        assert_eq!(shown[0].path, path);
        assert_eq!(lib.missing().unwrap(), [pending]);
        assert_eq!(std::fs::read(path).unwrap(), b"sample");
    }

    #[test]
    fn an_older_nonempty_shelf_is_detected_without_changing_it() {
        use std::io::Write;
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("reader-compare-{stamp}"));
        let lib = Library::new(dir.clone());
        assert!(lib.compare().1.is_none());
        let own = dir.join("copies");
        lib.own.set(own.clone()).unwrap();
        let latest = own.join("latest");
        std::fs::create_dir_all(&latest).unwrap();
        let old = br#"{"books":[{"id":"a"}]}"#;
        std::fs::File::create_new(lib.list()).unwrap().write_all(old).unwrap();
        let mut s = lib.compare().0;
        assert_eq!(s.revision, 0);
        assert!(lib.compare().1.is_none());
        s.revision = 9;
        s.books.push(Entry { id:"b".into(), path:latest.join("new.txt"), ..Default::default() });
        let bytes = serde_json::to_vec(&Checkpoint::for_shelf(&s)).unwrap();
        std::fs::File::create_new(dir.join("shelf-check.json")).unwrap().write_all(&bytes).unwrap();
        std::fs::File::create_new(dir.join("shelf.bak")).unwrap().write_all(&serde_json::to_vec(&s).unwrap()).unwrap();
        let (_, report) = lib.compare();
        let report = report.unwrap();
        assert_eq!((report.reason,report.shown,report.later,report.backup), ("older",1,1,1));
        assert!(!dir.join("missing.json").exists());
        assert_eq!(std::fs::read(lib.list()).unwrap(), old);
        assert_eq!(lib.missing().unwrap(), [latest]);
        assert_eq!(std::fs::read(dir.join("shelf-check.json")).unwrap(), bytes);
    }

    /// A check that can't be read (a crash, or another program) never stops the shelf for good.
    #[test]
    fn a_damaged_check_is_kept_aside_and_written_fresh() {
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let base = std::env::temp_dir().join(format!("reader-check-{stamp}"));
        let (data, own) = (base.join("data"), base.join("copies"));
        let lib = Library::new(data.clone());
        lib.own.set(own.clone()).unwrap();
        // A copy the list doesn't know: with the check gone, it must be written down, not cleared away.
        std::fs::create_dir_all(own.join("later")).unwrap();
        std::fs::write(own.join("later/later.txt"), "Chapter 1\n\nLater.").unwrap();
        lib.change(|s| s.folders.push("x".into())).unwrap();
        for bad in ["{", "", r#"{"revision":"many"}"#] {
            std::fs::write(data.join("shelf-check.json"), bad).unwrap();
            // The next start, too: it isn't a once-only way round.
            let lib = Library::new(data.clone());
            lib.own.set(own.clone()).unwrap();
            lib.change(|s| s.folders.push("y".into())).unwrap();
            assert!(lib.checkpoint().unwrap().is_some_and(|c| c.revision == lib.shelf().revision), "{bad:?}");
            assert!(lib.missing().unwrap().contains(&own.join("later")));
        }
        assert_eq!(std::fs::read_to_string(data.join("shelf-check-damaged.json")).unwrap(), "{");
        assert_eq!(std::fs::read_to_string(data.join("shelf-check-damaged-2.json")).unwrap(), "");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// The daily copy is only a copy: if it can't be written, the shelf is still saved.
    #[test]
    #[cfg(windows)]
    fn a_daily_copy_that_cant_be_written_doesnt_stop_the_save() {
        use std::os::windows::fs::OpenOptionsExt;
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("reader-daily-{stamp}"));
        let lib = Library::new(dir.clone());
        lib.change(|s| s.books.push(Entry { id: "a".into(), title: "a".into(), ..Default::default() })).unwrap();
        // A folder in the copy's place, from two days ago: writing the copy fails.
        std::fs::create_dir(dir.join("shelf.bak")).unwrap();
        let two_days = std::time::SystemTime::now() - Duration::from_secs(2 * 86_400);
        std::fs::File::options().access_mode(0x100).custom_flags(0x0200_0000).open(dir.join("shelf.bak")).unwrap().set_modified(two_days).unwrap();
        lib.change(|s| s.books.push(Entry { id: "b".into(), title: "b".into(), ..Default::default() })).unwrap();
        assert_eq!(lib.shelf().books.len(), 2);
        assert!(dir.join("shelf.bak").is_dir());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn compare_handles_missing_locked_and_empty_lists_without_writing() {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        for (i, (text,reason,shown)) in [
            (None,"missing",1),
            (Some("{"),"unavailable",1),
            (Some(r#"{"books":[]}"#),"empty",0),
            (Some(r#"{"books":[{"id":"today"}]}"#),"unavailable",1),
        ].into_iter().enumerate() {
            let dir = std::env::temp_dir().join(format!("shelf-gap-{stamp}-{i}"));
            let lib = Library::new(dir.clone());
            let own = dir.join("owned");
            let fresh = own.join("today");
            std::fs::create_dir_all(&fresh).unwrap();
            lib.own.set(own).unwrap();
            let bak = dir.join("shelf.bak");
            let bytes = br#"{"books":[{"id":"yesterday"}]}"#;
            std::fs::File::create_new(&bak).unwrap().write_all(bytes).unwrap();
            if let Some(s) = text { std::fs::File::create_new(lib.list()).unwrap().write_all(s.as_bytes()).unwrap(); }
            let lock = (i==3).then(|| std::fs::File::options().read(true).share_mode(0).open(lib.list()).unwrap());
            let (s,d) = lib.compare();
            let d = d.unwrap();
            assert_eq!((d.reason,d.shown),(reason,shown));
            assert_eq!(s.books.len(),shown);
            assert!(!dir.join("shelf-damaged.json").exists() && !dir.join("missing.json").exists());
            if i==3 { assert!(lib.missing().is_err()); }
            if i==0 || i==2 { assert_eq!(lib.missing().unwrap(),[fresh]); }
            drop(lock);
            assert_eq!(std::fs::read(&bak).unwrap(),bytes);
            assert_eq!(std::fs::read_to_string(lib.list()).ok().as_deref(),text);
        }
    }

    /// The list is gone and its copy is held by another program for a moment: that is no empty shelf to save over.
    #[test]
    #[cfg(windows)]
    fn a_copy_that_can_t_be_read_is_not_an_empty_shelf() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("shorui-copy-held-{}", std::process::id()));
        let lib = Library::new(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        let bak = dir.join("shelf.bak");
        for list in [None, Some("{")] {
            std::fs::write(&bak, r#"{"books":[{"id":"yesterday"}]}"#).unwrap();
            if let Some(t) = list { std::fs::write(lib.list(), t).unwrap(); }
            let held = std::fs::File::options().read(true).share_mode(0).open(&bak).unwrap();
            assert!(lib.change(|s| s.books.push(Entry { id: "today".into(), ..Default::default() })).is_err());
            assert_eq!(std::fs::read_to_string(lib.list()).ok().as_deref(), list);
            drop(held);
            lib.change(|s| s.books.push(Entry { id: "today".into(), ..Default::default() })).unwrap();
            assert_eq!(lib.shelf().books.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["yesterday", "today"]);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn each_damaged_list_is_kept() {
        let dir = std::env::temp_dir().join(format!("shorui-damaged-{}", std::process::id()));
        let lib = Library::new(dir.clone());
        for text in ["{", "[", "{\"books\":"] {
            std::fs::write(lib.list(), text).unwrap();
            assert!(lib.shelf().books.is_empty());
        }
        let kept = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(kept("shelf-damaged.json"), "{");
        assert_eq!(kept("shelf-damaged-2.json"), "[");
        assert_eq!(kept("shelf-damaged-3.json"), "{\"books\":");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn damage_after_start_still_protects_copies() {
        let dir = std::env::temp_dir().join(format!("shorui-late-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (data, own) = (dir.join("data"), dir.join("own"));
        let lib = Library::new(data.clone());
        assert!(!lib.tidy(own.clone()));
        let add = |name: &str| {
            let folder = own.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let file = folder.join(format!("{name}.txt"));
            std::fs::write(&file, format!("Chapter 1\n\n{name}")).unwrap();
            assert!(lib.add_all(&[file], true, 1)[0].is_ok());
            folder
        };
        let first = add("first");
        assert!(!lib.missing().unwrap().contains(&first));
        std::fs::copy(lib.list(), data.join("shelf.bak")).unwrap();
        let newer = add("second");
        // The list breaks while this same instance is still in use. Saving a change from
        // the backup must leave the newer folder on the recovery list for next time.
        std::fs::rename(lib.list(), data.join("original.json")).unwrap();
        std::fs::write(lib.list(), "{").unwrap();
        lib.change(|s| s.folders.clear()).unwrap();
        let next = Library::new(data);
        next.own.set(own).unwrap();
        assert!(next.missing().unwrap().contains(&newer));
        next.put_back(2, || ());
        assert_eq!(next.shelf().books.len(), 2);
    }

    #[test]
    fn list_and_copy_gone_after_start_still_protect_copies() {
        let dir = std::env::temp_dir().join(format!("shorui-gone-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (data, own) = (dir.join("data"), dir.join("own"));
        let add = |lib: &Library, name: &str| {
            let folder = own.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let file = folder.join(format!("{name}.txt"));
            std::fs::write(&file, format!("Chapter 1\n\n{name}")).unwrap();
            assert!(lib.add_all(&[file], true, 1)[0].is_ok());
            folder
        };
        let lib = Library::new(data.clone());
        assert!(!lib.tidy(own.clone()));
        let first = add(&lib, "first");
        // The next start, with a copy at hand.
        let lib = Library::new(data.clone());
        assert!(!lib.tidy(own.clone()));
        assert!(!lib.missing().unwrap().contains(&first));
        // Both the list and its copy go while this Shorui is open, then a book is added.
        std::fs::rename(lib.list(), data.join("original.json")).unwrap();
        let _ = std::fs::rename(data.join("shelf.bak"), data.join("original.bak"));
        add(&lib, "second");
        let next = Library::new(data);
        assert!(next.tidy(own));
        assert!(next.missing().unwrap().contains(&first));
        next.put_back(2, || ());
        assert_eq!(next.shelf().books.iter().filter(|b| !b.hidden).count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A shelf on Android whose list broke: no copy is given up, and the books come back.
    #[test]
    fn copies_come_back() {
        let dir = std::env::temp_dir().join(format!("shorui-copies-{}", std::process::id()));
        let (data, own) = (dir.join("data"), dir.join("own"));
        let list = data.join("shelf.json");
        // A copy as the app makes it, but from a month ago.
        let copy = |folder: &str, name: &str| {
            let file = own.join(folder).join(name);
            std::fs::create_dir_all(own.join(folder)).unwrap();
            std::fs::write(&file, if name.ends_with("txt") { format!("Chapter 1\n\n{name}") } else { "x".into() }).unwrap();
            let month = std::time::SystemTime::now() - Duration::from_secs(30 * 86_400);
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(month).unwrap();
            file
        };
        let shown = |l: &Library| {
            let mut t: Vec<_> = l.shelf().books.into_iter().filter(|b| !b.hidden).map(|b| b.title).collect();
            t.sort();
            t.concat()
        };
        let kept = || {
            let mut n: Vec<_> = folders(&own).unwrap().iter().map(|d| d.file_name().unwrap().to_string_lossy().into_owned()).collect();
            n.sort();
            n.concat()
        };
        let hide = |l: &Library, title: &str, off: bool| l.change(|s| s.books.iter_mut().filter(|b| b.title == title).for_each(|b| (b.hidden, b.removed) = (off, if off { crate::settings::now() } else { 0 }))).unwrap();
        // A start of the app, with everything that follows.
        let start = || {
            let lib = Library::new(data.clone());
            if lib.tidy(own.clone()) {
                lib.put_back(1, || ());
            }
            lib
        };

        // The very first start. A first file that can't be read doesn't make the shelf a broken one.
        let lib = start();
        let bad = copy("x", "x.epub");
        assert!(lib.add_all(&[bad], true, 1)[0].is_err());
        let lib = start();
        lib.add_all(&[copy("a", "a.txt")], true, 1);
        hide(&lib, "a", true);
        // The list's copy knows only that one, as taken off.
        std::fs::copy(&list, data.join("shelf.bak")).unwrap();
        hide(&lib, "a", false);
        lib.add_all(&[copy("b", "b.txt"), copy("c", "c.txt")], true, 2);
        // x can't be opened: it comes back by its name, so it isn't left waiting for good.
        assert_eq!((shown(&start()).as_str(), kept().as_str()), ("abcx", "abcx"));

        for broken in [Some("{"), Some(""), Some("{}"), None] {
            match broken {
                Some(text) => std::fs::write(&list, text).unwrap(),
                None => std::fs::remove_file(&list).unwrap(),
            }
            // Ended before anything came back, after the list was saved again.
            let lib = Library::new(data.clone());
            assert!(lib.tidy(own.clone()));
            lib.change(|s| s.folders.clear()).unwrap();
            assert_eq!(kept(), "abcx");
            assert_eq!((shown(&start()).as_str(), kept().as_str()), ("abcx", "abcx"), "{broken:?}");
        }
        // Without the list's copy, too.
        std::fs::remove_file(&list).unwrap();
        std::fs::remove_file(data.join("shelf.bak")).unwrap();
        assert_eq!((shown(&start()).as_str(), kept().as_str()), ("abcx", "abcx"));
        // Nothing is left waiting, and all is as ever for the others: a replaced one is cleared away,
        // and so is one taken off, which doesn't come back.
        assert!(!data.join("missing.json").exists());
        copy("d", "b.txt");
        hide(&start(), "c", true);
        assert_eq!((shown(&start()).as_str(), kept().as_str()), ("abx", "abx"));
        assert_eq!((shown(&start()).as_str(), kept().as_str()), ("abx", "abx"));

        // The list's copy knows a book only as taken off, under the name of a copy long gone.
        hide(&start(), "a", true);
        std::fs::copy(&list, data.join("shelf.bak")).unwrap();
        std::fs::remove_dir_all(own.join("a")).unwrap();
        let again = copy("e", "a.txt");
        std::fs::write(&list, "{").unwrap();
        let lib = start();
        assert_eq!((shown(&lib).as_str(), kept().as_str()), ("abx", "bex"));
        assert!(lib.shelf().books.iter().any(|b| b.path == again));

        // While it can't be written down what is missing, nothing is cleared away or saved.
        std::fs::remove_file(data.join("shelf.bak")).unwrap();
        std::fs::write(&list, "{").unwrap();
        let _ = std::fs::remove_file(data.join("missing.json"));
        std::fs::create_dir(data.join("missing.json")).unwrap();
        let lib = start();
        assert!(lib.change(|s| s.folders.clear()).is_err());
        assert_eq!(kept(), "bex");
        std::fs::remove_dir(data.join("missing.json")).unwrap();
        // It works again, and the same Shorui saves something.
        lib.change(|s| s.folders.clear()).unwrap();
        assert_eq!((shown(&start()).as_str(), kept().as_str()), ("abx", "bex"));
        // A list that can't be read says nothing about what is missing.
        #[cfg(windows)]
        {
            let held = alone(std::fs::File::options().read(true), 0).open(&list).unwrap();
            copy("f", "f.txt");
            start();
            assert_eq!(kept(), "befx");
            drop(held);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_books() {
        let dir = std::env::temp_dir().join(format!("shorui-shelf-{}", std::process::id()));
        let lib = Library::new(dir.join("data"));
        let a = dir.join("a.txt");
        let add = |p: &PathBuf| lib.add_all(&[p.clone()], true, 1).remove(0).unwrap();
        std::fs::write(&a, "Chapter 1\n\nHello.").unwrap();
        let e = add(&a);
        assert_eq!((e.title.as_str(), e.format.as_str(), e.cover), ("a", "txt", false));
        lib.change(|s| s.books[0].progress = 0.5).unwrap();
        let note = serde_json::json!({"x": 1});
        lib.set_notes(&e.id, &Notes::Null, &note).unwrap();
        lib.tag(&[&e.id], "  Sea   stories ", true).unwrap();
        lib.tag(&[&e.id, "x"], "Sea stories", true).unwrap();
        assert!(lib.tag(&[&e.id], " ", true).is_err());
        // Moved, and added again: still the same book.
        let b = dir.join("b.txt");
        std::fs::rename(&a, &b).unwrap();
        let moved = add(&b);
        assert_eq!((moved.id.as_str(), moved.progress, lib.shelf().books.len()), (e.id.as_str(), 0.5, 1));
        assert_eq!(lib.notes(&e.id).unwrap()["x"], 1);
        assert_eq!(moved.tags, ["Sea stories"]);
        lib.retag("Sea stories", "Sea").unwrap();
        assert_eq!(lib.shelf().books[0].tags, ["Sea"]);
        lib.retag("Sea", "").unwrap();
        assert!(lib.shelf().books[0].tags.is_empty());
        for bad in ["../../x", "", "reader.json", "..", &"g".repeat(32)] {
            assert!(lib.set_notes(bad, &Notes::Null, &Notes::Null).is_err() && lib.cover(bad).is_none());
        }
        // A damaged list falls back to the copy before it.
        std::fs::write(dir.join("data/shelf.json"), "{").unwrap();
        assert_eq!(lib.shelf().books.len(), 1);
        // The next look, and the next change, still have it.
        assert_eq!(lib.shelf().books.len(), 1);
        lib.change(|s| s.folders.clear()).unwrap();
        assert_eq!(lib.shelf().books.len(), 1);
        // A list that another program holds is left alone.
        #[cfg(windows)]
        {
            let hold = |f: PathBuf| alone(std::fs::File::options().read(true), 0).open(f).unwrap();
            let held = hold(dir.join("data/shelf.json"));
            assert!(lib.change(|s| s.books.clear()).is_err());
            drop(held);
            assert_eq!(lib.shelf().books.len(), 1);
            // Nothing is saved while another window has the lock.
            let held = hold(dir.join("data/lock"));
            assert!(lib.change(|s| s.books.clear()).is_err());
            drop(held);
            assert_eq!(lib.shelf().books.len(), 1);
            // So are notes.
            let held = hold(lib.notes_file(&e.id).unwrap());
            assert!(lib.notes(&e.id).is_err() && lib.set_notes(&e.id, &Notes::Null, &Notes::Null).is_err());
            drop(held);
        }
        assert_eq!(lib.notes(&e.id).unwrap(), note);
        // The same file, changed: place and notes stay. (The copy knew it by its old name.)
        add(&b);
        lib.change(|s| s.books[0].progress = 0.5).unwrap();
        std::fs::write(&b, "Chapter 1\n\nHello there.").unwrap();
        let changed = add(&b);
        assert!(changed.id != e.id && changed.progress == 0.5 && lib.shelf().books.len() == 1);
        assert_eq!(lib.notes(&changed.id).unwrap(), note);
        // A book Shorui didn't survive twice is left alone, until it's added by hand.
        let c = dir.join("more/c.fb2");
        std::fs::create_dir_all(dir.join("more")).unwrap();
        std::fs::write(&c, "x").unwrap();
        for left in [1, 1, 0] {
            let lib = Library::new(dir.join("data"));
            assert_eq!(lib.look(&dir.join("more")).len(), left);
            std::fs::write(dir.join("data/trying-1-x"), c.to_str().unwrap()).unwrap();
        }
        let _ = lib.add_all(std::slice::from_ref(&c), true, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Another file with the name of the old one doesn't get its marks. What was changed in the old one stays.
    #[test]
    fn another_book_in_the_same_place() {
        let dir = std::env::temp_dir().join(format!("shorui-shelf-other-{}", std::process::id()));
        let lib = Library::new(dir.join("data"));
        let file = dir.join("manual.txt");
        let put = |t: &str| {
            std::fs::write(&file, t).unwrap();
            lib.add_all(std::slice::from_ref(&file), true, 1).remove(0).unwrap()
        };
        let a = put("The boats lay still along the wall.");
        lib.change(|s| s.books[0].progress = 0.5).unwrap();
        let marks = serde_json::json!({"highlights": [{"text": "boats lay  still", "start": 4, "end": 19}]});
        lib.set_notes(&a.id, &Notes::Null, &marks).unwrap();
        // The same words are still in it: the same text, changed.
        let b = put("The boats lay\nstill along the old wall.");
        assert!(b.id != a.id && b.progress == 0.5 && lib.notes(&b.id).unwrap() == marks && lib.shelf().books.len() == 1);
        // Something else altogether.
        let c = put("How to clean the pump.");
        assert!(c.progress == 0.0 && lib.notes(&c.id).unwrap().is_null() && lib.shelf().books.len() == 1);
        // The marks come back with their file.
        assert_eq!(lib.notes(&put("The boats lay\nstill along the old wall.").id).unwrap(), marks);
        // Changed on the shelf, and then by another program: both are there.
        let c = put("How to clean the pump.");
        let edited = lib.edited(&c.id, "json").unwrap();
        std::fs::create_dir_all(edited.parent().unwrap()).unwrap();
        std::fs::write(edited, r#"{"files": {"0.xhtml": "x"}}"#).unwrap();
        for text in ["How to clean the pumps.", "How to clean the big pumps."] {
            let d = put(text);
            let ids: Vec<_> = lib.shelf().books.into_iter().map(|b| b.id).collect();
            assert_eq!(ids, [c.id.clone(), d.id]);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An older list still has a book as taken off that was added again since: its copy is the only one.
    #[test]
    fn a_book_added_again_keeps_its_copy() {
        let dir = std::env::temp_dir().join(format!("shorui-shelf-again-{}", std::process::id()));
        let own = dir.join("own");
        std::fs::create_dir_all(own.join("1")).unwrap();
        let file = own.join("1/a.txt");
        std::fs::write(&file, "One").unwrap();
        std::fs::write(dir.join("b.txt"), "Two").unwrap();
        let lib = Library::new(dir.join("data"));
        lib.add_all(&[file.clone(), dir.join("b.txt")], true, 1).into_iter().for_each(|e| drop(e.unwrap()));
        let off = |at: u64| lib.change(|s| (s.books[0].hidden, s.books[0].removed) = (true, at)).unwrap();
        for before in [0, 1] {
            off(before);
            lib.tidy(own.clone());
            assert!(file.exists(), "{before}");
        }
        off(crate::settings::now());
        lib.tidy(own.clone());
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Counts turns, not time, so it says the same on a busy PC.
    #[test]
    #[cfg(windows)]
    fn a_window_that_saves_and_saves_lets_others_in() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
        let dir = std::env::temp_dir().join(format!("shorui-turns-{}", std::process::id()));
        let (busy, other) = (Library::new(dir.clone()), Library::new(dir.clone()));
        let (turns, done) = (AtomicUsize::new(0), AtomicBool::new(false));
        let mut most = 0;
        std::thread::scope(|s| {
            s.spawn(|| while !done.load(SeqCst) {
                let _lock = busy.lock().unwrap();
                turns.fetch_add(1, SeqCst);
                std::thread::sleep(Duration::from_millis(5));
            });
            for _ in 0..20 {
                // The other window has it, or had it just now.
                let before = turns.load(SeqCst);
                while turns.load(SeqCst) == before { std::thread::yield_now(); }
                let got = other.lock();
                most = most.max(turns.load(SeqCst) - before);
                if got.is_err() { most = usize::MAX; break; }
            }
            done.store(true, SeqCst);
        });
        // The one that was waited for, one that was at the front already, and one between counting and asking.
        assert!(most <= 4, "{most} turns of the other window while this one waited");
        assert!(!dir.join("lock-next").exists(), "the place at the front leaves nothing behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two windows, each with threads of its own, lose nothing.
    #[test]
    #[cfg(windows)]
    fn many_at_once() {
        let dir = std::env::temp_dir().join(format!("shorui-many-{}", std::process::id()));
        let id = "0123456789abcdef0123456789abcdef";
        std::thread::scope(|s| {
            for w in 0..2 {
                let lib = std::sync::Arc::new(Library::new(dir.clone()));
                for t in 0..2 {
                    let lib = lib.clone();
                    s.spawn(move || {
                        let mut base = Notes::Null;
                        for i in 0..40 {
                            let me = format!("{w}-{t}-{i}");
                            lib.change(|s| s.folders.push(me.clone().into())).unwrap();
                            let mut mine = if base.is_null() { serde_json::json!({"highlights": []}) } else { base.clone() };
                            mine["highlights"].as_array_mut().unwrap().push(me.into());
                            base = lib.set_notes(id, &base, &mine).unwrap();
                        }
                    });
                }
            }
        });
        let lib = Library::new(dir.clone());
        assert_eq!((lib.shelf().folders.len(), lib.notes(id).unwrap()["highlights"].as_array().unwrap().len()), (160, 160));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merges() {
        use serde_json::json;
        let base = json!({"rtl": null, "highlights": [1, 2, 3]});
        let mine = json!({"rtl": null, "highlights": [1, 3, 4]});
        let theirs = json!({"rtl": true, "highlights": [2, 3, 5]});
        assert_eq!(merge(&base, &mine, &theirs), json!({"rtl": true, "highlights": [3, 5, 4]}));
        assert_eq!(merge(&base, &mine, &base), mine);
    }
}
