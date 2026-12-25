//! What the page talks to, the same on Windows and Android: the books' files, the shelf, your marks.

use crate::words::{self, fill, key, tr};
use std::{
    borrow::Cow,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Relaxed, SeqCst},
        },
    },
};

use serde_json::{Value, json};

use super::{
    book::{self, Book},
    edit::{self, Edits},
    files,
    library::{self, Library},
    pdf::Pdf,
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
    /// Save this file of ours (or print it) under this name. `of` is the book it was made from.
    SaveFile {
        file: PathBuf,
        #[cfg(windows)]
        of: PathBuf,
        name: String,
        print: bool,
    },
    /// Ask for a PDF and put it in before this page of the open one.
    Insert(u32),
    /// Open this PDF in a tab.
    #[cfg(windows)]
    Tab(PathBuf),
    /// Reading aloud (app/aloud_bar.rs).
    #[cfg(windows)]
    Aloud(Value),
    /// Tell the page something.
    Event(Value),
    Ready,
    /// The page's process ended.
    Broken,
}

pub struct Shared {
    pub library: Library,
    /// The book being read.
    open: Mutex<Option<(String, Arc<Book>, Arc<Edits>)>>,
    /// The PDF being read.
    pdf: Mutex<Option<Arc<Pdf>>>,
    /// Counts what was asked to open: a slow PDF doesn't take the place of a newer choice.
    asked: AtomicU64,
    /// Files of books being unpacked. A page can ask for hundreds at once.
    unpacking: (Mutex<usize>, Condvar),
    tell: Arc<dyn Fn(Wish) + Send + Sync>,
    /// For old browsers on Android, see `LOCK` in ui/lib.js.
    loose: AtomicBool,
}

impl Shared {
    /// `tell` gets what the page and the book threads want from the window.
    pub fn new(dir: PathBuf, tell: impl Fn(Wish) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { library: Library::new(dir), open: Mutex::new(None), pdf: Mutex::new(None), asked: AtomicU64::new(0), unpacking: Default::default(), tell: Arc::new(tell), loose: AtomicBool::new(false) })
    }

    pub fn wish(&self, w: Wish) {
        (self.tell)(w);
    }

    /// From here on, Shorui speaks the language chosen in the page's settings. On a phone only: Windows has it in
    /// Shorui's own.
    #[cfg(target_os = "android")]
    pub fn speak(&self) {
        let settings = self.library.notes("reader").unwrap_or_default();
        words::speak(settings["lang"].as_str().and_then(words::Lang::from_tag));
    }

    fn pdf(&self, id: &str) -> Result<Arc<Pdf>, String> {
        self.pdf.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|p| p.id == id).ok_or(tr("This PDF isn't open any more.").into())
    }

    /// What was done to the open PDF goes into its copy now. Waits for one that is already on the way.
    pub fn keep(&self) -> Result<(), String> {
        let pdf = self.pdf.lock().unwrap_or_else(|e| e.into_inner()).clone();
        pdf.map_or(Ok(()), |p| p.keep())
    }

    /// Puts another PDF in the place of the open one, or none. What was done to that one is kept
    /// first. If that fails it stays open, unless it was said that it may go (`anyway`).
    fn set_pdf(&self, new: Option<Arc<Pdf>>, anyway: bool) -> Result<(), String> {
        loop {
            let old = self.pdf.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let kept = old.as_ref().map_or(Ok(()), |p| p.keep());
            if !anyway {
                kept?;
            }
            let mut pdf = self.pdf.lock().unwrap_or_else(|e| e.into_inner());
            // Something can have been done to it while it was being written.
            let same = pdf.as_ref().map(Arc::as_ptr) == old.as_ref().map(Arc::as_ptr);
            if same && (anyway || !old.is_some_and(|p| p.unkept())) {
                *pdf = new;
                return Ok(());
            }
        }
    }

    /// Puts a PDF into the one that is open, before page `at`.
    pub fn insert(&self, file: &std::path::Path, at: u32) {
        let pdf = self.pdf.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(pdf) = pdf else {
            // On a phone Shorui may have been ended meanwhile.
            return self.wish(Wish::Event(json!({"type": "say", "text": tr("Nothing was inserted, because the PDF isn't open any more.")})));
        };
        self.wish(Wish::Event(match pdf.insert(file, at) {
            Ok(v) => json!({"type": "pdf", "id": pdf.id, "at": at, "now": v}),
            Err(e) => json!({"type": "say", "text": e}),
        }));
    }

    /// A file that is to leave Shorui, written by `make`. The last one isn't needed any more, but one
    /// of another window may still wait for its place. `make` says how its name ends. `of` is the book
    /// it is made from.
    #[cfg_attr(not(windows), allow(unused_variables))]
    fn hand_out(&self, name: &str, of: &std::path::Path, print: bool, make: impl FnOnce(&std::path::Path) -> Result<&'static str, String>) -> Result<(), String> {
        let dir = self.library.out();
        std::fs::create_dir_all(&dir).inspect_err(shorui_problems::not_saved).map_err(|e| e.to_string())?;
        for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a.as_secs() > 86_400) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        let file = self.out_file();
        let _ = std::fs::remove_file(&file);
        let ending = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make(&file))).unwrap_or(Err(tr(book::DAMAGED).into())).inspect_err(no_copy)?;
        self.wish(Wish::SaveFile {
            file,
            #[cfg(windows)]
            of: of.into(),
            name: format!("{name}.{ending}"),
            print,
        });
        Ok(())
    }

    /// Where a file on its way out of this Shorui is.
    fn out_file(&self) -> PathBuf {
        self.library.out().join(format!("out-{}", std::process::id()))
    }

    /// Copies a book to the Kindle at `to`, with what was changed on the shelf. Only what was done to the
    /// pages of a comic can't go along: then the answer has `plain`.
    #[cfg(windows)]
    fn send(&self, e: &library::Entry, to: &std::path::Path) -> Result<Value, String> {
        let name = super::kindle::file_name(&e.title, &e.author);
        // Others with the same name, that came to the shelf before this one.
        let before = self.library.shelf().books.iter().take_while(|b| b.id != e.id).filter(|b| super::kindle::file_name(&b.title, &b.author) == name).count();
        let name = if before == 0 { name } else { format!("{name} ({})", before + 1) };
        let comic = matches!(e.format.as_str(), "cbz" | "cbr" | "cb7");
        let edits = self.library.edited(&e.id, "json").filter(|f| !comic && edit::changed(f));
        let lay: &dyn Fn(&mut Book) -> Result<(), String> = &|b| edits.clone().map_or(Ok(()), |f| Edits::lay(f, b).map(|_| ()));
        let pdf = self.library.edited(&e.id, "pdf").filter(|f| f.is_file());
        super::kindle::send(pdf.as_deref().unwrap_or(&e.path), &name, to, edits.is_some().then_some(lay))?;
        Ok(json!({"plain": comic && self.library.is_changed(e)}))
    }

    fn book(&self, id: &str) -> Result<(Arc<Book>, Arc<Edits>), String> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((o, b, e)) = &*open {
            if o == id {
                return Ok((b.clone(), e.clone()));
            }
        }
        let e = self.library.find(id).ok_or(tr("This book isn't on the shelf any more."))?;
        let mut b = std::panic::catch_unwind(|| book::open(&e.path)).unwrap_or(Err(tr(book::DAMAGED).into())).inspect_err(|why| library::unopened(&e.path, why))?;
        let edits = Edits::lay(self.library.edited(id, "json").ok_or("?")?, &mut b)?;
        let b = Arc::new(b);
        *open = Some((id.to_string(), b.clone(), edits.clone()));
        Ok((b, edits))
    }

    /// Unpacks a file of a book, with no more than a few at the same time.
    fn in_turn<T>(&self, unpack: impl FnOnce() -> Option<T>) -> Option<T> {
        let (count, free) = &self.unpacking;
        let mut n = free.wait_while(count.lock().unwrap_or_else(|e| e.into_inner()), |n| *n >= 4).unwrap_or_else(|e| e.into_inner());
        *n += 1;
        drop(n);
        let f = std::panic::catch_unwind(std::panic::AssertUnwindSafe(unpack)).ok().flatten();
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
        let before = self.library.shelf().books;
        let (added, bad) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.add_some(files, true))).unwrap_or_else(|_| {
            shorui_problems::unreadable();
            (Vec::new(), vec![tr(book::DAMAGED).into()])
        });
        self.wish(Wish::Event(json!({"type": "shelf", "bad": bad})));
        // A file with other contents than the one that was changed on the shelf.
        let two = |e: &&library::Entry| !before.iter().any(|b| b.id == e.id) && before.iter().any(|b| b.path == e.path && !b.hidden && self.library.is_changed(b));
        if let Some(e) = added.iter().find(two) {
            self.wish(Wish::Event(json!({"type": "say", "text": fill("\"{title}\" isn't the file you changed on the shelf any more. The one with your changes stays beside the new one.", &[("title", &e.title)])})));
        }
        if let Some(b) = added.last().filter(|_| read) {
            self.wish(Wish::Event(json!({"type": "read", "id": b.id})));
        }
    }

    /// Adds a folder, which is looked through again whenever the shelf opens.
    pub fn add_folder(&self, folder: PathBuf) {
        let kept = self.library.change(|l| {
            if !l.folders.contains(&folder) {
                l.folders.push(folder.clone());
                l.with_pdfs.push(folder.clone());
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

/// A copy couldn't be made: for the problem log, in the same words whatever is copied and why. Only
/// some kinds of files could give a number.
fn no_copy(why: &String) {
    if !words::is(why, book::GONE) {
        shorui_problems::not_saved(&std::io::Error::other("no number"));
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
        "insert" => Wish::Insert(v["at"].as_u64()? as u32),
        "notes" => Wish::SaveNotes(s("name"), s("text")),
        #[cfg(windows)]
        "aloud" => Wish::Aloud(v.clone()),
        // Something broke in the page (`trouble` in ui/lib.js). Only where, for the problem log.
        "trouble" => {
            let n = |k: &str, most: u64| v[k].as_u64().filter(|n| *n <= most).unwrap_or(0) as u32;
            shorui_problems::page_problem(n("line", 99_999), n("column", 9_999_999));
            return None;
        }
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

const NO_KINDLE: &str = key("No Kindle found. Plug it in with its USB cable and unlock it. The newest ones (from 2024) don't let PCs copy books like this.");

pub fn fail(why: &str) -> Answer {
    // The page does something else about these. It can't know them by their words, which are in any language.
    let kindle = [NO_KINDLE, super::kindle::FULL, super::kindle::UNPLUGGED].iter().any(|k| words::is(why, k));
    let code = if why == "password" { "password" } else if kindle { "kindle" } else { "" };
    answer(400, "application/json", BOOK_RULES, json!({"error": why, "code": code}).to_string().into_bytes())
}

fn gone() -> Answer {
    answer(404, "text/plain", BOOK_RULES, Vec::new())
}

pub fn serve(s: &Shared, req: &Ask) -> Answer {
    let Some((kind, rest)) = req.path.trim_start_matches('/').split_once('/') else { return gone() };
    match kind {
        "app" if rest == "index.html" => {
            #[cfg(target_os = "android")]
            let html = {
                s.speak();
                include_str!("../../android/web/index.html")
            };
            #[cfg(windows)]
            let html = include_str!("../../ui/index.html");
            answer(200, "text/html; charset=utf-8", APP_RULES, words::page(html, words::lang()).into_bytes())
        }
        "app" => {
            let (mime, bytes): (_, &'static [u8]) = match rest {
                // One script, made for old browsers (android/web/build.mjs).
                #[cfg(target_os = "android")]
                "app.js" => ("text/javascript; charset=utf-8", include_bytes!("../../android/web/dist/app.js")),
                #[cfg(target_os = "android")]
                "app.css" => ("text/css; charset=utf-8", include_bytes!("../../android/web/dist/app.css")),
                #[cfg(windows)]
                "style.css" => ("text/css; charset=utf-8", include_bytes!("../../ui/style.css")),
                #[cfg(windows)]
                "main.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/main.js")),
                #[cfg(windows)]
                "shelf.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/shelf.js")),
                #[cfg(windows)]
                "reader.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/reader.js")),
                #[cfg(windows)]
                "pdf.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/pdf.js")),
                #[cfg(windows)]
                "aloud.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/aloud.js")),
                #[cfg(windows)]
                "lookup.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/lookup.js")),
                #[cfg(windows)]
                "write.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/write.js")),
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
        // A page of the open PDF, as a picture. The query only tells one state of it from another.
        "page" => {
            let Some((id, what)) = rest.split_once('/') else { return gone() };
            match s.pdf(id).ok().and_then(|p| p.picture(what, req.query.is_some_and(|q| q.contains("night")))) {
                Some(b) => answer(200, "image/jpeg", BOOK_RULES, b),
                None => gone(),
            }
        }
        // A page of the open comic, small. The number is its place in the file.
        "thumb" => {
            let small = || {
                let (id, n) = rest.split_once('/')?;
                let (b, _) = s.book(id).ok()?;
                let c = b.spine.get(n.parse::<usize>().ok()?).filter(|_| b.kind == book::Kind::Images)?;
                s.in_turn(|| library::shrink(&b.source.get(&c.href)?.bytes))
            };
            match small() {
                Some(b) => answer(200, "image/jpeg", BOOK_RULES, b),
                None => gone(),
            }
        }
        "book" => {
            let Some((id, href)) = rest.split_once('/') else { return gone() };
            let Some(f) = s.book(id).ok().and_then(|(b, _)| s.in_turn(|| b.source.get(&book::unquote(href)))) else { return gone() };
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
                harmless(&mut bytes, b"http-equiv");
            }
            #[cfg(target_os = "android")]
            if mime.contains("html") || mime.contains("svg") {
                no_lookups(&mut bytes);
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

/// Changes the first letter of a word wherever it is, so that it means nothing.
fn harmless(bytes: &mut [u8], word: &[u8]) {
    for i in 0..(bytes.len() + 1).saturating_sub(word.len()) {
        if bytes[i] | 32 == word[0] && bytes[i..i + word.len()].eq_ignore_ascii_case(word) {
            bytes[i] = b'x';
        }
    }
}

/// A page can ask for the name of a server to be looked up in advance. The rules it is sent with don't
/// cover that. On Windows no name is ever looked up (see mod.rs).
#[cfg(any(test, target_os = "android"))]
fn no_lookups(bytes: &mut [u8]) {
    for word in [&b"dns-prefetch"[..], b"preconnect"] {
        harmless(bytes, word);
        // The same in UTF-16.
        let wide: Vec<u8> = word.iter().flat_map(|b| [*b, 0]).collect();
        harmless(bytes, &wide[..wide.len() - 1]);
    }
    // Nor with some of its letters written as "&#99;".
    let mut i = 0;
    while i + 4 < bytes.len() {
        i += 1;
        if !bytes[i - 1].is_ascii_whitespace() || !bytes[i..i + 3].eq_ignore_ascii_case(b"rel") {
            continue;
        }
        let is = |b: &u8| !b.is_ascii_whitespace();
        let Some(k) = bytes[i + 3..].iter().position(is).map(|k| i + 3 + k).filter(|k| bytes[*k] == b'=') else { continue };
        let Some(k) = bytes[k + 1..].iter().position(is).map(|n| k + 1 + n) else { break };
        let quote = bytes[k];
        let quoted = matches!(quote, b'"' | b'\'');
        for b in bytes[k + quoted as usize..].iter_mut().take_while(|b| if quoted { **b != quote } else { !b.is_ascii_whitespace() && **b != b'>' }) {
            if *b == b'&' {
                *b = b'x';
            }
        }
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
            let (l, comparison) = lib.compare();
            let books: Vec<_> = l.books.into_iter().filter(|b| !b.hidden).collect();
            Ok(json!({"books": books, "folders": l.folders, "with_pdfs": l.with_pdfs, "comparison": comparison}))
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
            let turn = s.asked.fetch_add(1, SeqCst) + 1;
            let marks = lib.notes(id)?;
            let e = lib.find(id).ok_or(tr("This book isn't on the shelf any more."))?;
            if e.format == "pdf" {
                let edited = lib.edited(id, "pdf").ok_or("?")?;
                if !files::exists(&e.path) && !edited.is_file() {
                    return Err(tr(book::GONE).into());
                }
                // It may be the same one again: what was just done to it goes into its copy first. The
                // one on screen stays open until this one is.
                if v["alone"] == true {
                    // Nothing is on screen (the page was started again), so nothing can stay there.
                    s.set_pdf(None, true)?;
                }
                s.keep()?;
                let file = if edited.is_file() { edited.clone() } else { e.path.clone() };
                let tell = s.tell.clone();
                let say = move |text: String| tell(Wish::Event(json!({"type": "say", "text": text})));
                let (p, now) = Pdf::open(id, &e.path, edited, v["password"].as_str(), say).inspect_err(|why| library::unopened(&file, why))?;
                if s.asked.load(SeqCst) != turn {
                    return Err(tr("Something else was opened meanwhile.").into());
                }
                s.set_pdf(Some(p), false)?;
                change(&|e| e.opened = settings::now())?;
                return Ok(json!({"entry": e, "kind": book::Kind::Pdf, "spine": now["spine"], "toc": now["toc"], "rtl": false, "vertical": false, "pdf": now, "marks": marks}));
            }
            let (b, edits) = s.book(id)?;
            s.set_pdf(None, false)?;
            change(&|e| e.opened = settings::now())?;
            Ok(json!({
                "entry": e, "kind": b.kind, "spine": b.spine, "toc": b.toc, "rtl": b.rtl, "vertical": b.vertical,
                "marks": marks, "edits": edits.now(&b),
            }))
        }
        "edit" => {
            let (b, edits) = s.book(id)?;
            edits.ask(&b, v)
        }
        // A page of a comic with your text on it, in pieces.
        "drawn" => {
            let dir = lib.drawn();
            if v["fresh"] == true {
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).inspect_err(shorui_problems::not_saved).map_err(|e| e.to_string())?;
            }
            let part = super::text::base64(v["data"].as_str().unwrap_or("")).ok_or("?")?;
            let file = dir.join(v["n"].as_u64().ok_or("?")?.to_string());
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file).inspect_err(shorui_problems::not_saved).map_err(|e| e.to_string())?;
            std::io::Write::write_all(&mut f, &part).inspect_err(shorui_problems::not_saved).map_err(|e| fill("There is no room for the copy: {why}", &[("why", &e)]))?;
            Ok(Value::Null)
        }
        "book-copy" => {
            let e = lib.find(id).ok_or(tr(book::GONE))?;
            let (b, edits) = s.book(id)?;
            let done = s.hand_out(&e.title, &e.path, false, |to| edits.save(&b, &e.path, &e.format, &lib.drawn(), to));
            let _ = std::fs::remove_dir_all(lib.drawn());
            done.map(|_| Value::Null)
        }
        "book-forget" => s.book(id)?.1.forget().map(|_| Value::Null),
        "close" => {
            s.asked.fetch_add(1, SeqCst);
            s.set_pdf(None, v["anyway"] == true)?;
            *s.open.lock().unwrap_or_else(|e| e.into_inner()) = None;
            Ok(Value::Null)
        }
        "pdf-text" | "pdf-find" | "pdf-edit" | "pdf-undo" | "pdf-redo" | "pdf-keep" | "pdf-cropped" => s.pdf(id)?.ask(what, v),
        "pdf-copy" => {
            let (name, of) = lib.find(id).map(|e| (e.title, e.path)).unwrap_or_default();
            let name = if v["pages"].is_array() { fill("{name} (pages)||name for a file with some pages of a PDF", &[("name", &name)]) } else { name };
            let bytes = s.pdf(id)?.copy(v).inspect_err(no_copy)?;
            let make = |to: &std::path::Path| std::fs::write(to, &bytes).map(|_| "pdf").map_err(|e| fill("There is no room for the copy: {why}", &[("why", &e)]));
            s.hand_out(&name, &of, v["print"] == true, make).map(|_| Value::Null)
        }
        // Back to the file as it was.
        "forget" => s.pdf(id)?.forget().map(|_| Value::Null),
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
        "remove" => change(&|e| (e.hidden, e.removed) = (true, settings::now())),
        "restore" => change(&|e| (e.hidden, e.removed) = (false, 0)),
        "tag" => {
            let ids: Vec<_> = v["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            lib.tag(&ids, v["tag"].as_str().unwrap_or(""), v["on"] == true).map(|_| Value::Null)
        }
        "retag" => {
            lib.retag(v["from"].as_str().unwrap_or(""), v["to"].as_str().unwrap_or("")).map(|_| Value::Null)
        }
        "drop-folder" => {
            let other = |f: &PathBuf| f.to_str() != v["folder"].as_str();
            lib.change(|l| { l.folders.retain(other); l.with_pdfs.retain(other); }).map(|_| Value::Null)
        }
        #[cfg(windows)]
        "tab" => {
            let e = lib.find(id).ok_or(tr(book::GONE))?;
            if v["anyway"] != true && lib.is_changed(&e) {
                return Ok(json!({"changed": true}));
            }
            s.wish(Wish::Tab(e.path));
            Ok(Value::Null)
        }
        "folder-pdfs" => lib.change(|l| {
            let folder = l.folders.iter().find(|f| f.to_str() == v["folder"].as_str()).cloned();
            l.with_pdfs.retain(|f| Some(f) != folder.as_ref());
            l.with_pdfs.extend(folder.filter(|_| v["on"] == true));
        }).map(|_| Value::Null),
        #[cfg(windows)]
        "show" => {
            let e = lib.find(id).filter(|e| e.path.is_file()).ok_or(tr("The file isn't there any more."))?;
            settings::show_in_folder(&e.path);
            Ok(Value::Null)
        }
        #[cfg(windows)]
        "convert" => {
            let ids = v["ids"].as_array().into_iter().flatten().filter_map(Value::as_str);
            let books: Vec<_> = ids.filter_map(|i| lib.find(i)).filter(|e| e.path.is_file()).collect();
            if books.is_empty() {
                return Err(tr("The file isn't there any more.").into());
            }
            if v["anyway"] != true && books.iter().any(|e| lib.is_changed(e)) {
                return Ok(json!({"changed": true}));
            }
            s.wish(Wish::Convert(books.into_iter().map(|e| e.path).collect()));
            Ok(Value::Null)
        }
        #[cfg(windows)]
        "kindle" => {
            let e = lib.find(id).ok_or(tr("This book isn't on the shelf any more."))?;
            // It would get the words that were just marked or cut.
            if crate::unsaved::held(&e.path) {
                return Err(tr(crate::unsaved::WHY).into());
            }
            let to = super::kindle::find().into_iter().next().ok_or(tr(NO_KINDLE))?;
            s.send(&e, &to).inspect_err(no_copy)
        }
        "marks" if id != "reader" => lib.set_notes(id, &v["base"], &v["marks"]),
        "settings" => lib.notes("reader"),
        "set-settings" => {
            let kept = lib.set_notes("reader", &v["base"], &v["settings"]);
            #[cfg(target_os = "android")]
            s.speak();
            kept
        }
        "link" => {
            let url = v["url"].as_str().unwrap_or("");
            if !(url.starts_with("https://") || url.starts_with("http://")) || url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"') {
                return Err(tr("Shorui doesn't open this kind of link.").into());
            }
            #[cfg(windows)]
            settings::open_url(url);
            #[cfg(target_os = "android")]
            s.wish(Wish::Link(url.into()));
            Ok(Value::Null)
        }
        #[cfg(windows)]
        "lookup" => Ok(match crate::dictionary::wanted(v["text"].as_str().unwrap_or("").chars().take(200)) {
            Some(text) => crate::dictionary::shelf().answer(&text),
            None => json!({"word": "", "entries": []}),
        }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trouble_is_no_wish() {
        for t in [r#"{"do":"trouble"}"#, r#"{"do":"trouble","line":20105,"column":3}"#, r#"{"do":"trouble","line":"a.epub","column":-1}"#] {
            assert!(wish(t).is_none());
        }
        assert!(wish(r#"{"do":"ready"}"#).is_some());
    }

    #[test]
    fn pages_look_up_no_names() {
        let page = |t: &str| {
            let mut b = t.as_bytes().to_vec();
            no_lookups(&mut b);
            String::from_utf8(b).unwrap()
        };
        assert_eq!(page("<link rel='DNS-Prefetch' href='//a.b'><link rel=preconnect>"), "<link rel='xNS-Prefetch' href='//a.b'><link rel=xreconnect>");
        assert_eq!(page("<link href=\"a?b&amp;c\" rel = \"pre&#99;onnect\"/>"), "<link href=\"a?b&amp;c\" rel = \"prex#99;onnect\"/>");
        assert_eq!(page("<meta http-equiv=\"x-dns-prefetch-control\" content=on>"), "<meta http-equiv=\"x-xns-prefetch-control\" content=on>");
        for same in ["<link rel=\"stylesheet\" href=\"a&amp;b\"/>", "<p>rel = &amp;</p>", "", "rel", " rel=", "\nrel=\""] {
            assert_eq!(page(same).replace("rel = x", "rel = &"), same);
        }
        let mut wide: Vec<u8> = "<link rel=preconnect>".encode_utf16().flat_map(u16::to_le_bytes).collect();
        no_lookups(&mut wide);
        assert!(String::from_utf16_lossy(&wide.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()).contains("xreconnect"));
    }

    /// A selected word gets its answer from the dictionary's folder, which has none in a test. Other text gets none.
    #[test]
    fn a_word_is_looked_up() {
        let s = Shared::new(crate::testing::folder().join("words"), |_| ());
        let ask = |text: &str| {
            let body = json!({ "text": text }).to_string();
            let a = serve(&s, &Ask { path: "/api/lookup", query: None, api: Some(body.as_bytes()) });
            (a.code, serde_json::from_slice::<Value>(&a.bytes).unwrap())
        };
        assert_eq!(ask("word"), (200, json!({"word": "", "entries": []})));
        assert_eq!(ask("食べた"), (200, json!({"why": tr("The Japanese dictionary isn't downloaded yet. You can get it in Settings.")})));
    }

    /// The page knows these by a code, in whatever language they are said.
    #[test]
    fn the_page_gets_its_words_and_codes() {
        let code = |why: &str| {
            let v: Value = serde_json::from_slice(&fail(why).bytes).unwrap();
            assert_eq!(v["error"], why);
            v["code"].as_str().unwrap().to_string()
        };
        for l in [words::Lang::En, words::Lang::De, words::Lang::Ja] {
            words::set(l);
            assert_eq!([code("password"), code(tr(NO_KINDLE)), code(tr("This book is too large for a Kindle."))], ["password", "kindle", ""]);
        }
        let (s, dir, ..) = shelf("words", &[]);
        let page = serve(&s, &Ask { path: "/app/index.html", query: None, api: None });
        let html = String::from_utf8(page.bytes.into_owned()).unwrap();
        // Before the scripts, which read them at once.
        assert!(html.contains("<html lang=\"ja\"") && html.find("id=\"words\"").unwrap() < html.find("src=\"main.js\"").unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A shelf in a new folder, with these files on it. Gives their ids, too.
    fn shelf(name: &str, files: &[(&str, Vec<u8>)]) -> (Arc<Shared>, PathBuf, Vec<String>, std::sync::mpsc::Receiver<Wish>) {
        let dir = std::env::temp_dir().join(format!("shorui-serve-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        let s = Shared::new(dir.join("books"), move |w| drop(tell.send(w)));
        let paths: Vec<_> = files.iter().map(|(n, b)| {
            std::fs::write(dir.join(n), b).unwrap();
            dir.join(n)
        }).collect();
        let ids = s.library.add_all(&paths, true, 1).into_iter().map(|e| e.unwrap().id).collect();
        (s, dir, ids, told)
    }

    /// Two windows make a copy each: the second one doesn't take away the first one's.
    #[test]
    fn copies_on_their_way_out_stay() {
        let (s, dir, ..) = shelf("out", &[]);
        let other = s.library.out().join("out-0");
        std::fs::create_dir_all(s.library.out()).unwrap();
        std::fs::write(&other, "of the other window").unwrap();
        let old = s.library.out().join("out");
        std::fs::write(&old, "from last week").unwrap();
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 86_400)).unwrap();
        s.hand_out("a", &dir, false, |to| std::fs::write(to, "mine").map(|_| "txt").map_err(|e| e.to_string())).unwrap();
        assert!(std::fs::read(&other).unwrap() == b"of the other window" && !old.exists());
        assert_eq!(std::fs::read(s.out_file()).unwrap(), b"mine");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Two books with one title stay two on a Kindle, and what was changed on the shelf goes along.
    #[test]
    #[cfg(windows)]
    fn a_kindle_gets_every_book_as_it_is_now() {
        let fb2 = |text: &str| format!("<FictionBook><description><title-info><author><nickname>Mara</nickname></author><book-title>Ships</book-title></title-info></description><body><section><p>{text}</p></section></body></FictionBook>").into_bytes();
        let (s, dir, ids, _told) = shelf("kindle", &[("a.fb2", fb2("First edition")), ("b.fb2", fb2("Second edition"))]);
        let words = |n: &str| {
            let b = book::open(&dir.join("kindle/documents/Shorui").join(n)).unwrap();
            b.spine.iter().map(|c| String::from_utf8(b.source.get(&c.href).unwrap().bytes).unwrap()).collect::<String>()
        };
        let send = |id: &str| s.send(&s.library.find(id).unwrap(), &dir.join("kindle")).unwrap();
        ids.iter().for_each(|i| assert_eq!(send(i)["plain"], false));
        assert!(words("Ships - Mara.mobi").contains("First edition") && words("Ships - Mara (2).mobi").contains("Second edition"));
        let ask = |v: Value| api(&s, "edit", &v).unwrap();
        ask(json!({"id": ids[1], "do": "text", "href": "0.xhtml", "tag": "p", "n": 0, "old": "Second edition", "how": "", "new": "Corrected"}));
        send(&ids[1]);
        assert!(words("Ships - Mara.mobi").contains("First edition") && words("Ships - Mara (2).mobi").contains("Corrected"));
        // The converter takes the file itself, and that is asked first.
        assert_eq!(api(&s, "convert", &json!({"ids": ids})).unwrap()["changed"], true);
        assert_eq!(api(&s, "convert", &json!({"ids": [&ids[0]]})).unwrap(), Value::Null);
        assert_eq!(api(&s, "convert", &json!({"ids": ids, "anyway": true})).unwrap(), Value::Null);
        // One that is open in a tab with something not saved yet stays here, whether a Kindle is there or not.
        let mut signs = crate::unsaved::Signs::default();
        signs.set([s.library.find(&ids[0]).unwrap().path.as_path()].into_iter());
        assert_eq!(api(&s, "kindle", &json!({"id": ids[0]})).unwrap_err(), tr(crate::unsaved::WHY));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// PDFium can only be used by one thread, and other tests here use it, so these have a program of
    /// their own: this one again, with nothing but them.
    #[test]
    #[cfg(windows)]
    fn pdfs_on_the_shelf() {
        let me = std::env::current_exe().unwrap();
        let engine = me.with_file_name("pdfium.dll");
        if !engine.exists() {
            std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/pdfium/pdfium.dll"), engine).unwrap();
        }
        let own = std::env::temp_dir().join(format!("shorui-serve-own-{}", std::process::id()));
        std::fs::create_dir_all(&own).unwrap();
        let out = std::process::Command::new(me).args(["books::serve::tests::pdf::", "--ignored", "--test-threads=1"]).env("SHORUI_CONFIG_DIR", &own).output().unwrap();
        let _ = std::fs::remove_dir_all(own);
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && !said.contains("running 0 tests"), "{said}{}", String::from_utf8_lossy(&out.stderr));
    }

    /// See [`pdfs_on_the_shelf`].
    #[cfg(windows)]
    mod pdf {
        use super::*;
        use std::{sync::Once, time::Duration};

        /// A PDF with this many empty pages, each a little larger than the one before.
        fn made(pages: usize) -> Vec<u8> {
            static ENGINE: Once = Once::new();
            ENGINE.call_once(|| drop(crate::render::spawn(Default::default(), Default::default(), crate::ocr::Kind::Windows).1));
            let kids: String = (0..pages).map(|k| format!("{} 0 R ", 3 + k)).collect();
            let mut parts = vec!["<</Type/Catalog/Pages 2 0 R>>".to_string(), format!("<</Type/Pages/Kids[{kids}]/Count {pages}>>")];
            parts.extend((0..pages).map(|k| format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {} 600]>>", 400 + k)));
            let (mut out, mut at) = ("%PDF-1.4\n".to_string(), Vec::new());
            for (k, p) in parts.iter().enumerate() {
                at.push(out.len());
                out += &format!("{} 0 obj{p}endobj\n", k + 1);
            }
            let start = out.len();
            out += &format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1);
            at.iter().for_each(|a| out += &format!("{a:010} 00000 n \n"));
            out += &format!("trailer<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF", at.len() + 1);
            out.into_bytes()
        }

        fn open(s: &Shared, id: &str) -> Result<Value, String> {
            api(s, "open", &json!({"id": id}))
        }
        fn delete(s: &Shared, id: &str, page: u32) {
            api(s, "pdf-edit", &json!({"id": id, "do": "delete", "pages": [page]})).unwrap();
        }
        fn pages(v: Value) -> usize {
            v["spine"].as_array().unwrap().len()
        }

        #[test]
        #[ignore = "see pdfs_on_the_shelf"]
        fn the_last_change_is_kept_at_the_end() {
            let (s, dir, ids, _told) = shelf("end", &[("a.pdf", made(3))]);
            open(&s, &ids[0]).unwrap();
            delete(&s, &ids[0], 0);
            let edited = s.library.edited(&ids[0], "pdf").unwrap();
            assert!(!edited.exists());
            // What the end of Shorui does, and that of Windows.
            assert!(crate::books::keep(&s).recv_timeout(Duration::from_secs(20)).is_err());
            assert!(edited.is_file());
            let (again, ..) = (Shared::new(dir.join("books"), |_| ()),);
            assert_eq!(pages(open(&again, &ids[0]).unwrap()), 2);
        }

        /// Hidden edges and empty pages, as the page asks for them.
        #[test]
        #[ignore = "see pdfs_on_the_shelf"]
        fn pages_are_cropped_and_put_in() {
            let (s, dir, ids, _told) = shelf("crop", &[("a.pdf", made(4))]);
            let first = open(&s, &ids[0]).unwrap();
            assert_eq!(first["pdf"]["seen"], 0);
            let ask = |what: &str, mut v: Value| {
                v["id"] = json!(ids[0]);
                api(&s, what, &v)
            };
            let edit = |v: Value| ask("pdf-edit", v);
            let hidden = || ask("pdf-cropped", json!({"pages": [0, 1, 2, 3, 4, 5, 900]})).unwrap();
            let sizes = |v: &Value| v["sizes"].as_array().unwrap().iter().map(|s| [s[0].as_f64().unwrap().round() as i32, s[1].as_f64().unwrap().round() as i32]).collect::<Vec<_>>();
            assert_eq!(hidden(), json!([]));

            let v = edit(json!({"do": "crop", "page": 1, "frame": [50, 60, 250, 360], "pages": [1, 2], "seen": 0})).unwrap();
            assert_eq!(sizes(&v), [[400, 600], [200, 300], [200, 300], [403, 600]]);
            assert!(v["undo"] == true && v["changed"] == true && v["said"].is_null() && v["seen"] == 1);
            assert_eq!(hidden(), json!([1, 2]));
            // Nothing is changed, and that is said.
            let v = edit(json!({"do": "crop", "page": 0, "frame": [0, 0, 400, 600], "pages": [0]})).unwrap();
            assert!(v["said"].as_str().is_some_and(|s| !s.is_empty()) && v["undo"].is_null() && v["sizes"].is_null());
            // Some pages stay as they are: that is said besides the note.
            let v = edit(json!({"do": "crop", "page": 0, "frame": [190, 10, 390, 590], "pages": [0, 1]})).unwrap();
            assert!(v["said"].as_str().is_some_and(|s| s.len() > v["note"].as_str().unwrap().len()) && sizes(&v)[..2] == [[200, 580], [200, 300]]);
            ask("pdf-undo", json!({})).unwrap();

            // An empty page as large as the cropped one, and a change that was meant for the pages before it.
            let v = edit(json!({"do": "blank", "page": 1, "after": false})).unwrap();
            assert_eq!(sizes(&v), [[400, 600], [200, 300], [200, 300], [200, 300], [403, 600]]);
            let seen = v["seen"].as_u64().unwrap();
            let v = edit(json!({"do": "uncrop", "pages": [1], "seen": seen - 1})).unwrap();
            assert_eq!(sizes(&v)[1..4], [[200, 300], [401, 600], [200, 300]]);
            assert_eq!(hidden(), json!([3]));
            // It is in the copy, and so when the PDF is opened again.
            ask("pdf-keep", json!({})).unwrap();
            let again = Shared::new(dir.join("books"), |_| ());
            let v = open(&again, &ids[0]).unwrap();
            assert_eq!((pages(v), api(&again, "pdf-cropped", &json!({"id": ids[0], "pages": [1, 2, 3]})).unwrap()), (5, json!([3])));

            // Pages that aren't there, and numbers that are none.
            for v in [json!({"do": "crop", "page": 0, "frame": [9, 9, 99, 99], "pages": [77]}), json!({"do": "crop", "page": 77, "frame": [9, 9, 99, 99], "pages": [0]}), json!({"do": "uncrop", "pages": [77]}), json!({"do": "blank", "page": 77}), json!({"do": "crop", "page": 0, "frame": [9, 9, null, 99], "pages": [0]})] {
                assert!(edit(v.clone()).is_err(), "{v}");
            }
            assert!(ask("pdf-cropped", json!({"pages": ["1"]})).is_err());
            for _ in 0..3 {
                ask("pdf-undo", json!({})).unwrap();
            }
            assert_eq!(hidden(), json!([]));
        }

        #[test]
        #[ignore = "see pdfs_on_the_shelf"]
        fn two_windows_change_one_pdf() {
            let (s, dir, ids, told) = shelf("two", &[("a.pdf", made(5))]);
            let other = Shared::new(dir.join("books"), |_| ());
            for w in [&s, &other] {
                open(w, &ids[0]).unwrap();
                delete(w, &ids[0], 0);
            }
            delete(&other, &ids[0], 0);
            api(&other, "close", &json!({})).unwrap();
            // This one is told, a few seconds later and when it leaves, and stays open.
            let said = std::iter::from_fn(|| told.recv_timeout(Duration::from_secs(8)).ok()).find_map(|w| if let Wish::Event(e) = w { e["text"].as_str().map(String::from) } else { None });
            assert!(said.unwrap().contains("another Shorui window"));
            assert!(api(&s, "close", &json!({})).unwrap_err().contains("another Shorui window"));
            assert!(s.pdf(&ids[0]).is_ok());
            // "Back to the original" is about what was done here.
            api(&s, "forget", &json!({"id": ids[0]})).unwrap();
            assert_eq!(pages(open(&s, &ids[0]).unwrap()), 3);
            delete(&s, &ids[0], 0);
            api(&s, "close", &json!({})).unwrap();
            assert_eq!(pages(open(&other, &ids[0]).unwrap()), 2);
        }

        #[test]
        #[ignore = "see pdfs_on_the_shelf"]
        fn a_pdf_that_cant_be_kept_stays_open() {
            let (s, dir, ids, _told) = shelf("full", &[("a.pdf", made(3)), ("b.pdf", made(4))]);
            open(&s, &ids[0]).unwrap();
            // A file where the folder for the copies would be.
            std::fs::write(dir.join("books/edited"), "").unwrap();
            delete(&s, &ids[0], 0);
            assert!(api(&s, "close", &json!({})).unwrap_err().contains("couldn't be saved"));
            assert!(open(&s, &ids[1]).is_err());
            assert!(s.pdf(&ids[0]).is_ok_and(|p| p.unkept()));
            // It works again.
            std::fs::remove_file(dir.join("books/edited")).unwrap();
            assert_eq!(pages(open(&s, &ids[1]).unwrap()), 4);
            assert_eq!(pages(open(&s, &ids[0]).unwrap()), 2);
            // Or the person lets it go.
            std::fs::rename(dir.join("books/edited"), dir.join("books/away")).unwrap();
            std::fs::write(dir.join("books/edited"), "").unwrap();
            delete(&s, &ids[0], 0);
            api(&s, "close", &json!({"anyway": true})).unwrap();
            assert!(s.pdf(&ids[0]).is_err());
        }

        #[test]
        #[ignore = "see pdfs_on_the_shelf"]
        fn opened_again_at_once_it_has_the_last_change() {
            let (s, _, ids, _told) = shelf("again", &[("a.pdf", made(3))]);
            open(&s, &ids[0]).unwrap();
            delete(&s, &ids[0], 0);
            let pdf = s.pdf(&ids[0]).unwrap();
            // Writing takes a while.
            let slow = pdf.hold();
            std::thread::scope(|t| {
                t.spawn(|| api(&s, "close", &json!({})));
                std::thread::sleep(Duration::from_millis(200));
                let again = t.spawn(|| open(&s, &ids[0]));
                std::thread::sleep(Duration::from_millis(200));
                drop(slow);
                assert_eq!(pages(again.join().unwrap().unwrap()), 2);
            });
        }

        #[test]
        #[ignore = "see pdfs_on_the_shelf"]
        fn another_pdf_in_the_same_place_starts_afresh() {
            let (s, dir, ids, told) = shelf("other", &[("manual.pdf", made(3))]);
            let file = dir.join("manual.pdf");
            let marks = json!({"bookmarks": [{"chapter": 1, "offset": 0}]});
            api(&s, "marks", &json!({"id": ids[0], "base": null, "marks": marks})).unwrap();
            // The same one with a page more, and then one that looks different.
            std::fs::write(&file, made(4)).unwrap();
            s.add(std::slice::from_ref(&file), false);
            let same = s.library.shelf().books;
            assert!(same.len() == 1 && same[0].id != ids[0] && s.library.notes(&same[0].id).unwrap() == marks);
            let other = String::from_utf8(made(3)).unwrap().replace("[0 0 400 600]", "[0 0 600 400]");
            std::fs::write(&file, &other).unwrap();
            s.add(std::slice::from_ref(&file), false);
            let now = s.library.shelf().books;
            assert!(now.len() == 1 && s.library.notes(&now[0].id).unwrap().is_null());
            // With changes on the shelf, both stay, and the person is told.
            open(&s, &now[0].id).unwrap();
            delete(&s, &now[0].id, 0);
            api(&s, "close", &json!({})).unwrap();
            while told.try_recv().is_ok() {}
            std::fs::write(&file, made(5)).unwrap();
            s.add(std::slice::from_ref(&file), false);
            assert_eq!(s.library.shelf().books.len(), 2);
            assert!(told.try_iter().any(|w| matches!(w, Wish::Event(e) if e["text"].as_str().is_some_and(|t| t.contains("stays beside")))));
            assert_eq!(pages(open(&s, &now[0].id).unwrap()), 2);
        }

        #[test]
        #[ignore = "see pdfs_on_the_shelf"]
        fn one_that_doesnt_open_leaves_the_other_alone() {
            let (s, dir, ids, _told) = shelf("bad", &[("a.pdf", made(3)), ("b.pdf", made(4))]);
            open(&s, &ids[0]).unwrap();
            std::fs::write(dir.join("b.pdf"), "damaged").unwrap();
            assert!(open(&s, &ids[1]).is_err());
            assert!(s.pdf(&ids[0]).unwrap().picture("0/1", false).is_some());
            // The converter and a tab take the file itself: that is asked first.
            delete(&s, &ids[0], 0);
            s.keep().unwrap();
            assert_eq!(api(&s, "tab", &json!({"id": ids[0]})).unwrap()["changed"], true);
            s.send(&s.library.find(&ids[0]).unwrap(), &dir.join("kindle")).unwrap();
            assert_eq!(std::fs::read(dir.join("kindle/documents/Shorui/Book a.pdf")).unwrap(), std::fs::read(s.library.edited(&ids[0], "pdf").unwrap()).unwrap());
        }
    }
}
