//! How several Shoruis share one problem log.
//!
//! `problems.rs` wants only one program at a time in its folder, but Shorui can have several windows, each a
//! program of its own. The first keeps the log. The others hand it a problem's code and one number of a known
//! kind, through a small file. Nothing else fits in there. When the first one closes, another that is still
//! open takes over. (Gazou and Shoko do it the same way.) On Android there is only ever one.
//!
//! The converter's helper (`--convert`) never starts the log: the window it works for sees how it ended.

use crate::problem_list::{Problem, MIXED, TELLING};
use crate::problems::{self, Detail, Shown};
use std::fs::{self, File, TryLockError};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock, PoisonError, TryLockError as Busy};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The log's own folder, and the one where the others leave their notes. The uninstaller knows both.
const FOLDERS: (&str, &str) = ("Problems", "Problem notes");
static PLACES: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
/// Says whether a crash on this thread is caught, and so nothing for the log.
static CAUGHT: OnceLock<fn() -> bool> = OnceLock::new();
/// What Shorui itself does at a crash: it ends, unless the crash is caught. Whatever the log does, this follows.
static AFTER: OnceLock<Hook> = OnceLock::new();
type Hook = Box<dyn Fn(&PanicHookInfo) + Sync + Send>;
/// Windows lifts the file's lock when a program ends, however it ends. Also held while taking over and
/// closing, so one can't undo the other. Never asked for in a crash.
static LOCK: Mutex<Option<File>> = Mutex::new(None);
static ROLE: AtomicU8 = AtomicU8::new(OFF);
/// The one that kept the log before this one ended without closing.
static LEFT: AtomicBool = AtomicBool::new(false);
/// Not started, or finished.
const OFF: u8 = 0;
const KEEPER: u8 = 1;
const GUEST: u8 = 2;

#[cfg(windows)]
const LOOK: Duration = Duration::from_secs(15);
/// An entry says when it was noted. A note that waited longer would make that wrong.
const STALE: Duration = Duration::from_secs(600);
/// How long the same crash isn't noted again.
const QUIET: Duration = Duration::from_secs(600);
/// Most notes one program hands over, in case something fails without end. Crashes count for themselves.
const MOST: u32 = 60;
const MOST_CRASHES: u32 = 10;

/// Who has the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Keeper {
    /// This Shorui.
    Here,
    /// Another one that is open.
    Another,
    /// None: this one runs as administrator, or can't write to its folder.
    Nobody,
}

/// Call once, with Shorui's folder under `%LOCALAPPDATA%`, after Shorui set its own panic hook, which is still
/// called after every crash. `caught` says whether a crash on this thread is caught on purpose. True if the
/// last run ended without closing.
///
/// Keeps no list if Shorui runs as administrator: someone else could lead it to a folder only administrators
/// may write to.
pub fn start(dir: &Path, caught: fn() -> bool) -> bool {
    #[cfg(windows)]
    if crate::raised() {
        return false;
    }
    if !dir.is_absolute() || PLACES.set((dir.join(FOLDERS.0), dir.join(FOLDERS.1))).is_err() {
        return false;
    }
    let _ = CAUGHT.set(caught);
    let _ = AFTER.set(std::panic::take_hook());
    std::panic::set_hook(Box::new(|info| {
        // The keeper's own part notes it better, with its place.
        if ROLE.load(SeqCst) == GUEST && is_news(info) != News::No {
            hand_over(Problem::OtherCrash, Detail::None);
        }
        after(info);
    }));
    ROLE.store(GUEST, SeqCst);
    let crashed = keep().unwrap_or(false);
    LEFT.store(false, SeqCst); // the answer says it
    #[cfg(windows)]
    std::thread::spawn(|| loop {
        std::thread::sleep(LOOK);
        match ROLE.load(SeqCst) {
            OFF => return,
            KEEPER => collect(),
            _ => drop(keep()),
        }
    });
    crashed
}

fn after(info: &PanicHookInfo) {
    if let Some(after) = AFTER.get() {
        after(info);
    }
}

/// Tries to become the one that keeps the log. Says what `problems::start` says if that worked.
fn keep() -> Result<bool, Keeper> {
    let (folder, desk) = PLACES.get().ok_or(Keeper::Nobody)?;
    let mut held = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    match ROLE.load(SeqCst) {
        OFF => return Err(Keeper::Nobody),
        KEEPER => return Ok(false),
        _ => {}
    }
    if !cfg!(windows) {
        return Ok(take_over(folder));
    }
    fs::create_dir_all(desk).map_err(|_| Keeper::Nobody)?;
    if !is_real(desk) {
        return Err(Keeper::Nobody);
    }
    let lock = File::options().write(true).create(true).truncate(false).open(desk.join("leader"));
    let lock = lock.map_err(|_| Keeper::Nobody)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(Keeper::Another),
        Err(TryLockError::Error(_)) => return Err(Keeper::Nobody),
    }
    *held = Some(lock);
    let crashed = take_over(folder);
    LEFT.store(crashed, SeqCst);
    collect();
    Ok(crashed)
}

/// From here on this one keeps the log, and notes its own crashes.
fn take_over(folder: &Path) -> bool {
    // So that the log's own hook ends with Shorui's, and not with the one for a guest.
    std::panic::set_hook(Box::new(after));
    let crashed = problems::start(folder);
    let crash = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| match is_news(info) {
        News::Yes => crash(info),
        News::Unplaced => {
            problems::note(Problem::Crash, Detail::None);
            after(info);
        }
        News::No => after(info),
    }));
    ROLE.store(KEEPER, SeqCst);
    crashed
}

/// The folder for the notes is a real one, not a link to somewhere else: files in it get deleted.
fn is_real(desk: &Path) -> bool {
    fs::symlink_metadata(desk).is_ok_and(|m| m.is_dir())
}

/// What the list says of a crash.
#[derive(PartialEq)]
enum News {
    Yes,
    /// Only that there was one. The line would tell what kind of file was open.
    Unplaced,
    No,
}

/// Whether a crash belongs in the list. A damaged file can crash what reads it. That is caught, and noted as
/// a file that couldn't be opened. Any other crash is a mistake of ours; the same one once in a while is enough.
fn is_news(info: &PanicHookInfo) -> News {
    static LAST: Mutex<Vec<(String, u32, Instant)>> = Mutex::new(Vec::new());
    if CAUGHT.get().is_some_and(|caught| caught()) {
        return News::No;
    }
    let at = info.location().map_or((String::new(), 0), |at| (at.file().into(), at.line()));
    let news = if TELLING.iter().chain(MIXED).any(|f| *f == name(&at.0)) && is_ours(&at.0) { News::Unplaced } else { News::Yes };
    // Waits for nobody in a crash.
    let Ok(mut last) = LAST.try_lock() else { return news };
    last.retain(|l| l.2.elapsed() < QUIET);
    if last.iter().any(|l| (&l.0, l.1) == (&at.0, at.1)) {
        return News::No;
    }
    last.push((at.0, at.1, Instant::now()));
    news
}

fn name(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or_default()
}

/// Not code of others, which is kept in folders of these names. (`problems.rs` looks for the same.)
fn is_ours(file: &str) -> bool {
    !file.is_empty() && !file.split(['/', '\\']).any(|p| [".cargo", "registry", "checkouts", "rustc", "rustlib"].contains(&p))
}

/// Whether another Shorui that kept the log ended without closing, while this one was open. Says yes once.
pub fn another_crashed() -> bool {
    LEFT.swap(false, SeqCst)
}

pub fn keeper() -> Keeper {
    match ROLE.load(SeqCst) {
        OFF => Keeper::Nobody,
        KEEPER => Keeper::Here,
        _ => keep().map_or_else(|who| who, |_| Keeper::Here),
    }
}

/// The newest first, also what others just handed over.
pub fn list() -> Vec<Shown> {
    collect();
    problems::list()
}

/// Forgets everything. False if the file couldn't be emptied: say so.
pub fn clear() -> bool {
    collect();
    problems::clear()
}

/// Off also forgets everything. False if the file couldn't be changed, and then nothing is: say so.
pub fn set_on(on: bool) -> bool {
    collect();
    problems::set_on(on)
}

/// Call on the way out, and when Windows signs out or shuts down.
pub fn finish() {
    // Another thread may be taking over right now. It's done in a moment.
    let since = Instant::now();
    let mut held = loop {
        match LOCK.try_lock() {
            Ok(held) => break Some(held),
            Err(Busy::Poisoned(held)) => break Some(held.into_inner()),
            Err(Busy::WouldBlock) if since.elapsed() > Duration::from_secs(2) => break None,
            Err(Busy::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if held.is_some() && ROLE.load(SeqCst) == KEEPER {
        collect();
        problems::finish();
    }
    ROLE.store(OFF, SeqCst);
    if let Some(held) = &mut held {
        held.take();
    }
}

/// Notes a problem, with the place in the code that called this.
#[track_caller]
pub fn note(problem: Problem, detail: impl Into<Detail>) {
    let detail = detail.into();
    match keeper() {
        Keeper::Here => record(problem, detail),
        Keeper::Another => {
            static SAID: Mutex<Vec<(Problem, Detail, Instant)>> = Mutex::new(Vec::new());
            let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
            said.retain(|s| s.2.elapsed() < QUIET);
            if !said.iter().any(|s| (s.0, s.1) == (problem, detail)) {
                said.push((problem, detail, Instant::now()));
                hand_over(problem, detail);
            }
        }
        Keeper::Nobody => {}
    }
}

/// For how many days the same problem isn't noted again. Otherwise the list would tell how many files it was
/// about, or on which days Shorui was open. A day more than it says, for the time zones.
fn quiet_days(problem: Problem) -> i64 {
    use Problem::*;
    match problem {
        // These happen by themselves, without anyone asking for something.
        Page | Window | PageStart | Engine | SettingsRead | SettingsSave | ShelfRead | ShelfSave | ShelfCopy | NotesRead | Reach | Limit | Web | Answer => 7,
        // `problems.rs` and `is_news` see to these.
        Crash | OtherCrash | ClosedUnexpectedly => 0,
        _ => 2,
    }
}

/// Notes a problem, unless the list has the same one from the last days. The list itself remembers, also
/// after a restart, and an emptied one notes it again.
#[track_caller]
fn record(problem: Problem, detail: Detail) {
    // Several files are worked on at once, and they mustn't all find the list without it.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let at = std::panic::Location::caller();
    let spot = format!("{} {}", at.file().rsplit(['/', '\\']).next().unwrap_or_default(), at.line());
    let number = match detail {
        Detail::None => String::new(),
        Detail::System(n) => format!("{} {n}", if cfg!(windows) { "Windows error" } else { "system error" }),
        Detail::Http(n) => format!("web answer {n}"),
        Detail::Files(n) => format!("files: {n}"),
        Detail::Page(l, c) => format!("page {l}:{c}"),
    };
    let today = (SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) / 86_400) as i64;
    let recent = |when: &str| day(when).is_some_and(|d| (today - d).abs() < quiet_days(problem));
    let same = |p: &Shown| p.code == problem as u16 && p.detail == number && p.spot == spot && p.version == env!("CARGO_PKG_VERSION") && recent(&p.when);
    if !problems::list().iter().any(same) {
        problems::note(problem, detail);
    }
}

/// "2026-12-13 …" as days since 1970.
fn day(when: &str) -> Option<i64> {
    let mut parts = when.get(..10)?.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    // Years that start in March, so that the leap day comes last.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    Some(365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468)
}

/// Also runs in a crash, so it waits for nothing.
fn hand_over(problem: Problem, detail: Detail) {
    static SENT: AtomicU32 = AtomicU32::new(0);
    static CRASHES: AtomicU32 = AtomicU32::new(0);
    let Some((_, desk)) = PLACES.get().filter(|p| is_real(&p.1)) else { return };
    let (sent, most) = match problem {
        Problem::OtherCrash => (&CRASHES, MOST_CRASHES),
        _ => (&SENT, MOST),
    };
    let n = sent.fetch_add(1, SeqCst);
    if n >= most {
        return;
    }
    // Renamed into place, so a half-written note is never read.
    let name = format!("note-{}-{}-{n}", std::process::id(), problem as u16);
    let temp = desk.join(format!("{name}.tmp"));
    if fs::write(&temp, write(problem, detail)).is_ok() {
        let _ = fs::rename(&temp, desk.join(format!("{name}.txt")));
    }
}

/// Four numbers: the problem, the kind of detail, and what it says.
fn write(problem: Problem, detail: Detail) -> String {
    let (kind, a, b) = match detail {
        Detail::None => (0, 0i64, 0i64),
        Detail::System(n) => (1, i64::from(n), 0),
        Detail::Http(n) => (2, n.into(), 0),
        Detail::Files(n) => (3, n.into(), 0),
        Detail::Page(l, c) => (4, l.into(), i64::from(c)),
    };
    format!("{} {kind} {a} {b}", problem as u16)
}

/// `problems::note` then checks the numbers themselves.
fn read(text: &str) -> Option<(Problem, Detail)> {
    let numbers: Option<Vec<i64>> = text.split(' ').map(|n| n.parse().ok()).collect();
    let [code, kind, a, b] = numbers?[..] else { return None };
    let problem = *Problem::ALL.iter().find(|p| i64::from(**p as u16) == code)?;
    let detail = match (kind, a, b) {
        (0, 0, 0) => Detail::None,
        (1, n, 0) => Detail::System(n.try_into().ok()?),
        (2, n, 0) => Detail::Http(n.try_into().ok()?),
        (3, n, 0) => Detail::Files(n.try_into().ok()?),
        (4, l, c) => Detail::Page(l.try_into().ok()?, c.try_into().ok()?),
        _ => return None,
    };
    Some((problem, detail))
}

/// "note-1234-20-0.txt", as `hand_over` names a note: `Some(true)`. One it didn't finish: `Some(false)`.
fn is_note(name: &str) -> Option<bool> {
    let (stem, whole) = name.strip_suffix(".txt").map(|s| (s, true)).or_else(|| name.strip_suffix(".tmp").map(|s| (s, false)))?;
    let numbers: Vec<&str> = stem.strip_prefix("note-")?.split('-').collect();
    (numbers.len() == 3 && numbers.iter().all(|n| (1..=10).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))).then_some(whole)
}

/// Takes in what the others left.
fn collect() {
    let Some((_, desk)) = PLACES.get().filter(|p| ROLE.load(SeqCst) == KEEPER && is_real(&p.1)) else { return };
    for note in fs::read_dir(desk).into_iter().flatten().flatten() {
        // Anything else there isn't ours.
        let Some(whole) = note.file_name().to_str().and_then(is_note) else { continue };
        let (path, about) = (note.path(), note.metadata());
        let age = about.as_ref().ok().and_then(|m| m.modified().ok()).and_then(|t| SystemTime::now().duration_since(t).ok());
        let stale = age.is_some_and(|a| a > STALE);
        if !whole && !stale {
            continue;
        }
        let small = whole && about.is_ok_and(|m| m.is_file() && m.len() < 64);
        let text = if small { fs::read_to_string(&path).ok() } else { None };
        // Whoever deletes a note owns it.
        if fs::remove_file(&path).is_ok() {
            match text.as_deref().and_then(read) {
                // Better late than never. Its words say so.
                Some((problem, detail)) if !stale || problem == Problem::OtherCrash => record(problem, detail),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn our_own_crashes_are_told_apart() {
        assert!(is_ours(file!()) && is_ours("src\\books\\mobi.rs") && is_ours("src/../../../src/render.rs"), "{}", file!());
        for other in ["~\\.cargo\\registry\\src\\x\\image-0.25.0\\src\\lib.rs", "/rustc/1/library/core/src/option.rs", ""] {
            assert!(!is_ours(other), "{other}");
        }
    }

    #[test]
    fn days_are_counted_right() {
        assert_eq!(day("1970-01-01 00:00"), Some(0));
        assert_eq!(day("2024-02-29 12:00"), Some(19782));
        assert_eq!(day("2026-12-13 06:14"), Some(20800));
        assert_eq!(day("nothing"), None);
    }

    #[test]
    fn only_numbers_of_ours_get_through() {
        let details = [Detail::None, Detail::System(-5), Detail::System(112), Detail::Http(404), Detail::Files(3), Detail::Page(1, 2)];
        for &problem in Problem::ALL {
            for detail in details {
                assert_eq!(read(&write(problem, detail)), Some((problem, detail)));
            }
        }
        for bad in ["", "1", "1 0 0", "1 0 0 0 0", "9999 0 0 0", "1 9 0 0", "1 0 5 0", "1 2 70000 0", "1 2 404 1", "diary.pdf", "1 0 0 0 diary.pdf", "1 0 0 diary.pdf", "1 0 0 0\r\nhunter2"] {
            assert_eq!(read(bad), None, "{bad}");
        }
        assert_eq!((is_note("note-1234-20-0.txt"), is_note("note-1234-20-0.tmp")), (Some(true), Some(false)));
        for other in ["diary.txt", "leader", "note-1-2.txt", "note-1-2-3-4.txt", "note-1--3.txt", "2026-12-13.txt", "note-1-2-3.pdf", "note-1-2-3.txt.txt", "note-12345678901-2-3.txt", "note-.txt", ".txt"] {
            assert_eq!(is_note(other), None, "{other}");
        }
    }

    /// Reads a damaged file on a thread for that, and panics.
    fn damaged() {
        let read = std::thread::Builder::new().name("books".into()).spawn(|| panic!("diary.pdf, hunter2")).unwrap();
        assert!(read.join().is_err());
        crate::unreadable();
    }

    /// Runs this test program again, as another Shorui that does `what`.
    fn another(dir: &Path, what: &str) -> String {
        let mut run = Command::new(std::env::current_exe().unwrap());
        run.args(["--exact", "problem_share::tests::one_of_several", "--nocapture", "--ignored"]).env("SHORUI_TEST_AS", what).env("SHORUI_TEST_IN", dir);
        let out = run.output().unwrap();
        String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned()
    }

    /// Not a test by itself: `several_share_one_log` starts it as the other Shoruis.
    #[test]
    #[ignore]
    fn one_of_several() {
        let (Ok(what), Some(dir)) = (std::env::var("SHORUI_TEST_AS"), std::env::var_os("SHORUI_TEST_IN")) else { return };
        let dir = PathBuf::from(dir);
        // A file each says that it did what it should, as a failure in here isn't seen outside.
        let done = || fs::write(dir.join(format!("did-{what}")), "").unwrap();
        let crashed = start(&dir, || std::thread::current().name() == Some("books"));
        match what.as_str() {
            "guest" => {
                assert_eq!(keeper(), Keeper::Another);
                for _ in 0..5 {
                    note(Problem::Save, Detail::System(112));
                }
                damaged();
            }
            "crash" => {
                done();
                panic!("diary.pdf, hunter2")
            }
            // Each is another run of Shorui, and still they don't add up.
            "alone" => note(Problem::Convert, Detail::None),
            // Ended from outside, as far as the log knows.
            "killed" => {
                done();
                std::process::exit(0)
            }
            // Another one keeps the log and is ended from outside while this one is open.
            "waits" => {
                assert_eq!((keeper(), another_crashed()), (Keeper::Another, false));
                done();
                let since = Instant::now();
                while keeper() != Keeper::Here && since.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                assert_eq!((keeper(), another_crashed(), another_crashed()), (Keeper::Here, true, false));
                fs::write(dir.join("did-take"), "").unwrap();
            }
            "leads" => {
                done();
                let since = Instant::now();
                while !dir.join("did-waits").exists() && since.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                std::process::exit(0)
            }
            "main" => {
                assert!(crashed && !another_crashed(), "the one before ended without closing");
                main_one(&dir);
            }
            _ => {}
        }
        finish();
        done();
    }

    fn main_one(dir: &Path) {
        assert_eq!(keeper(), Keeper::Here);
        let desk = dir.join(FOLDERS.1);
        // A damaged file can crash what reads it. That's no crash of Shorui's, and how many there were is nobody's
        // business.
        for _ in 0..3 {
            damaged();
        }
        assert_eq!(list().iter().map(|e| (e.code, e.times)).collect::<Vec<_>>(), [(Problem::Open as u16, 1), (2, 1), (Problem::Convert as u16, 1)]);
        another(dir, "guest");
        another(dir, "crash");
        // Someone else's: nothing in them gets in, and too old ones don't either. Other files stay.
        fs::write(desk.join("note-1-1-1.txt"), "20 0 0 0 hunter2").unwrap();
        fs::write(desk.join("note-1-1-2.txt"), "20 0 0 0").unwrap();
        for theirs in ["diary.txt", "2026-12-13.txt"] {
            fs::write(desk.join(theirs), "20 0 0 0").unwrap();
        }
        // But a crash does, however long it waited.
        fs::write(desk.join("note-1-1-3.txt"), "3 0 0 0").unwrap();
        for name in ["note-1-1-2.txt", "note-1-1-3.txt"] {
            let old = SystemTime::now() - Duration::from_secs(3600);
            File::options().write(true).open(desk.join(name)).unwrap().set_modified(old).unwrap();
        }
        for _ in 0..5 {
            note(Problem::ConvertStart, Detail::None);
        }

        let mut seen: Vec<(u16, u32)> = list().iter().map(|e| (e.code, e.times)).collect();
        seen.sort();
        // 10 twice: here, and in the other one.
        assert_eq!(seen, [(2, 1), (3, 2), (10, 1), (10, 1), (12, 1), (13, 1), (20, 1)]);
        let saved = list().into_iter().find(|e| e.code == Problem::Save as u16).unwrap();
        assert!(saved.detail.ends_with(" 112") && saved.spot.starts_with("problem_share.rs "), "{}", saved.spot);
        let mut left: Vec<_> = fs::read_dir(&desk).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["2026-12-13.txt", "diary.txt", "leader"]);
        let text = fs::read_to_string(dir.join(FOLDERS.0).join("problems.txt")).unwrap();
        assert!(!text.contains("hunter2") && !text.contains("diary"));

        // A crash nobody expects is noted with its place.
        let _ = std::panic::catch_unwind(|| panic!("diary.pdf, hunter2"));
        assert!(list().iter().any(|e| e.code == Problem::Crash as u16 && e.spot.starts_with("problem_share.rs ")));
        // The list can be emptied, with what others left a moment ago.
        another(dir, "guest");
        assert!(clear() && list().is_empty());
        finish();
        assert_eq!(keeper(), Keeper::Nobody);
        assert!(!dir.join(FOLDERS.0).join("open.txt").exists());
        note(Problem::Save, Detail::None);
    }

    /// Each Shorui is its own program here too, so this doesn't touch the other tests' crashes.
    #[test]
    fn several_share_one_log() {
        let dir = std::env::temp_dir().join(format!("shorui-several-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let did = |what: &str| dir.join(format!("did-{what}")).exists();
        another(&dir, "alone");
        another(&dir, "alone");
        assert!(did("alone") && dir.join(FOLDERS.0).join("problems.txt").is_file() && !dir.join(FOLDERS.0).join("open.txt").exists());
        another(&dir, "killed");
        let said = another(&dir, "main");
        assert!(did("killed") && did("guest") && did("crash") && did("main"), "{said}");
        // The next one can keep it again.
        another(&dir, "alone");
        assert!(fs::read_to_string(dir.join(FOLDERS.0).join("problems.txt")).unwrap().contains("code 12"));

        // One that stays open hears of it when the other is ended from outside.
        let (here, lead) = (dir.clone(), std::thread::spawn({ let dir = dir.clone(); move || another(&dir, "leads") }));
        while !did("leads") && !lead.is_finished() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let said = another(&here, "waits");
        lead.join().unwrap();
        assert!(did("take"), "{said}");

        // The folder for the notes leads somewhere else: nothing there is touched, and nobody keeps the log.
        let (linked, theirs) = (dir.join("linked"), dir.join("theirs"));
        fs::create_dir_all(&linked).unwrap();
        fs::create_dir_all(&theirs).unwrap();
        fs::write(theirs.join("note-1-20-1.txt"), "20 0 0 0").unwrap();
        assert!(Command::new("cmd").args(["/c", "mklink", "/J"]).arg(linked.join(FOLDERS.1)).arg(&theirs).output().unwrap().status.success());
        another(&linked, "alone");
        assert!(!linked.join(FOLDERS.0).exists() && theirs.join("note-1-20-1.txt").exists());
        fs::remove_dir(linked.join(FOLDERS.1)).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
