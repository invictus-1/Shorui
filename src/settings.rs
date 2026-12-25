//! Saved preferences, in `%APPDATA%\Shorui\settings.txt` as `key=value` lines.

use crate::{ocr::Kind, words::{self, Lang, key}};
use shorui_problems::{Problem, note, quietly};
use std::{
    io::Write,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPO: &str = "invictus-1/Shorui";
pub const REPO_URL: &str = "https://github.com/invictus-1/Shorui";

/// Highlight colours offered in Settings: name and RGB.
pub const HIGHLIGHTS: [(&str, [u8; 3]); 4] =
    [(key("Yellow"), [255, 216, 77]), (key("Green"), [134, 239, 172]), (key("Pink"), [249, 168, 212]), (key("Purple"), [196, 181, 253])];

#[derive(Clone, Copy, PartialEq)]
pub enum OpenZoom {
    FitWidth,
    FitPage,
    Actual,
}

/// A file opened before: where the reader was in it, and when.
#[derive(Clone, PartialEq)]
pub struct Recent {
    pub path: PathBuf,
    pub page: u32,
    pub zoom: f32,
    /// Page count when last open; 0 if not known yet.
    pub pages: u32,
    /// Unix time it was last opened.
    pub opened: u64,
    /// Pinned files stay at the front of the start screen and are never dropped from the list.
    pub pinned: bool,
}

/// How many unpinned files the recent list keeps.
const RECENT_MAX: usize = 24;

#[derive(Clone, PartialEq)]
pub struct Settings {
    pub open_zoom: OpenZoom,
    pub sidebar: bool,
    pub auto_update: bool,
    pub highlight: usize,
    /// Unix time of the last automatic update check.
    pub last_check: u64,
    /// A newer release the last check found, kept so it is still offered after a restart.
    pub update_found: Option<String>,
    /// "Later" on the update pop-up: the version put off, and until when (Unix time).
    pub update_later: Option<(String, u64)>,
    pub restore_session: bool,
    pub two_page: bool,
    /// Pages can be rotated, moved, put in and deleted. Off, so nobody does it by accident.
    pub editing: bool,
    /// Read scanned pages with OCR so their text can be found and selected.
    pub ocr: bool,
    /// Which engine reads them.
    pub ocr_engine: Kind,
    /// Pages drawn light on dark.
    pub night: bool,
    /// How fast texts are read aloud, and with which voice, by language ("de").
    pub speed: f32,
    pub voices: std::collections::BTreeMap<String, String>,
    /// The one chosen in Settings. None: the same as Windows.
    pub language: Option<Lang>,
    /// The colour, thickness and letter size for drawing and writing on pages.
    pub drawing: crate::draw::Style,
    /// The Books section was in front when Shorui last closed.
    pub books: bool,
    /// Where the window was when Shorui last closed.
    pub window: Option<crate::window::Placement>,
    /// Most recently opened files, newest first.
    pub recent: Vec<Recent>,
    /// The tabs open when Shorui last closed: file, page and zoom.
    pub session: Vec<(PathBuf, u32, f32)>,
    /// This is the first window, whose tabs are the ones remembered. Not saved.
    pub first: bool,
    /// When this window last had the whole recent list. Not saved.
    loaded: u64,
    /// The file was there but couldn't be read at the start, so these are mostly the defaults.
    /// They may not be saved over the real ones. Not saved.
    unread: bool,
    // A later click can return an explicit choice to its default while the file is still busy.
    touched: std::collections::HashSet<&'static str>,
    /// As they were when this window last read or wrote them. What is still the same wasn't changed here. Not saved.
    base: Option<Box<Settings>>,
}

/// Does something with every choice that is kept, but not with the files.
macro_rules! each {
    ($do:ident) => {
        $do!(open_zoom, sidebar, auto_update, highlight, last_check, update_found, update_later, restore_session, two_page, editing, ocr, ocr_engine, night, speed, voices, language, drawing, books, window)
    };
}

impl Default for Settings {
    fn default() -> Self {
        Self { open_zoom: OpenZoom::FitWidth, sidebar: true, auto_update: true,
            highlight: 0,
            last_check: 0,
            update_found: None,
            update_later: None,
            restore_session: true,
            two_page: false,
            editing: false,
            ocr: true,
            ocr_engine: Kind::Windows,
            night: false,
            speed: 1.0,
            voices: Default::default(),
            language: None,
            drawing: Default::default(),
            books: false,
            window: None,
            recent: Vec::new(),
            session: Vec::new(),
            first: false,
            loaded: now(),
            unread: false,
            touched: Default::default(),
            base: None,
        }
    }
}

/// Where settings and the bookshelf are kept.
pub fn folder() -> Option<PathBuf> {
    crate::place::settings()
}

fn path() -> Option<PathBuf> {
    Some(folder()?.join("settings.txt"))
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Settings {
    pub fn load() -> Self {
        path().map_or_else(Self::default, |p| Self::load_from(&p))
    }

    fn load_from(p: &Path) -> Self {
        let mut s = Self::default();
        match Some(std::fs::read(p)) {
            Some(Ok(bytes)) => s.read(&String::from_utf8_lossy(&bytes)),
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                note(Problem::SettingsRead, &e);
                s.unread = true;
            }
            _ => {}
        }
        s.keep_base();
        s
    }

    fn keep_base(&mut self) {
        self.base = None;
        self.base = Some(Box::new(self.clone()));
    }

    fn remember_changes(&mut self) {
        let d = Settings::default();
        macro_rules! watch {
            ($($f:ident),*) => { $(if self.$f != d.$f { self.touched.insert(stringify!($f)); })* };
        }
        each!(watch);
        watch!(session);
    }

    /// The real settings, read late: they count, except where this window changed something.
    fn fill_in(&mut self, real: Settings) {
        let d = Settings::default();
        self.base = Some(Box::new(real.clone()));
        macro_rules! keep {
            ($($f:ident),*) => { $(if self.$f == d.$f && !self.touched.contains(stringify!($f)) { self.$f = real.$f.clone(); })* };
        }
        each!(keep);
        keep!(session);
        // This window's files are the newest: the real list goes after them.
        for r in real.recent {
            if !self.recent.iter().any(|o| o.path == r.path) {
                let at = self.recent.iter().position(|o| o.opened < r.opened).unwrap_or(self.recent.len());
                self.recent.insert(at, r);
            }
        }
        self.unread = false;
        self.touched.clear();
    }

    fn read(&mut self, text: &str) {
        let s = self;
        // A zoom that isn't a sensible number counts as not known.
        let zoom = |v: &str| v.parse().ok().filter(|z: &f32| z.is_finite() && *z > 0.0).unwrap_or(0.0f32);
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match (key.trim(), value.trim()) {
                ("open_zoom", "fit_width") => s.open_zoom = OpenZoom::FitWidth,
                ("open_zoom", "fit_page") => s.open_zoom = OpenZoom::FitPage,
                ("open_zoom", "actual") => s.open_zoom = OpenZoom::Actual,
                ("sidebar", v) => s.sidebar = v == "true",
                ("auto_update", v) => s.auto_update = v == "true",
                ("highlight", v) => s.highlight = v.parse().unwrap_or(0).min(HIGHLIGHTS.len() - 1),
                ("last_check", v) => s.last_check = v.parse().unwrap_or(0),
                ("update_found", v) => {
                    // Before 0.6 an address followed the version.
                    let ver = v.split('|').next().unwrap_or("");
                    s.update_found = crate::updates::number(ver).map(|_| ver.to_string());
                }
                ("update_later", v) => {
                    if let Some((ver, until)) = v.split_once('|') {
                        s.update_later = Some((ver.to_string(), until.parse().unwrap_or(0)));
                    }
                }
                ("restore_session", v) => s.restore_session = v == "true",
                ("two_page", v) => s.two_page = v == "true",
                ("editing", v) => s.editing = v == "true",
                ("ocr", v) => s.ocr = v == "true",
                ("ocr_engine", v) => s.ocr_engine = Kind::from_key(v).unwrap_or(Kind::Windows),
                ("night", v) => s.night = v == "true",
                ("aloud_speed", v) => s.speed = v.parse().ok().filter(|v| crate::aloud::SPEEDS.contains(v)).unwrap_or(1.0),
                ("voice", v) => s.voices.extend(v.split_once('|').map(|(l, n)| (l.to_string(), n.to_string()))),
                ("language", v) => s.language = Lang::from_tag(v),
                ("drawing", v) => s.drawing = crate::draw::Style::from_setting(v),
                ("books", v) => s.books = v == "true",
                ("window", v) => s.window = crate::window::Placement::from_setting(v),
                ("recent", v) if !v.is_empty() => {
                    // file|page|zoom|pages|opened|pinned, or just the file (before 0.5).
                    let parts: Vec<&str> = if v.matches('|').count() == 5 { v.rsplitn(6, '|').collect() } else { vec![v] };
                    let field = |i: usize| parts.get(parts.len().wrapping_sub(1 + i)).copied().unwrap_or("");
                    let path = PathBuf::from(field(0));
                    if !path.as_os_str().is_empty() && !s.recent.iter().any(|r| r.path == path) {
                        s.recent.push(Recent {
                            path,
                            page: field(1).parse().unwrap_or(0),
                            zoom: zoom(field(2)),
                            pages: field(3).parse().unwrap_or(0),
                            opened: field(4).parse().unwrap_or(0),
                            pinned: field(5) == "1",
                        });
                    }
                }
                ("session", v) => {
                    // file|page|zoom. '|' can't appear in a Windows path.
                    let mut parts = v.rsplitn(3, '|');
                    let zoom = zoom(parts.next().unwrap_or(""));
                    let page = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
                    if let Some(path) = parts.next().filter(|p| !p.is_empty()) {
                        s.session.push((PathBuf::from(path), page, zoom));
                    }
                }
                _ => {}
            }
        }
    }

    /// Takes in what another Shorui window saved meanwhile: files it opened, where it left them, and the
    /// remembered tabs unless they are this window's to remember. Gives back what to write: the other's choices,
    /// except where this window changed one. Those on the screen here stay as they are.
    fn take_in(&mut self, other: Settings) -> Settings {
        let base = self.base.take();
        let before = |path: &Path| base.as_ref().and_then(|b| b.recent.iter().find(|r| r.path == path));
        for r in &mut self.recent {
            let (Some(theirs), Some(before)) = (other.recent.iter().find(|o| o.path == r.path), before(&r.path)) else { continue };
            let place = |r: &Recent| (r.page, r.zoom, r.pages);
            // Changed in both windows: this one is the last to say.
            if place(r) == place(before) {
                (r.page, r.zoom, r.pages) = place(theirs);
            }
            if r.pinned == before.pinned {
                r.pinned = theirs.pinned;
            }
            r.opened = r.opened.max(theirs.opened);
        }
        // Taken off the list there, and not opened here since.
        self.recent.retain(|r| before(&r.path) != Some(r) || other.recent.iter().any(|o| o.path == r.path));
        for r in &other.recent {
            if r.opened > self.loaded && !self.recent.iter().any(|o| o.path == r.path) {
                let at = self.recent.iter().position(|o| o.opened < r.opened).unwrap_or(self.recent.len());
                self.recent.insert(at, r.clone());
            }
        }
        if !self.first {
            self.session = other.session.clone();
        }
        let mut out = self.clone();
        if let Some(base) = &base {
            macro_rules! theirs {
                ($($f:ident),*) => { $(if self.$f == base.$f { out.$f = other.$f.clone(); })* };
            }
            each!(theirs);
        }
        self.base = base;
        out
    }

    /// Takes files off the recent list, for good.
    pub fn forget(&mut self, gone: impl Fn(&Recent) -> bool) {
        self.recent.retain(|r| !gone(r));
        self.loaded = now();
    }

    pub fn save(&mut self) {
        if let Some(p) = path() {
            self.save_to(&p);
        }
    }

    fn save_to(&mut self, p: &Path) {
        if self.unread {
            self.remember_changes();
            match std::fs::read(p) {
                Ok(bytes) => {
                    let mut real = Settings::default();
                    real.read(&String::from_utf8_lossy(&bytes));
                    self.fill_in(real);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.unread = false,
                // Still held: writing now would throw the real ones away.
                Err(_) => return,
            }
        }
        let other = Self::load_from(p);
        if other.unread { return; }
        let out = if p.exists() { self.take_in(other) } else { self.clone() };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let zoom = match out.open_zoom {
            OpenZoom::FitWidth => "fit_width",
            OpenZoom::FitPage => "fit_page",
            OpenZoom::Actual => "actual",
        };
        let text = format!(
            "open_zoom={zoom}\nsidebar={}\nauto_update={}\nhighlight={}\nlast_check={}\n",
            out.sidebar, out.auto_update, out.highlight, out.last_check
        );
        let mut text = text;
        text += &format!("restore_session={}\ntwo_page={}\nediting={}\nocr={}\n", out.restore_session, out.two_page, out.editing, out.ocr);
        text += &format!("ocr_engine={}\nnight={}\nbooks={}\ndrawing={}\n", out.ocr_engine.key(), out.night, out.books, out.drawing.to_setting());
        if out.speed != 1.0 {
            text += &format!("aloud_speed={}\n", out.speed);
        }
        for (lang, name) in &out.voices {
            text += &format!("voice={lang}|{name}\n");
        }
        // The setup's `forget.rs` knows this line too, like every other.
        if let Some(l) = out.language {
            text += &format!("language={}\n", l.tag());
        }
        if let Some(ver) = &out.update_found {
            text += &format!("update_found={ver}\n");
        }
        if let Some((ver, until)) = &out.update_later {
            text += &format!("update_later={ver}|{until}\n");
        }
        if let Some(w) = out.window {
            text += &format!("window={}\n", w.to_setting());
        }
        for r in &out.recent {
            text += &format!(
                "recent={}|{}|{}|{}|{}|{}\n",
                r.path.display(),
                r.page,
                r.zoom,
                r.pages,
                r.opened,
                if r.pinned { 1 } else { 0 }
            );
        }
        for (path, page, zoom) in &out.session {
            text += &format!("session={}|{page}|{zoom}\n", path.display());
        }
        match write_safely(p, text.as_bytes(), None) {
            Ok(()) => self.keep_base(),
            Err(e) => note(Problem::SettingsSave, &e),
        }
    }

    /// Puts a file at the top of the recent list, keeping where the reader was in it.
    pub fn remember(&mut self, path: &std::path::Path) {
        let mut entry = match self.recent.iter().position(|r| r.path == path) {
            Some(i) => self.recent.remove(i),
            None => Recent { path: path.to_path_buf(), page: 0, zoom: 0.0, pages: 0, opened: 0, pinned: false },
        };
        entry.opened = now();
        self.recent.insert(0, entry);
        let mut unpinned = 0;
        self.recent.retain(|r| {
            unpinned += !r.pinned as usize;
            r.pinned || unpinned <= RECENT_MAX
        });
    }

    /// Records the page, zoom and page count a file was left at.
    pub fn note_place(&mut self, path: &std::path::Path, page: u32, zoom: f32, pages: u32) {
        if let Some(r) = self.recent.iter_mut().find(|r| r.path == path) {
            (r.page, r.zoom, r.pages) = (page, zoom, pages);
        }
    }

    /// Where a file was left last time: page and zoom.
    pub fn place(&self, path: &std::path::Path) -> Option<(u32, f32)> {
        self.recent.iter().find(|r| r.path == path && r.zoom > 0.0).map(|r| (r.page, r.zoom))
    }

    /// From here on, Shorui speaks the language that was chosen.
    pub fn speak(&self) {
        words::speak(self.language);
    }

    pub fn highlight_rgb(&self) -> [u8; 3] {
        HIGHLIGHTS[self.highlight.min(HIGHLIGHTS.len() - 1)].1
    }
}

/// Opens Windows Settings on Shorui's default-apps page. Windows does not allow an app to make
/// itself the default; the user confirms there.
pub fn open_default_apps() {
    open_url("ms-settings:defaultapps?registeredAppUser=Shorui");
}

/// Opens File Explorer with the file selected.
pub fn show_in_folder(path: &Path) {
    let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    let started = quietly(|| Command::new(root.join("explorer.exe")).raw_arg(format!("/select,\"{}\"", path.display())).spawn());
    if let Err(e) = started {
        not_opened(&e);
    }
}

/// For the problem log, from one line: it doesn't say what was to be opened.
fn not_opened(e: &std::io::Error) {
    const CANCELLED: i32 = 1223;
    if e.raw_os_error() != Some(CANCELLED) {
        note(Problem::Shell, e);
    }
}

/// Opens an address with whatever Windows uses for it. Callers check what kind it is.
pub fn open_url(url: &str) {
    use windows::{
        Win32::{
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            UI::{
                Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
        core::{HSTRING, PCWSTR, w},
    };
    let url = HSTRING::from(url);
    // Starting a browser can take a while.
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC,
            lpVerb: w!("open"),
            lpFile: PCWSTR(url.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // Windows says itself if it has no program for it.
        if ShellExecuteExW(&mut info).is_err() {
            not_opened(&std::io::Error::last_os_error());
        }
    });
}

/// Windows' note on a downloaded file that it came from the internet.
fn web_mark(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(":Zone.Identifier");
    p.into()
}

/// Writes a file so that it is never half there: a complete copy first, then one swap. A copy of a
/// downloaded file (`of`) keeps counting as downloaded.
pub fn write_safely(path: &Path, bytes: &[u8], of: Option<&Path>) -> std::io::Result<()> {
    let mut mark = Vec::new();
    if let Some(f) = of.and_then(|p| std::fs::File::open(web_mark(p)).ok()) {
        let _ = std::io::Read::read_to_end(&mut std::io::Read::take(f, 64 * 1024), &mut mark);
    }
    let mut tmp = path.as_os_str().to_owned();
    // A name of its own, also when two threads save at once.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    tmp.push(format!(".{}-{}.shorui-tmp", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let tmp = PathBuf::from(tmp);
    write_stage(path, tmp.as_path(), bytes, &mark)
}

fn write_stage(path: &Path, tmp: &Path, bytes: &[u8], mark: &[u8]) -> std::io::Result<()> {
    // The temporary name may have survived an interrupted save with this process id.
    let mut f = std::fs::File::create_new(tmp)?;
    let write = || {
        f.write_all(bytes)?;
        // On the disk before the old file goes, or a power cut could lose both.
        f.sync_all()?;
        drop(f);
        if !mark.is_empty() {
            let _ = std::fs::write(web_mark(tmp), mark); // some drives can't keep it
        }
        let mut tries = 0;
        loop {
            match std::fs::rename(tmp, path) {
                // A virus scanner or a sync program may be looking at the old file for a moment.
                Err(e) if tries < 4 && matches!(e.raw_os_error(), Some(5 | 32)) => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(60 * tries));
                }
                other => return other,
            }
        }
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_is_kept() {
        let p = std::env::temp_dir().join(format!("shorui-language-{}.txt", std::process::id()));
        let mut s = Settings { language: Some(Lang::Ja), ..Default::default() };
        s.save_to(&p);
        assert!(Settings::load_from(&p).language == Some(Lang::Ja));
        s.speak();
        assert_eq!(words::lang(), Lang::Ja);
        s.language = None;
        s.save_to(&p);
        assert!(!std::fs::read_to_string(&p).unwrap().contains("language") && Settings::load_from(&p).language.is_none());
        std::fs::remove_file(&p).unwrap();
    }

    /// Held by another program at the start: what this window never read isn't written over.
    #[test]
    fn settings_never_read_are_not_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("shorui-held-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.txt");
        let real = "night=true\nhighlight=2\nrecent=C:\\made-up\\atlas.pdf|4|1|9|100|1\n";
        std::fs::write(&p, real).unwrap();
        let held = std::fs::File::options().read(true).share_mode(0).open(&p).unwrap();
        let mut s = Settings::load_from(&p);
        assert!(!s.night);
        // Changed in this window, and saved while the file is still held.
        s.two_page = true;
        s.save_to(&p);
        drop(held);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), real);
        // Once it can be read, the real ones stay and this window's change is added.
        s.save_to(&p);
        let after = Settings::load_from(&p);
        assert!(after.night && after.two_page && after.highlight == 2);
        assert_eq!(after.recent.len(), 1);
        assert!(after.recent[0].pinned);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_occupied_save_name_is_left_alone() {
        use std::io::Write;
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("shorui-stages-{stamp}"));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("settings.txt");
        let other = dir.join("staged");
        std::fs::File::create_new(&other).unwrap().write_all(b"previous").unwrap();
        assert!(write_stage(&path, &other, b"new", &[]).is_err());
        assert_eq!(std::fs::read(&other).unwrap(), b"previous");
        assert!(!path.exists());
    }

    #[test]
    fn an_explicit_return_to_defaults_survives_a_late_read() {
        let mut local = Settings::default();
        local.unread = true;
        local.editing = true;
        local.remember_changes();
        local.editing = false;
        local.remember_changes();
        let mut real = Settings::default();
        real.editing = true;
        real.night = true;
        local.fill_in(real);
        assert!(local.night && !local.editing && !local.unread);
    }

    #[test]
    fn damaged_settings_still_load() {
        let mut s = Settings::default();
        s.read("highlight=99\nzoom\nrecent=C:\\a.pdf|3|NaN|9|5|1\nrecent=C:\\b.pdf|3|1.5|9|5|0\nsession=C:\\a.pdf|2|inf\nupdate_found=../x|y\n");
        assert_eq!(s.recent.iter().map(|r| r.zoom).collect::<Vec<_>>(), [0.0, 1.5]);
        assert_eq!(s.session[0].2, 0.0);
        assert!(s.update_found.is_none() && s.recent[0].pinned);
    }

    #[test]
    fn editing_is_off_until_switched_on() {
        let mut s = Settings::default();
        s.read("two_page=true\n");
        assert!(!s.editing);
        s.read("editing=true\n");
        assert!(s.editing);
    }

    #[test]
    fn two_windows_share_the_list() {
        let recent = |p: &str, opened| Recent { path: p.into(), page: 0, zoom: 0.0, pages: 0, opened, pinned: false };
        let mut ours = Settings { loaded: 10, recent: vec![recent("a", 12), recent("b", 5)], ..Default::default() };
        // "c" was opened by the other window; "d" was there before and has been removed here.
        ours.take_in(Settings { recent: vec![recent("c", 11), recent("a", 3), recent("d", 4)], session: vec![("c".into(), 1, 1.0)], ..Default::default() });
        assert_eq!(ours.recent.iter().map(|r| r.path.to_str().unwrap()).collect::<Vec<_>>(), ["a", "c", "b"]);
        assert_eq!(ours.session.len(), 1);
        ours.first = true;
        ours.session.clear();
        ours.take_in(Settings { session: vec![("c".into(), 1, 1.0)], ..Default::default() });
        assert!(ours.session.is_empty());
    }

    /// Each window writes only what it changed itself.
    #[test]
    fn two_windows_keep_each_other_s_changes() {
        let dir = std::env::temp_dir().join(format!("shorui-windows-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.txt");
        std::fs::write(&p, "highlight=0\nrecent=C:\\made-up\\atlas.pdf|3|1|300|100|0\nrecent=C:\\made-up\\old.pdf|1|1|2|90|0\n").unwrap();
        let (mut a, mut b) = (Settings::load_from(&p), Settings::load_from(&p));
        let atlas = Path::new("C:\\made-up\\atlas.pdf");
        a.note_place(atlas, 200, 1.5, 300);
        a.recent[0].pinned = true;
        a.highlight = 2;
        a.forget(|r| r.path.ends_with("old.pdf"));
        a.save_to(&p);
        b.night = true;
        b.save_to(&p);
        // A second time: nothing of A's was taken for B's.
        b.save_to(&p);
        let after = Settings::load_from(&p);
        assert!(after.highlight == 2 && after.night);
        assert_eq!(after.place(atlas), Some((200, 1.5)));
        assert!(after.recent.len() == 1 && after.recent[0].pinned);
        // What is on B's screen doesn't change by itself.
        assert_eq!(b.highlight, 0);
        // Back to what it was at first is a change too.
        a.highlight = 0;
        a.save_to(&p);
        b.note_place(atlas, 7, 1.0, 300);
        b.save_to(&p);
        let after = Settings::load_from(&p);
        assert!(after.highlight == 0 && after.night && after.place(atlas) == Some((7, 1.0)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn swaps_files() {
        let p = std::env::temp_dir().join(format!("shorui-test-{}", std::process::id()));
        write_safely(&p, b"one", None).unwrap();
        std::fs::write(web_mark(&p), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        write_safely(&p, b"two", Some(&p)).unwrap();
        assert!(std::fs::read_to_string(web_mark(&p)).unwrap().contains("ZoneId=3"));
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        std::fs::remove_file(&p).unwrap();
    }
}
