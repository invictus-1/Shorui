//! The Books section: a shelf and a reader for ebooks.
//!
//! What you see is a page of our own (`ui/`) in WebView2, the browser engine that comes with
//! Windows, because books are made of web pages. It lies over the window, below the tabs.
//!
//! Books come from anywhere, so they are kept on a short leash:
//! - Nothing is asked of the internet. Every answer comes from [`serve`], and each says that
//!   nothing else may be loaded.
//! - Scripts in a book never run: its pages sit in a frame that doesn't allow them, they are sent
//!   with the same rule, and no file in a book is ever sent as a script.
//! - The page can't name files on this PC. It knows books by their ids.

mod book;
mod comic;
mod epub;
mod library;
mod mobi;
mod text;
mod xml;
mod zip;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
};

use serde_json::{Value, json};
use wry::{
    PermissionResponse, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    dpi::{PhysicalPosition, PhysicalSize},
    http::{Request, Response},
};

use crate::settings;
use book::Book;
use library::Library;

/// Something the page or a book thread wants from the window.
pub enum Wish {
    /// Ask for files, or a folder, to add.
    AddFiles,
    AddFolder,
    /// Files dropped on the page.
    Dropped(Vec<PathBuf>),
    /// The open book's title, or nothing for the shelf.
    Title(String),
    /// A shortcut that is Shorui's, pressed while the page had the keyboard.
    Key(String),
    FullScreen(bool),
    /// Save these notes as a text file with this name.
    SaveNotes(String, String),
    /// Tell the page something.
    Event(Value),
    Ready,
    /// The page's process ended.
    Broken,
}

struct Shared {
    library: Library,
    /// The book being read.
    open: Mutex<Option<(String, Arc<Book>)>>,
    /// Files of books being unpacked. A page can ask for hundreds at once.
    unpacking: (Mutex<usize>, Condvar),
    wish: Sender<Wish>,
    ctx: egui::Context,
}

impl Shared {
    fn wish(&self, w: Wish) {
        let _ = self.wish.send(w);
        self.ctx.request_repaint();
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
    fn add(&self, paths: &[PathBuf], by_hand: bool) -> (Vec<library::Entry>, Vec<String>) {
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
}

/// The name of the threads that read books. A book that makes one of them panic is refused; any
/// other panic ends Shorui, as before (see `main.rs`).
pub const THREAD: &str = "books";

fn spawn(f: impl FnOnce() + Send + 'static) {
    let run = move || {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    };
    let _ = std::thread::Builder::new().name(THREAD.into()).stack_size(8 << 20).spawn(run);
}

/// For the file dialogs.
pub const KINDS: [&str; 9] = ["epub", "azw3", "mobi", "azw", "prc", "cbz", "fb2", "fbz", "txt"];

/// Whether Shorui reads this file as a book.
pub fn is_book(path: &Path) -> bool {
    book::format(path).is_some()
}

pub struct Books {
    shared: Arc<Shared>,
    wishes: Receiver<Wish>,
    view: Option<WebView>,
    // After the view, which uses it.
    _web: Option<WebContext>,
    /// WebView2 couldn't be started.
    pub failed: bool,
    /// The page can take events. Those before that wait.
    ready: bool,
    broken: u8,
    waiting: Vec<Value>,
    shown: Option<([i32; 4], bool)>,
}

impl Books {
    pub fn new(ctx: &egui::Context) -> Self {
        let (wish, wishes) = channel();
        let dir = settings::folder().unwrap_or_else(std::env::temp_dir).join("books");
        let shared = Arc::new(Shared { library: Library::new(dir), open: Mutex::new(None), unpacking: Default::default(), wish, ctx: ctx.clone() });
        Self { shared, wishes, view: None, _web: None, failed: false, ready: false, broken: 0, waiting: Vec::new(), shown: None }
    }

    /// Puts the page at `rect` (in pixels) of the window, or away.
    pub fn place(&mut self, window: &eframe::Frame, rect: [i32; 4], visible: bool) {
        if self.view.is_none() && visible && !self.failed {
            match wry::webview_version().and_then(|_| self.start(window, rect)) {
                Ok(()) => self.focus(),
                Err(_) => {
                    self.failed = true;
                    // It leaves an empty window behind, over the message that says what's wrong.
                    crate::window::remove_child(window, windows::core::w!("WRY_WEBVIEW"));
                }
            }
        }
        let Some(v) = &self.view else { return };
        if self.shown == Some((rect, visible)) {
            return;
        }
        let was = self.shown.replace((rect, visible));
        if visible {
            let _ = v.set_bounds(bounds(rect));
        }
        if was.is_none_or(|w| w.1 != visible) {
            let _ = v.set_visible(visible);
            let _ = if visible { v.focus() } else { v.focus_parent() };
        }
    }

    pub fn hide(&mut self) {
        if let (Some(v), Some((rect, true))) = (&self.view, self.shown) {
            self.shown = Some((rect, false));
            let _ = v.set_visible(false);
            let _ = v.focus_parent();
        }
    }

    pub fn focus(&self) {
        if let Some(v) = &self.view {
            let _ = v.focus();
        }
    }

    fn start(&mut self, window: &eframe::Frame, rect: [i32; 4]) -> wry::Result<()> {
        let data = match std::env::var_os("SHORUI_CONFIG_DIR") {
            Some(d) => Some(PathBuf::from(d)),
            None => std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Shorui")),
        };
        let web = self._web.insert(WebContext::new(data.map(|d| d.join("webview"))));
        let (a, b, c) = (self.shared.clone(), self.shared.clone(), self.shared.clone());
        let view = WebViewBuilder::new_with_web_context(web)
            .with_asynchronous_custom_protocol("shorui".into(), move |_, req, responder| {
                let s = a.clone();
                spawn(move || {
                    let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve(&s, &req)));
                    responder.respond(answer.unwrap_or_else(|_| fail(book::DAMAGED)));
                });
            })
            .with_ipc_handler(move |m| {
                if let Some(w) = wish(m.body()) {
                    b.wish(w);
                }
            })
            .with_drag_drop_handler(move |e| {
                if let wry::DragDropEvent::Drop { paths, .. } = e {
                    c.wish(Wish::Dropped(paths));
                }
                true
            })
            .with_navigation_handler(|url| url.starts_with(HOME))
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_permission_handler(|_| PermissionResponse::Deny)
            .with_additional_browser_args(BROWSER)
            .with_incognito(true)
            .with_background_color((0, 0, 0, 255))
            .with_devtools(cfg!(debug_assertions))
            .with_hotkeys_zoom(false)
            .with_general_autofill_enabled(false)
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(false)
            .with_theme(wry::Theme::Dark)
            .with_bounds(bounds(rect))
            .with_url(HOME)
            .build_as_child(window)?;
        watch(&view, self.shared.clone());
        self.view = Some(view);
        Ok(())
    }

    fn send(&self, e: &Value) {
        if let Some(v) = &self.view {
            // JSON is JavaScript too.
            let _ = v.evaluate_script(&format!("shorui({e})"));
        }
    }

    /// What the page wants from the window. Events for the page itself go out here.
    pub fn wishes(&mut self) -> Vec<Wish> {
        let mut out = Vec::new();
        while let Ok(w) = self.wishes.try_recv() {
            match w {
                Wish::Event(e) if self.ready => self.send(&e),
                Wish::Event(e) => self.waiting.push(e),
                Wish::Ready => {
                    self.ready = true;
                    for e in std::mem::take(&mut self.waiting) {
                        self.send(&e);
                    }
                }
                Wish::Broken => {
                    // Starts again with the next picture of the window, unless it never holds.
                    (self.view, self.ready, self.shown) = (None, false, None);
                    self.broken += 1;
                    self.failed |= self.broken > 5;
                    if !self.failed {
                        self.waiting.push(json!({"type": "say", "text": "The page stopped working, so Books was started again."}));
                    }
                    out.push(Wish::FullScreen(false));
                    out.push(Wish::Title(String::new()));
                }
                w => out.push(w),
            }
        }
        out
    }

    pub fn event(&self, e: Value) {
        self.shared.wish(Wish::Event(e));
    }

    /// Shows a message on the page.
    pub fn say(&self, text: &str) {
        self.event(json!({"type": "say", "text": text}));
    }

    /// Adds these books, and opens the last of them when `read`.
    pub fn add(&self, files: Vec<PathBuf>, read: bool) {
        let s = self.shared.clone();
        spawn(move || {
            let (added, bad) = s.add(&files, true);
            s.wish(Wish::Event(json!({"type": "shelf", "bad": bad})));
            if let Some(b) = added.last().filter(|_| read) {
                s.wish(Wish::Event(json!({"type": "read", "id": b.id})));
            }
        });
    }

    /// Adds a folder, which is looked through again whenever the shelf opens.
    pub fn add_folder(&self, folder: PathBuf) {
        let s = self.shared.clone();
        spawn(move || {
            let kept = s.library.change(|l| {
                if !l.folders.contains(&folder) {
                    l.folders.push(folder.clone());
                }
            });
            if let Err(e) = kept {
                return s.wish(Wish::Event(json!({"type": "say", "text": e})));
            }
            let found = s.library.look(&folder);
            s.wish(Wish::Event(json!({"type": "shelf", "done": 0, "of": found.len()})));
            let (_, bad) = s.add(&found, false);
            s.wish(Wish::Event(json!({"type": "shelf", "bad": bad, "empty": found.is_empty()})));
        });
    }
}

/// A page can run out of memory. Without this, Books would stay blank.
fn watch(view: &WebView, s: Arc<Shared>) {
    use webview2_com::{Microsoft::Web::WebView2::Win32::*, ProcessFailedEventHandler};
    use wry::WebViewExtWindows;
    let failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        if let Some(a) = args {
            unsafe { a.ProcessFailedKind(&mut kind)? };
        }
        if [COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED].contains(&kind) {
            s.wish(Wish::Broken);
        }
        Ok(())
    }));
    let mut token = 0;
    unsafe {
        if let Ok(w) = view.controller().CoreWebView2() {
            let _ = w.add_ProcessFailed(&failed, &mut token);
        }
    }
}

fn bounds([x, y, w, h]: [i32; 4]) -> Rect {
    Rect { position: PhysicalPosition::new(x, y).into(), size: PhysicalSize::new(w.max(1), h.max(1)).into() }
}

/// What the page asks of the window.
fn wish(text: &str) -> Option<Wish> {
    let v: Value = serde_json::from_str(text).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Some(match v["do"].as_str()? {
        "ready" => Wish::Ready,
        "files" => Wish::AddFiles,
        "folder" => Wish::AddFolder,
        "title" => Wish::Title(s("title")),
        "key" => Wish::Key(s("key")),
        "full" => Wish::FullScreen(v["on"].as_bool()?),
        "notes" => Wish::SaveNotes(s("name"), s("text")),
        _ => return None,
    })
}

/// wry's own choices, and no address is ever looked up: the last line against a book that wants
/// to be heard, after the rules below.
const BROWSER: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --host-resolver-rules=\"MAP * ~NOTFOUND\"";

const HOME: &str = "http://shorui.localhost/app/index.html";

/// Our page: scripts only from itself, everything else only from here.
const APP_RULES: &str = "default-src 'none'; script-src http://shorui.localhost/app/; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; \
     connect-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
/// A book's files: no scripts, and nothing from outside the book.
const BOOK_RULES: &str = "default-src 'none'; style-src 'self' 'unsafe-inline' data:; img-src 'self' data:; font-src 'self' data:; media-src 'self' data:; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-same-origin";

type Answer = Response<std::borrow::Cow<'static, [u8]>>;

fn answer(code: u16, mime: &str, rules: &str, bytes: impl Into<std::borrow::Cow<'static, [u8]>>) -> Answer {
    Response::builder()
        .status(code)
        .header("content-type", mime)
        .header("content-security-policy", rules)
        .header("x-content-type-options", "nosniff")
        .header("referrer-policy", "no-referrer")
        .header("cache-control", "no-store")
        .body(bytes.into())
        .expect("all of it is valid")
}

fn fail(why: &str) -> Answer {
    answer(400, "application/json", BOOK_RULES, json!({"error": why}).to_string().into_bytes())
}

fn gone() -> Answer {
    answer(404, "text/plain", BOOK_RULES, Vec::new())
}

fn serve(s: &Shared, req: &Request<Vec<u8>>) -> Answer {
    let path = req.uri().path();
    let Some((kind, rest)) = path.trim_start_matches('/').split_once('/') else { return gone() };
    match kind {
        "app" => {
            let (mime, bytes): (_, &'static [u8]) = match rest {
                "index.html" => ("text/html; charset=utf-8", include_bytes!("../../ui/index.html")),
                "style.css" => ("text/css; charset=utf-8", include_bytes!("../../ui/style.css")),
                "main.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/main.js")),
                "shelf.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/shelf.js")),
                "reader.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/reader.js")),
                "view.js" => ("text/javascript; charset=utf-8", include_bytes!("../../ui/view.js")),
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
                "application/xhtml+xml" if req.uri().query() == Some("html") => "text/html; charset=utf-8",
                m => m,
            };
            let bytes = if mime.starts_with("text/html") {
                let text = book::decode(&f.bytes);
                // Without a doctype, browsers lay pages out like it's 1998.
                let has = text.get(..text.floor_char_boundary(1000)).is_some_and(|h| h.to_lowercase().contains("<!doctype"));
                if has { text } else { format!("<!DOCTYPE html>{text}") }.into_bytes()
            } else {
                f.bytes
            };
            answer(200, mime, BOOK_RULES, bytes)
        }
        // Only our own page may ask for these: a book can make the browser load things (GET) at
        // most, and a web page elsewhere has another origin.
        "api" if req.method() == "POST" && req.headers().get("origin").is_some_and(|o| o == "http://shorui.localhost") => {
            let v = serde_json::from_slice(req.body()).unwrap_or(Value::Null);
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
                s.add(&found, false);
                if !found.is_empty() {
                    s.wish(Wish::Event(json!({"type": "shelf"}))); // done: takes "Adding books" away
                }
                new += lib.shelf().books.len().saturating_sub(before);
            }
            let missing: Vec<_> = lib.shelf().books.into_iter().filter(|b| !b.hidden && !b.path.is_file()).map(|b| b.id).collect();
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
        "show" => {
            let e = lib.find(id).filter(|e| e.path.is_file()).ok_or("The file isn't there any more.")?;
            settings::show_in_folder(&e.path);
            Ok(Value::Null)
        }
        "marks" if id != "reader" => lib.set_notes(id, &v["base"], &v["marks"]),
        "settings" => lib.notes("reader"),
        "set-settings" => lib.set_notes("reader", &v["base"], &v["settings"]),
        "link" => {
            let url = v["url"].as_str().unwrap_or("");
            if !(url.starts_with("https://") || url.starts_with("http://")) || url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"') {
                return Err("Shorui doesn't open this kind of link.".into());
            }
            settings::open_url(url);
            Ok(Value::Null)
        }
        _ => Err("?".into()),
    }
}
