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
    edit::Edits,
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
    /// Files of books being unpacked. A page can ask for hundreds at once.
    unpacking: (Mutex<usize>, Condvar),
    tell: Box<dyn Fn(Wish) + Send + Sync>,
    /// For old browsers on Android, see `LOCK` in ui/lib.js.
    loose: AtomicBool,
}

impl Shared {
    /// `tell` gets what the page and the book threads want from the window.
    pub fn new(dir: PathBuf, tell: impl Fn(Wish) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { library: Library::new(dir), open: Mutex::new(None), pdf: Mutex::new(None), unpacking: Default::default(), tell: Box::new(tell), loose: AtomicBool::new(false) })
    }

    pub fn wish(&self, w: Wish) {
        (self.tell)(w);
    }

    fn pdf(&self, id: &str) -> Result<Arc<Pdf>, String> {
        self.pdf.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|p| p.id == id).ok_or("This PDF isn't open any more.".into())
    }

    /// Puts another PDF away, or none, with what was done to the last one kept.
    fn set_pdf(&self, new: Option<Arc<Pdf>>) {
        let old = std::mem::replace(&mut *self.pdf.lock().unwrap_or_else(|e| e.into_inner()), new);
        if let Some(Err(e)) = old.map(|p| p.keep()) {
            self.wish(Wish::Event(json!({"type": "say", "text": e})));
        }
    }

    /// Puts a PDF into the one that is open, before page `at`.
    pub fn insert(&self, file: &std::path::Path, at: u32) {
        let pdf = self.pdf.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(pdf) = pdf else { return };
        self.wish(Wish::Event(match pdf.insert(file, at) {
            Ok(v) => json!({"type": "pdf", "id": pdf.id, "now": v}),
            Err(e) => json!({"type": "say", "text": e}),
        }));
    }

    /// A file that is to leave Shorui, written by `make`. The last one isn't needed any more.
    /// `make` says how its name ends. `of` is the book it is made from.
    #[cfg_attr(not(windows), allow(unused_variables))]
    fn hand_out(&self, name: &str, of: &std::path::Path, print: bool, make: impl FnOnce(&std::path::Path) -> Result<&'static str, String>) -> Result<(), String> {
        let dir = self.library.out();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).inspect_err(shorui_problems::not_saved).map_err(|e| e.to_string())?;
        let file = dir.join("out");
        let ending = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make(&file))).unwrap_or(Err(book::DAMAGED.into())).inspect_err(no_copy)?;
        self.wish(Wish::SaveFile {
            file,
            #[cfg(windows)]
            of: of.into(),
            name: format!("{name}.{ending}"),
            print,
        });
        Ok(())
    }

    fn book(&self, id: &str) -> Result<(Arc<Book>, Arc<Edits>), String> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((o, b, e)) = &*open {
            if o == id {
                return Ok((b.clone(), e.clone()));
            }
        }
        let e = self.library.find(id).ok_or("This book isn't on the shelf any more.")?;
        let mut b = std::panic::catch_unwind(|| book::open(&e.path)).unwrap_or(Err(book::DAMAGED.into())).inspect_err(|why| library::unopened(&e.path, why))?;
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
        let (added, bad) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.add_some(files, true))).unwrap_or_else(|_| {
            shorui_problems::unreadable();
            (Vec::new(), vec![book::DAMAGED.into()])
        });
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
    if why != book::GONE {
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
                "pdf.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/pdf.js")),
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
            let marks = lib.notes(id)?;
            let e = lib.find(id).ok_or("This book isn't on the shelf any more.")?;
            if e.format == "pdf" {
                let edited = lib.edited(id, "pdf").ok_or("?")?;
                if !files::exists(&e.path) && !edited.is_file() {
                    return Err(book::GONE.into());
                }
                // The same one again: what was just done to it goes into its copy first.
                s.set_pdf(None);
                let file = if edited.is_file() { edited.clone() } else { e.path.clone() };
                let (p, now) = Pdf::open(id, &e.path, edited, v["password"].as_str()).inspect_err(|why| library::unopened(&file, why))?;
                s.set_pdf(Some(p));
                change(&|e| e.opened = settings::now())?;
                return Ok(json!({"entry": e, "kind": book::Kind::Pdf, "spine": now["spine"], "toc": now["toc"], "rtl": false, "vertical": false, "pdf": now, "marks": marks}));
            }
            let (b, edits) = s.book(id)?;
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
            std::io::Write::write_all(&mut f, &part).inspect_err(shorui_problems::not_saved).map_err(|e| format!("There is no room for the copy: {e}"))?;
            Ok(Value::Null)
        }
        "book-copy" => {
            let e = lib.find(id).ok_or(book::GONE)?;
            let (b, edits) = s.book(id)?;
            let done = s.hand_out(&e.title, &e.path, false, |to| edits.save(&b, &e.path, &e.format, &lib.drawn(), to));
            let _ = std::fs::remove_dir_all(lib.drawn());
            done.map(|_| Value::Null)
        }
        "book-forget" => s.book(id)?.1.forget().map(|_| Value::Null),
        "close" => {
            *s.open.lock().unwrap_or_else(|e| e.into_inner()) = None;
            s.set_pdf(None);
            Ok(Value::Null)
        }
        "pdf-text" | "pdf-find" | "pdf-edit" | "pdf-undo" | "pdf-redo" | "pdf-keep" => s.pdf(id)?.ask(what, v),
        "pdf-copy" => {
            let (name, of) = lib.find(id).map(|e| (e.title, e.path)).unwrap_or_default();
            let part = if v["pages"].is_array() { " (pages)" } else { "" };
            let bytes = s.pdf(id)?.copy(v).inspect_err(no_copy)?;
            let make = |to: &std::path::Path| std::fs::write(to, &bytes).map(|_| "pdf").map_err(|e| format!("There is no room for the copy: {e}"));
            s.hand_out(&format!("{name}{part}"), &of, v["print"] == true, make).map(|_| Value::Null)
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
            let other = |f: &PathBuf| f.to_str() != v["folder"].as_str();
            lib.change(|l| { l.folders.retain(other); l.with_pdfs.retain(other); }).map(|_| Value::Null)
        }
        #[cfg(windows)]
        "tab" => {
            let e = lib.find(id).ok_or(book::GONE)?;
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
            super::kindle::send(&e.path, &to).inspect_err(no_copy).map(|_| Value::Null)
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
}
