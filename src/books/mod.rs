//! The Books section: a shelf and a reader for ebooks.
//!
//! What you see is a page of our own (`ui/`) in WebView2, the browser engine that comes with
//! Windows, because books are made of web pages. It lies over the window, below the tabs.
//!
//! Books come from anywhere, so they are kept on a short leash:
//! - Nothing is asked of the internet. Every answer comes from [`serve::serve`], and each says that
//!   nothing else may be loaded.
//! - Scripts in a book never run: its pages sit in a frame that doesn't allow them, they are sent
//!   with the same rule, and no file in a book is ever sent as a script.
//! - The page can't name files on this PC. It knows books by their ids.

pub mod book;
pub mod comic;
mod edit;
pub mod epub;
pub mod files;
pub mod kindle;
pub(crate) mod library;
mod mobi;
mod packed;
mod pdf;
mod serve;
pub mod text;
pub mod xml;
pub mod zip;

use crate::words::tr;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, channel},
    },
};

use serde_json::{Value, json};
use wry::{
    PermissionResponse, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    dpi::{PhysicalPosition, PhysicalSize},
    http::{Request, Response},
};

use crate::settings;
/// For the file dialogs.
pub use book::{KINDS, PAPERS};
pub use serve::Wish;
use serve::{Ask, Shared, wish};

/// The name of the threads that read books. A book that makes one of them panic is refused; any
/// other panic ends Shorui, as before (see `main.rs`).
pub const THREAD: &str = "books";

fn spawn(f: impl FnOnce() + Send + 'static) {
    let run = move || {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
            shorui_problems::unreadable();
        }
    };
    let _ = std::thread::Builder::new().name(THREAD.into()).stack_size(8 << 20).spawn(run);
}

/// What was done to the open PDF goes into its copy. What it gives hangs up when that is done.
fn keep(s: &Arc<Shared>) -> Receiver<()> {
    let (s, (done, wait)) = (s.clone(), channel());
    spawn(move || {
        let _done = done;
        let _ = s.keep();
    });
    wait
}

/// Whether this file belongs to the books, and not in a PDF tab.
pub fn is_book(path: &Path) -> bool {
    book::book_format(path).is_some()
}

/// Whether the shelf takes this file: books, PDFs and documents.
pub fn takes(path: &Path) -> bool {
    book::format(path).is_some()
}

pub struct Books {
    shared: Arc<Shared>,
    wishes: Receiver<Wish>,
    /// What it asks about reading aloud. That goes on while nobody looks at the window.
    aloud: Receiver<Value>,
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
        let (ask, aloud) = channel();
        let dir = settings::folder().unwrap_or_else(std::env::temp_dir).join("books");
        let ctx = ctx.clone();
        let shared = Shared::new(dir, move |w| {
            let _ = match w {
                Wish::Aloud(v) => ask.send(v).is_ok(),
                w => wish.send(w).is_ok(),
            };
            ctx.request_repaint();
        });
        Self { shared, wishes, aloud, view: None, _web: None, failed: false, ready: false, broken: 0, waiting: Vec::new(), shown: None }
    }

    /// Puts the page at `rect` (in pixels) of the window, or away.
    pub fn place(&mut self, window: &eframe::Frame, rect: [i32; 4], visible: bool) {
        if self.view.is_none() && visible && !self.failed {
            match wry::webview_version().and_then(|_| self.start(window, rect)) {
                Ok(()) => self.focus(),
                Err(e) => {
                    self.failed = true;
                    shorui_problems::note(shorui_problems::Problem::PageStart, number(&e));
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
        let data = crate::place::data();
        let web = self._web.insert(WebContext::new(data.map(|d| d.join("webview"))));
        let (a, b, c) = (self.shared.clone(), self.shared.clone(), self.shared.clone());
        let view = WebViewBuilder::new_with_web_context(web)
            .with_asynchronous_custom_protocol("shorui".into(), move |_, req, responder| {
                let s = a.clone();
                spawn(move || {
                    responder.respond(respond(&s, &req));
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
                    shorui_problems::note(shorui_problems::Problem::PageStopped, shorui_problems::Detail::None);
                    // Starts again with the next picture of the window, unless it never holds.
                    (self.view, self.ready, self.shown) = (None, false, None);
                    self.broken += 1;
                    self.failed |= self.broken > 5;
                    if !self.failed {
                        self.waiting.push(json!({"type": "say", "text": tr("The page stopped working, so Books was started again.")}));
                    }
                    out.push(Wish::FullScreen(false));
                    out.push(Wish::Title(String::new()));
                }
                w => out.push(w),
            }
        }
        out
    }

    pub fn aloud(&mut self) -> Vec<Value> {
        self.aloud.try_iter().collect()
    }

    /// Whether there is a page.
    pub fn running(&self) -> bool {
        self.view.is_some() && self.ready
    }

    /// Tells the page something at once, also while the window is minimized.
    pub fn tell(&self, e: &Value) {
        if self.ready {
            self.send(e);
        }
    }

    pub fn event(&self, e: Value) {
        self.shared.wish(Wish::Event(e));
    }

    /// Shorui is closing: what was done to the PDF on screen goes into its copy now, and this waits for it.
    pub fn keep(&self) {
        let _ = keep(&self.shared).recv();
    }

    /// The same for when Windows ends Shorui, which waits five seconds at most.
    pub fn keeper(&self) -> impl Fn() + Send + 'static {
        let s = self.shared.clone();
        move || {
            let _ = keep(&s).recv_timeout(std::time::Duration::from_secs(4));
        }
    }

    /// The language was changed. The page comes again in it when no book is open, or once it's closed.
    pub fn speak(&self) {
        self.event(json!({"type": "language"}));
    }

    /// Shows a message on the page.
    pub fn say(&self, text: &str) {
        self.event(json!({"type": "say", "text": text}));
    }

    /// This file was saved with something blacked out: the shelf doesn't keep its picture from before.
    pub fn redacted(&self, path: &Path) {
        if self.shared.library.forget_cover(path) {
            let (s, path) = (self.shared.clone(), path.to_path_buf());
            spawn(move || {
                s.library.renew(&path, settings::now());
                s.wish(Wish::Event(json!({"type": "shelf"})));
            });
        }
    }

    /// Adds these books, and opens the last of them when `read`.
    pub fn add(&self, files: Vec<PathBuf>, read: bool) {
        let s = self.shared.clone();
        spawn(move || s.add(&files, read));
    }

    /// Puts this PDF into the open one.
    pub fn insert(&self, file: PathBuf, at: u32) {
        let s = self.shared.clone();
        spawn(move || s.insert(&file, at));
    }

    /// Adds a folder, which is looked through again whenever the shelf opens.
    pub fn add_folder(&self, folder: PathBuf) {
        let s = self.shared.clone();
        spawn(move || s.add_folder(folder));
    }
}

/// Windows' number for why WebView2 didn't start, if it is one of Windows' own.
fn number(e: &wry::Error) -> shorui_problems::Detail {
    match e {
        wry::Error::WebView2Error(webview2_com::Error::WindowsError(e)) if e.code().0 as u32 >> 16 == 0x8007 => shorui_problems::Detail::System(e.code().0 & 0xffff),
        _ => shorui_problems::Detail::None,
    }
}

fn respond(s: &Shared, req: &Request<Vec<u8>>) -> Response<std::borrow::Cow<'static, [u8]>> {
    // Only our own page may ask for more than files: a book can make the browser load things (GET)
    // at most, and a web page elsewhere has another origin.
    let ours = req.method() == "POST" && req.headers().get("origin").is_some_and(|o| o == "http://shorui.localhost");
    let ask = Ask { path: req.uri().path(), query: req.uri().query(), api: ours.then_some(req.body()) };
    let a = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve::serve(s, &ask))).unwrap_or_else(|_| {
        shorui_problems::unreadable();
        serve::fail(tr(book::DAMAGED))
    });
    let r = a.headers().into_iter().fold(Response::builder().status(a.code).header("content-type", a.mime), |r, (k, v)| r.header(k, v));
    r.body(a.bytes).expect("all of it is valid")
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

/// wry's own choices, and no address is ever looked up: the last line against a book that wants
/// to be heard, after the rules below.
const BROWSER: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --host-resolver-rules=\"MAP * ~NOTFOUND\"";

const HOME: &str = "http://shorui.localhost/app/index.html";
