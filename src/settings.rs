//! Saved preferences, in `%APPDATA%\Shorui\settings.txt` as `key=value` lines.

use crate::ocr::Kind;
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
    [("Yellow", [255, 216, 77]), ("Green", [134, 239, 172]), ("Pink", [249, 168, 212]), ("Purple", [196, 181, 253])];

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
            books: false,
            window: None,
            recent: Vec::new(),
            session: Vec::new(),
            first: false,
            loaded: now(),
        }
    }
}

/// Where settings and the bookshelf are kept.
pub fn folder() -> Option<PathBuf> {
    // SHORUI_CONFIG_DIR keeps them somewhere else: a portable copy, or a test run.
    if let Some(dir) = std::env::var_os("SHORUI_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Shorui"))
}

fn path() -> Option<PathBuf> {
    Some(folder()?.join("settings.txt"))
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Settings {
    pub fn load() -> Self {
        let mut s = Self::default();
        match path().map(std::fs::read) {
            Some(Ok(bytes)) => s.read(&String::from_utf8_lossy(&bytes)),
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => note(Problem::SettingsRead, &e),
            _ => {}
        }
        s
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

    /// Takes in what another Shorui window saved meanwhile: files it opened, and the remembered
    /// tabs unless they are this window's to remember.
    fn take_in(&mut self, other: Settings) {
        for r in other.recent {
            if r.opened > self.loaded && !self.recent.iter().any(|o| o.path == r.path) {
                let at = self.recent.iter().position(|o| o.opened < r.opened).unwrap_or(self.recent.len());
                self.recent.insert(at, r);
            }
        }
        if !self.first {
            self.session = other.session;
        }
    }

    /// Takes files off the recent list, for good.
    pub fn forget(&mut self, gone: impl Fn(&Recent) -> bool) {
        self.recent.retain(|r| !gone(r));
        self.loaded = now();
    }

    pub fn save(&mut self) {
        let Some(p) = path() else { return };
        if p.exists() {
            self.take_in(Self::load());
        }
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let zoom = match self.open_zoom {
            OpenZoom::FitWidth => "fit_width",
            OpenZoom::FitPage => "fit_page",
            OpenZoom::Actual => "actual",
        };
        let text = format!(
            "open_zoom={zoom}\nsidebar={}\nauto_update={}\nhighlight={}\nlast_check={}\n",
            self.sidebar, self.auto_update, self.highlight, self.last_check
        );
        let mut text = text;
        text += &format!("restore_session={}\ntwo_page={}\nediting={}\nocr={}\n", self.restore_session, self.two_page, self.editing, self.ocr);
        text += &format!("ocr_engine={}\nnight={}\nbooks={}\n", self.ocr_engine.key(), self.night, self.books);
        if let Some(ver) = &self.update_found {
            text += &format!("update_found={ver}\n");
        }
        if let Some((ver, until)) = &self.update_later {
            text += &format!("update_later={ver}|{until}\n");
        }
        if let Some(w) = self.window {
            text += &format!("window={}\n", w.to_setting());
        }
        for r in &self.recent {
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
        for (path, page, zoom) in &self.session {
            text += &format!("session={}|{page}|{zoom}\n", path.display());
        }
        if let Err(e) = write_safely(&p, text.as_bytes(), None) {
            note(Problem::SettingsSave, &e);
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
    let write = || {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        // On the disk before the old file goes, or a power cut could lose both.
        f.sync_all()?;
        drop(f);
        if !mark.is_empty() {
            let _ = std::fs::write(web_mark(&tmp), &mark); // some drives can't keep it
        }
        let mut tries = 0;
        loop {
            match std::fs::rename(&tmp, path) {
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
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
