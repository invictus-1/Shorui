//! What the page talks to, the same on Windows and Android: the books' files, the shelf, your marks.

use std::{
    borrow::Cow,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use serde_json::{Value, json};

use super::{
    book::{self, Book},
    files,
    library::{self, Library},
};
use crate::settings;

/// Something the page or a book thread wants from the window.
pub enum Wish {
    /// Ask for files, or a folder, to add.
    AddFiles,
    AddFolder,
    /// Show the converter with these books in it.
    #[cfg(windows)]
    Convert(Vec<PathBuf>),
    /// Files dropped on the page.
    Dropped(Vec<PathBuf>),
    /// The open book's title, or nothing for the shelf.
    Title(String),
    /// A shortcut that is Shorui's, pressed while the page had the keyboard.
    Key(String),
    FullScreen(bool),
    /// Anything else Android is asked for (android/app/.../MainActivity.kt).
    #[cfg(target_os = "android")]
    Other(Value),
    /// Open this address in the browser.
    #[cfg(target_os = "android")]
    Link(String),
    /// Save these notes as a text file with this name.
    SaveNotes(String, String),
    /// Tell the page something.
    Event(Value),
    Ready,
    /// The page's process ended.
    Broken,
}

pub struct Shared {
    pub library: Library,
    /// The book being read.
    open: Mutex<Option<(String, Arc<Book>)>>,
    /// Files of books being unpacked. A page can ask for hundreds at once.
    unpacking: (Mutex<usize>, Condvar),
    tell: Box<dyn Fn(Wish) + Send + Sync>,
    /// For old browsers on Android, see `LOCK` in ui/lib.js.
    loose: AtomicBool,
}

impl Shared {
    /// `tell` gets what the page and the book threads want from the window.
    pub fn new(dir: PathBuf, tell: impl Fn(Wish) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { library: Library::new(dir), open: Mutex::new(None), unpacking: Default::default(), tell: Box::new(tell), loose: AtomicBool::new(false) })
    }

    pub fn wish(&self, w: Wish) {
        (self.tell)(w);
    }

    fn book(&self, id: &str) -> Result<Arc<Book>, String> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((o, b)) = &*open {
            if o == id {
                return Ok(b.clone());
            }
        }
        let e = self.library.find(id).ok_or("This book isn't on the shelf any more.")?;
        let b = Arc::new(book::open(&e.path)?);
        *open = Some((id.to_string(), b.clone()));
        Ok(b)
    }

    /// One file of a book, with no more than a few unpacked at the same time.
    fn file(&self, b: &Book, href: &str) -> Option<book::File> {
        let (count, free) = &self.unpacking;
        let mut n = free.wait_while(count.lock().unwrap_or_else(|e| e.into_inner()), |n| *n >= 4).unwrap_or_else(|e| e.into_inner());
        *n += 1;
        drop(n);
        let f = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.source.get(href))).ok().flatten();
        *count.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        free.notify_one();
        f
    }

    /// Adds books a few at a time, so the shelf fills up while a big folder is read. Those that
    /// can't be read come back with the reason.
    fn add_some(&self, paths: &[PathBuf], by_hand: bool) -> (Vec<library::Entry>, Vec<String>) {
        let (mut added, mut bad) = (Vec::new(), Vec::new());
        // In steps, so the shelf fills up as you watch, but never more than 40 of them: each one
        // writes the list.
        let (step, now) = ((paths.len() / 40).max(24), settings::now());
        for (i, some) in paths.chunks(step).enumerate() {
            if i > 0 {
                self.wish(Wish::Event(json!({"type": "shelf", "done": i * step, "of": paths.len()})));
            }
            for (p, r) in some.iter().zip(self.library.add_all(some, by_hand, now)) {
                match r {
                    Ok(e) => added.push(e),
                    Err(why) => bad.push(format!("{}: {why}", p.file_name().unwrap_or_default().to_string_lossy())),
                }
            }
        }
        (added, bad)
    }

    /// Adds these books, and opens the last of them when `read`.
    pub fn add(&self, files: &[PathBuf], read: bool) {
        let (added, bad) = self.add_some(files, true);
        self.wish(Wish::Event(json!({"type": "shelf", "bad": bad})));
        if let Some(b) = added.last().filter(|_| read) {
            self.wish(Wish::Event(json!({"type": "read", "id": b.id})));
        }
    }

    /// Adds a folder, which is looked through again whenever the shelf opens.
    pub fn add_folder(&self, folder: PathBuf) {
        let kept = self.library.change(|l| {
            if !l.folders.contains(&folder) {
                l.folders.push(folder.clone());
            }
        });
        if let Err(e) = kept {
            return self.wish(Wish::Event(json!({"type": "say", "text": e})));
        }
        let found = self.library.look(&folder);
        self.wish(Wish::Event(json!({"type": "shelf", "done": 0, "of": found.len()})));
        let (_, bad) = self.add_some(&found, false);
        self.wish(Wish::Event(json!({"type": "shelf", "bad": bad, "empty": found.is_empty()})));
    }
}

/// What the page asks of the window.
pub fn wish(text: &str) -> Option<Wish> {
    wanted(&serde_json::from_str(text).ok()?)
}

fn wanted(v: &Value) -> Option<Wish> {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Some(match v["do"].as_str()? {
        "ready" => Wish::Ready,
        "files" => Wish::AddFiles,
        "folder" => Wish::AddFolder,
        "title" => Wish::Title(s("title")),
        "key" => Wish::Key(s("key")),
        "full" => Wish::FullScreen(v["on"].as_bool()?),
        "notes" => Wish::SaveNotes(s("name"), s("text")),
        #[cfg(target_os = "android")]
        _ => Wish::Other(v.clone()),
        #[cfg(windows)]
        _ => return None,
    })
}

/// Our page: scripts only from itself, everything else only from here.
const APP_RULES: &str = "default-src 'none'; script-src http://shorui.localhost/app/ https://shorui.localhost/app/; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; \
     connect-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
/// A book's files: no scripts, and nothing from outside the book.
const BOOK_RULES: &str = "default-src 'none'; style-src 'self' 'unsafe-inline' data:; img-src 'self' data:; font-src 'self' data:; media-src 'self' data:; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-same-origin";
const SANDBOX: &str = "; sandbox allow-same-origin";

/// What a request gets. Every answer has its rules (see [`Answer::headers`]).
pub struct Answer {
    pub code: u16,
    pub mime: &'static str,
    rules: &'static str,
    pub bytes: Cow<'static, [u8]>,
}

impl Answer {
    pub fn headers(&self) -> [(&'static str, &'static str); 4] {
        [("content-security-policy", self.rules), ("x-content-type-options", "nosniff"), ("referrer-policy", "no-referrer"), ("cache-control", "no-store")]
    }
}

/// A request, as the window's side took it apart.
pub struct Ask<'a> {
    pub path: &'a str,
    pub query: Option<&'a str>,
    /// What our own page sent along. `None` for everything a book could have asked for: without
    /// scripts it can make the browser load things at most.
    pub api: Option<&'a [u8]>,
}

fn answer(code: u16, mime: &'static str, rules: &'static str, bytes: impl Into<Cow<'static, [u8]>>) -> Answer {
    Answer { code, mime, rules, bytes: bytes.into() }
}

pub fn fail(why: &str) -> Answer {
    answer(400, "application/json", BOOK_RULES, json!({"error": why}).to_string().into_bytes())
}

fn gone() -> Answer {
    answer(404, "text/plain", BOOK_RULES, Vec::new())
}

pub fn serve(s: &Shared, req: &Ask) -> Answer {
    let Some((kind, rest)) = req.path.trim_start_matches('/').split_once('/') else { return gone() };
    match kind {
        "app" => {
            let (mime, bytes): (_, &'static [u8]) = match rest {
                // One script, made for old browsers (android/web/build.mjs).
                #[cfg(target_os = "android")]
                "index.html" => ("text/html; charset=utf-8", include_bytes!("../../android/web/index.html")),
                #[cfg(target_os = "android")]
                "app.js" => ("text/javascript; charset=utf-8", include_bytes!("../../android/web/dist/app.js")),
                #[cfg(target_os = "android")]
                "app.css" => ("text/css; charset=utf-8", include_bytes!("../../android/web/dist/app.css")),
                #[cfg(windows)]
                "index.html" => ("text/html; charset=utf-8", include_bytes!("../../ui/index.html")),
                #[cfg(windows)]
                "style.css" => ("text/css; charset=utf-8", include_bytes!("../../ui/style.css")),
                #[cfg(windows)]
                "main.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/main.js")),
                #[cfg(windows)]
                "shelf.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/shelf.js")),
                #[cfg(windows)]
                "reader.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/reader.js")),
                #[cfg(windows)]
                "view.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/view.js")),
                #[cfg(windows)]
                "lib.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/lib.js")),
                _ => return gone(),
            };
            answer(200, mime, APP_RULES, bytes)
        }
        "cover" => match s.library.cover(rest) {
            Some(b) => answer(200, "image/jpeg", BOOK_RULES, b),
            None => gone(),
        },
        "book" => {
            let Some((id, href)) = rest.split_once('/') else { return gone() };
            let Some(f) = s.book(id).ok().and_then(|b| s.file(&b, &book::unquote(href))) else { return gone() };
            // Pages with mistakes XHTML doesn't forgive are asked for again as HTML.
            let mime = match f.mime {
                "application/xhtml+xml" if req.query == Some("html") => "text/html; charset=utf-8",
                m => m,
            };
            let mut bytes = if mime.starts_with("text/html") {
                let text = book::decode(&f.bytes);
                // Without a doctype, browsers lay pages out like it's 1998.
                let has = text.get(..text.floor_char_boundary(1000)).is_some_and(|h| h.to_lowercase().contains("<!doctype"));
                if has { text } else { format!("<!DOCTYPE html>{text}") }.into_bytes()
            } else {
                f.bytes
            };
            let loose = s.loose.load(Relaxed);
            if loose && mime.contains("html") {
                // A page that sends itself elsewhere would be gone. The frame's rules stop that, too.
                const WORD: &[u8] = b"http-equiv";
                for i in 0..bytes.len().saturating_sub(WORD.len()) {
                    if bytes[i] | 32 == b'h' && bytes[i..i + WORD.len()].eq_ignore_ascii_case(WORD) {
                        bytes[i] = b'x';
                    }
                }
            }
            answer(200, mime, BOOK_RULES.strip_suffix(SANDBOX).filter(|_| loose).unwrap_or(BOOK_RULES), bytes)
        }
        "api" if req.api.is_some() => {
            let v = req.api.and_then(|b| serde_json::from_slice(b).ok()).unwrap_or(Value::Null);
            match api(s, rest, &v) {
                Ok(v) => answer(200, "application/json", BOOK_RULES, v.to_string().into_bytes()),
                Err(e) => fail(&e),
            }
        }
        _ => gone(),
    }
}

fn api(s: &Shared, what: &str, v: &Value) -> Result<Value, String> {
    let id = v["id"].as_str().unwrap_or("");
    let lib = &s.library;
    let change = |f: &dyn Fn(&mut library::Entry)| {
        lib.change(|l| l.books.iter_mut().find(|b| b.id == id).map(f)).map(|_| Value::Null)
    };
    match what {
        "shelf" => {
            let l = lib.shelf();
            let books: Vec<_> = l.books.into_iter().filter(|b| !b.hidden).collect();
            Ok(json!({"books": books, "folders": l.folders}))
        }
        // New books in the folders, and books whose file is gone. Both can take a while.
        "look" => {
            let mut new = 0;
            for f in lib.shelf().folders {
                let before = lib.shelf().books.len();
                let found = lib.look(&f);
                s.add_some(&found, false);
                if !found.is_empty() {
                    s.wish(Wish::Event(json!({"type": "shelf"}))); // done: takes "Adding books" away
                }
                new += lib.shelf().books.len().saturating_sub(before);
            }
            let missing: Vec<_> = lib.shelf().books.into_iter().filter(|b| !b.hidden && !files::exists(&b.path)).map(|b| b.id).collect();
            Ok(json!({"new": new, "missing": missing}))
        }
        "open" => {
            let (b, marks) = (s.book(id)?, lib.notes(id)?);
            change(&|e| e.opened = settings::now())?;
            let e = lib.find(id).ok_or("This book isn't on the shelf any more.")?;
            Ok(json!({
                "entry": e, "kind": b.kind, "spine": b.spine, "toc": b.toc, "rtl": b.rtl, "vertical": b.vertical,
                "marks": marks,
            }))
        }
        "close" => {
            *s.open.lock().unwrap_or_else(|e| e.into_inner()) = None;
            Ok(Value::Null)
        }
        "place" => change(&|e| {
            e.chapter = v["chapter"].as_u64().unwrap_or(0) as u32;
            e.offset = v["offset"].as_u64().unwrap_or(0) as u32;
            e.progress = (v["progress"].as_f64().unwrap_or(0.0) as f32).clamp(0.0, 1.0);
            e.finished |= v["end"] == true;
        }),
        "finished" => change(&|e| {
            e.finished = v["on"] == true;
            if !e.finished && e.progress > 0.98 {
                (e.progress, e.chapter, e.offset) = (0.0, 0, 0);
            }
        }),
        "remove" => change(&|e| e.hidden = true),
        "restore" => change(&|e| e.hidden = false),
        "tag" => {
            let ids: Vec<_> = v["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            lib.tag(&ids, v["tag"].as_str().unwrap_or(""), v["on"] == true).map(|_| Value::Null)
        }
        "retag" => {
            lib.retag(v["from"].as_str().unwrap_or(""), v["to"].as_str().unwrap_or("")).map(|_| Value::Null)
        }
        "drop-folder" => {
            lib.change(|l| l.folders.retain(|f| f.to_str() != v["folder"].as_str())).map(|_| Value::Null)
        }
        #[cfg(windows)]
        "show" => {
            let e = lib.find(id).filter(|e| e.path.is_file()).ok_or("The file isn't there any more.")?;
            settings::show_in_folder(&e.path);
            Ok(Value::Null)
        }
        #[cfg(windows)]
        "convert" => {
            let ids = v["ids"].as_array().into_iter().flatten().filter_map(Value::as_str);
            let files: Vec<_> = ids.filter_map(|i| lib.find(i)).map(|e| e.path.clone()).filter(|p| p.is_file()).collect();
            if files.is_empty() {
                return Err("The file isn't there any more.".into());
            }
            s.wish(Wish::Convert(files));
            Ok(Value::Null)
        }
        #[cfg(windows)]
        "kindle" => {
            let e = lib.find(id).ok_or("This book isn't on the shelf any more.")?;
            let to = super::kindle::find().into_iter().next().ok_or("No Kindle found. Plug it in with its USB cable and unlock it. The newest ones (from 2024) don't let PCs copy books like this.")?;
            super::kindle::send(&e.path, &to).map(|_| Value::Null)
        }
        "marks" if id != "reader" => lib.set_notes(id, &v["base"], &v["marks"]),
        "settings" => lib.notes("reader"),
        "set-settings" => lib.set_notes("reader", &v["base"], &v["settings"]),
        "link" => {
            let url = v["url"].as_str().unwrap_or("");
            if !(url.starts_with("https://") || url.starts_with("http://")) || url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"') {
                return Err("Shorui doesn't open this kind of link.".into());
            }
            #[cfg(windows)]
            settings::open_url(url);
            #[cfg(target_os = "android")]
            s.wish(Wish::Link(url.into()));
            Ok(Value::Null)
        }
        #[cfg(target_os = "android")]
        "loose" => {
            s.loose.store(true, Relaxed);
            Ok(Value::Null)
        }
        // Android's page has no other way to talk to its window.
        #[cfg(target_os = "android")]
        "tell" => {
            s.wish(wanted(v).ok_or("?")?);
            Ok(Value::Null)
        }
        _ => Err("?".into()),
    }
}
