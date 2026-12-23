//! PDF, printed by the browser engine that comes with Windows, or straight from pictures.

use crate::words::{key, tr};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    fs::File,
    io::{BufWriter, Cursor, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc::{Receiver, Sender, channel},
    time::{Duration, Instant},
};

use image::{ExtendedColorType, ImageDecoder, ImageEncoder, codecs::png};
use serde_json::{Value, json};
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, NavigationCompletedEventHandler, NavigationStartingEventHandler, NewWindowRequestedEventHandler, PrintToPdfCompletedHandler,
    ProcessFailedEventHandler, WebResourceRequestedEventHandler, take_pwstr,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, E_POINTER, FILETIME, HANDLE, WAIT_OBJECT_0},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess},
        },
        UI::{
            Shell::SHCreateMemStream,
            WindowsAndMessaging::{DispatchMessageW, HWND_MESSAGE, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage},
        },
    },
    core::{HSTRING, Interface, PCWSTR, PWSTR},
};

use super::doc::{Picture, Work};
use crate::books::{THREAD, text::base64};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paper {
    A4,
    A5,
    Letter,
}

impl Paper {
    /// In inches: width and height, then the margins at the top, the sides and the bottom, where
    /// the page number is.
    fn inches(self) -> [f64; 5] {
        match self {
            Paper::A4 => [210.0 / 25.4, 297.0 / 25.4, 0.8, 0.9, 0.9],
            Paper::A5 => [148.0 / 25.4, 210.0 / 25.4, 0.55, 0.6, 0.7],
            Paper::Letter => [8.5, 11.0, 0.8, 1.0, 0.9],
        }
    }
}

const FAILED: &str = key("The PDF couldn't be made.");
const MISSING: &str = key("This needs Microsoft's WebView2, which is missing on this PC.");
const STUCK: &str = key("Making the PDF got stuck.");
const MEMORY: &str = key("There isn't enough memory to make this PDF.");
const WRITE: &str = key("The PDF couldn't be saved.");

/// Prints a page of our own (`to_text::html`). It can't run scripts or ask the internet for
/// anything. A thread of its own does it, as WebView2 wants one that handles messages.
pub fn print(html: &str, title: &str, paper: Paper, out: &Path, work: &Work) -> Result<(), String> {
    wry::webview_version().map_err(|_| tr(MISSING))?;
    std::thread::scope(|s| {
        let (say, said) = channel();
        let run = move || unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let done = run(html, title, paper, out, say);
            if com.is_ok() {
                CoUninitialize();
            }
            done
        };
        let t = std::thread::Builder::new().name(THREAD.into()).spawn_scoped(s, run).map_err(|_| tr(FAILED))?;
        for p in said {
            (work.step)(p);
        }
        t.join().unwrap_or_else(|_| Err(tr(FAILED).into()))
    })
}

unsafe fn run(html: &str, title: &str, paper: Paper, out: &Path, say: Sender<f32>) -> Result<(), String> {
    let folder = Folder::new()?;
    let vertical = html.find("<body").is_some_and(|i| html[..i].contains("vertical-rl"));
    let (page, pictures) = unpack(html, &format!("<title>{}</title><style>{}</style>", title.replace('&', "&amp;").replace('<', "&lt;"), fit(paper, vertical)));
    let mut b = Browser {
        page,
        pictures,
        served: None,
        asked: Default::default(),
        failed: Default::default(),
        env: None,
        control: None,
        process: None,
        busy: HashMap::new(),
        still: 0,
        looked: Instant::now(),
        part: (0.0, 0.0, 1.0, Instant::now()),
        say,
    };
    let done = unsafe { b.print(&folder.0, paper, out) };
    unsafe { b.close() };
    drop(b);
    drop(folder);
    done
}

/// WebView2 wants a folder for its things. It is made new for each PDF and goes afterwards.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Result<Self, String> {
        let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_nanos());
        let dir = std::env::temp_dir().join(format!("Shorui-print-{}-{now}", std::process::id()));
        // Fails if there is one already, so this is ours.
        std::fs::create_dir(&dir).map_err(|_| tr("There is no room for temporary files."))?;
        Ok(Self(dir))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // The last of the browser's processes may take a moment to let go of it.
        for _ in 0..50 {
            // A link is not a folder here, and links inside are removed, not followed.
            if !std::fs::symlink_metadata(&self.0).is_ok_and(|m| m.is_dir()) || std::fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// How many seconds the browser may do nothing at all.
const STILL: u32 = 120;

const HOME: &str = "http://shorui.localhost/";

/// The same as in `books`, plus nothing that asks for updates or the like.
const BROWSER: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --host-resolver-rules=\"MAP * ~NOTFOUND\" --disable-background-networking --disable-component-update";

const RULES: &str = "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'; sandbox";

const KINDS: [&str; 6] = ["image/jpeg", "image/png", "image/gif", "image/webp", "image/bmp", "image/svg+xml"];

/// Pictures larger than the page would be cut into pieces.
fn fit(paper: Paper, vertical: bool) -> String {
    let [width, height, top, side, bottom] = paper.inches();
    let (along, across, most) = if vertical { ("height", "width", width - 2.0 * side) } else { ("width", "height", height - top - bottom) };
    // Some room for what is around it.
    format!("html img{{max-{along}:100%;max-{across}:{:.2}in!important;object-fit:contain;break-inside:avoid}}", most - 0.4)
}

/// Takes the pictures out of the page, so the browser gets them one by one and not as one huge
/// text, and puts something in at the start. The first title in a page is the one that counts.
fn unpack<'a>(html: &'a str, first: &str) -> (String, Vec<(&'static str, &'a str)>) {
    let start = html.get(..9).filter(|d| d.eq_ignore_ascii_case("<!doctype")).and_then(|_| html.find('>')).map_or(0, |i| i + 1);
    let (mut page, mut pictures) = (format!("{}{first}", &html[..start]), Vec::new());
    let mut rest = &html[start..];
    const SRC: &str = " src=\"data:";
    while let Some(i) = rest.find("<img ") {
        let (before, tag) = rest.split_at(i + 4);
        page += before;
        rest = tag;
        let Some(at) = tag.split('>').next().and_then(|t| t.find(SRC)) else { continue };
        let data = &tag[at + SRC.len()..];
        let Some((data, after)) = data.split_once('"') else { continue };
        let Some((mime, data)) = data.split_once(";base64,") else { continue };
        let Some(mime) = KINDS.into_iter().find(|k| *k == mime) else { continue };
        pictures.push((mime, data));
        page += &format!("{} src=\"/{}\"", &tag[..at], pictures.len());
        rest = after;
    }
    page += rest;
    (page, pictures)
}

struct Browser<'a> {
    page: String,
    pictures: Vec<(&'static str, &'a str)>,
    /// How many pictures it has got, while it loads.
    served: Option<usize>,
    /// What the page asks for, answered between two messages.
    asked: Rc<RefCell<VecDeque<(ICoreWebView2WebResourceRequestedEventArgs, ICoreWebView2Deferral)>>>,
    /// One of its processes ended.
    failed: Rc<Cell<bool>>,
    env: Option<ICoreWebView2Environment>,
    control: Option<ICoreWebView2Controller>,
    process: Option<HANDLE>,
    /// How long each process has worked so far.
    busy: HashMap<i32, u64>,
    still: u32,
    looked: Instant,
    /// From where to where this part of the work goes, how many seconds it may take, and its start.
    part: (f32, f32, f32, Instant),
    say: Sender<f32>,
}

impl Browser<'_> {
    unsafe fn print(&mut self, folder: &Path, paper: Paper, out: &Path) -> Result<(), String> {
        unsafe {
            let start = Instant::now();
            let view = self.start(folder).map_err(|e| if e.is_empty() { tr(FAILED).to_string() } else { e })?;
            let (tell, loaded) = channel();
            let done = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                let mut ok = Default::default();
                if let Some(a) = args {
                    a.IsSuccess(&mut ok)?;
                }
                let _ = tell.send(ok.as_bool());
                Ok(())
            }));
            view.add_NavigationCompleted(&done, &mut 0).map_err(|_| tr(FAILED))?;
            (self.part, self.served) = ((0.02, 0.3, 5.0, Instant::now()), Some(0));
            view.Navigate(&HSTRING::from(HOME)).map_err(|_| tr(FAILED))?;
            if !self.wait(&loaded)? {
                return Err(tr(FAILED).into());
            }
            // Laying out and writing the pages says nothing until it's done.
            self.served = None;
            self.part = (0.3, 0.95, 2.0 + 4.0 * start.elapsed().as_secs_f32() + self.page.len() as f32 / 1e6, Instant::now());
            let [width, height, top, side, bottom] = paper.inches();
            let how = json!({
                "paperWidth": width, "paperHeight": height,
                "marginTop": top, "marginLeft": side, "marginRight": side, "marginBottom": bottom,
                "preferCSSPageSize": false,
                "printBackground": true,
                "displayHeaderFooter": true,
                "headerTemplate": "<span></span>",
                "footerTemplate": NUMBER,
                "generateTaggedPDF": true,
                "generateDocumentOutline": true,
                "transferMode": "ReturnAsStream",
            });
            let stream = self.call(&view, "Page.printToPDF", how)?.and_then(|v| Some(v["stream"].as_str()?.to_string()));
            let done = match &stream {
                Some(s) => self.save(&view, s, out),
                None => self.simple(&view, paper, out),
            };
            if done.is_err() {
                let _ = std::fs::remove_file(out);
            } else {
                finish(out);
            }
            done
        }
    }

    unsafe fn start(&mut self, folder: &Path) -> Result<ICoreWebView2, String> {
        let no = |_| String::new();
        unsafe {
            let options = CoreWebView2EnvironmentOptions::default();
            options.set_additional_browser_arguments(BROWSER.into());
            let (tell, env) = channel();
            let made = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |r, env| {
                let _ = tell.send(r.and(env.ok_or_else(|| E_POINTER.into())));
                Ok(())
            }));
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &HSTRING::from(folder), &ICoreWebView2EnvironmentOptions::from(options), &made).map_err(|_| tr(MISSING))?;
            let env = self.wait(&env)?.map_err(|_| tr(MISSING))?;
            self.env = Some(env.clone());

            let (tell, control) = channel();
            let made = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |r, c| {
                let _ = tell.send(r.and(c.ok_or_else(|| E_POINTER.into())));
                Ok(())
            }));
            // Inside this "window" it is never seen and never gets the keyboard.
            match env.cast::<ICoreWebView2Environment10>() {
                Ok(e) => {
                    let o = e.CreateCoreWebView2ControllerOptions().map_err(no)?;
                    o.SetIsInPrivateModeEnabled(true).map_err(no)?;
                    e.CreateCoreWebView2ControllerWithOptions(HWND_MESSAGE, &o, &made).map_err(no)?;
                }
                _ => env.CreateCoreWebView2Controller(HWND_MESSAGE, &made).map_err(no)?,
            }
            let control = self.wait(&control)?.map_err(no)?;
            self.control = Some(control.clone());
            control.SetIsVisible(false).map_err(no)?;
            let view = control.CoreWebView2().map_err(no)?;
            let mut id = 0;
            view.BrowserProcessId(&mut id).map_err(no)?;
            self.process = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, id).ok();

            let s = view.Settings().map_err(no)?;
            s.SetIsScriptEnabled(false).map_err(no)?;
            s.SetIsWebMessageEnabled(false).map_err(no)?;
            s.SetAreDefaultScriptDialogsEnabled(false).map_err(no)?;
            if let Ok(p) = view.cast::<ICoreWebView2_13>().and_then(|v| v.Profile()) {
                let _ = p.SetPreferredColorScheme(COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT);
            }

            let stay = NavigationStartingEventHandler::create(Box::new(|_, args| {
                let Some(a) = args else { return Ok(()) };
                let mut uri = PWSTR::null();
                a.Uri(&mut uri)?;
                a.SetCancel(take_pwstr(uri) != HOME)
            }));
            view.add_NavigationStarting(&stay, &mut 0).map_err(no)?;
            let closed = NewWindowRequestedEventHandler::create(Box::new(|_, args| args.map_or(Ok(()), |a| a.SetHandled(true))));
            view.add_NewWindowRequested(&closed, &mut 0).map_err(no)?;
            let failed = self.failed.clone();
            let ended = ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                if let Some(a) = args {
                    a.ProcessFailedKind(&mut kind)?;
                }
                if [COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED].contains(&kind) {
                    failed.set(true);
                }
                Ok(())
            }));
            view.add_ProcessFailed(&ended, &mut 0).map_err(no)?;
            let asked = self.asked.clone();
            let ask = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(a) = args {
                    let d = a.GetDeferral()?;
                    asked.borrow_mut().push_back((a, d));
                }
                Ok(())
            }));
            view.AddWebResourceRequestedFilter(&HSTRING::from("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL).map_err(no)?;
            view.add_WebResourceRequested(&ask, &mut 0).map_err(no)?;
            Ok(view)
        }
    }

    /// Handles messages until the answer is there.
    unsafe fn wait<T>(&mut self, answer: &Receiver<T>) -> Result<T, String> {
        loop {
            unsafe {
                messages();
                // One at a time, so that those before it can be sent off.
                let next = self.asked.borrow_mut().pop_front();
                if let Some((args, wait)) = next {
                    let _ = self.answer(&args);
                    let _ = wait.Complete();
                    self.look()?;
                    continue;
                }
            }
            if let Ok(a) = answer.try_recv() {
                return Ok(a);
            }
            if self.failed.get() {
                return Err(tr(MEMORY).into());
            }
            self.look()?;
            unsafe { MsgWaitForMultipleObjectsEx(None, 100, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        }
    }

    unsafe fn answer(&mut self, args: &ICoreWebView2WebResourceRequestedEventArgs) -> windows::core::Result<()> {
        unsafe {
            let mut uri = PWSTR::null();
            args.Request()?.Uri(&mut uri)?;
            let uri = take_pwstr(uri);
            let wanted = match uri.strip_prefix(HOME) {
                Some("") => Some(("text/html; charset=utf-8", Cow::Borrowed(self.page.as_bytes()))),
                Some(n) => n.parse::<usize>().ok().and_then(|n| self.pictures.get(n.wrapping_sub(1))).and_then(|(mime, data)| {
                    self.served = self.served.map(|n| n + 1);
                    Some((*mime, Cow::Owned(base64(data)?)))
                }),
                _ => None,
            };
            // Counts 32 bits.
            let wanted = wanted.filter(|w| w.1.len() < u32::MAX as usize);
            let body = wanted.as_ref().and_then(|w| SHCreateMemStream(Some(&w.1)));
            let (code, mime) = wanted.map_or((404, "text/plain"), |w| (200, w.0));
            let headers = format!("Content-Type: {mime}\r\nContent-Security-Policy: {RULES}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store");
            let env = self.env.as_ref().ok_or(E_POINTER)?;
            args.SetResponse(&env.CreateWebResourceResponse(body.as_ref(), code, &HSTRING::from("Shorui"), &HSTRING::from(headers))?)
        }
    }

    /// Tells how far it is, and gives up when nothing has happened for two minutes. A long book may
    /// take as long as it likes.
    fn look(&mut self) -> Result<(), String> {
        if self.looked.elapsed() < Duration::from_secs(1) {
            return Ok(());
        }
        self.looked = Instant::now();
        let (from, to, time, start) = self.part;
        let done = match self.served {
            Some(n) if !self.pictures.is_empty() => n as f32 / self.pictures.len() as f32,
            _ => 1.0 - (-start.elapsed().as_secs_f32() / time).exp(),
        };
        // An error if nobody listens any more.
        self.say.send(from + (to - from) * done.min(1.0)).map_err(|_| tr(FAILED))?;
        let before = self.busy.clone();
        unsafe { self.times() };
        let worked: u64 = self.busy.iter().map(|(id, t)| t.saturating_sub(before.get(id).copied().unwrap_or(0))).sum();
        // In steps of 100 nanoseconds. A browser that does nothing uses a little, too.
        self.still = if worked > 200_000 { 0 } else { self.still + 1 };
        if self.still > STILL { Err(tr(STUCK).into()) } else { Ok(()) }
    }

    unsafe fn times(&mut self) -> Option<()> {
        unsafe {
            let all = self.env.as_ref()?.cast::<ICoreWebView2Environment8>().ok()?.GetProcessInfos().ok()?;
            let mut count = 0;
            all.Count(&mut count).ok()?;
            for i in 0..count {
                let mut id = 0;
                all.GetValueAtIndex(i).ok()?.ProcessId(&mut id).ok()?;
                let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id as u32) else { continue };
                let [mut made, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
                if GetProcessTimes(p, &mut made, &mut ended, &mut kernel, &mut user).is_ok() {
                    let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
                    self.busy.insert(id, n(kernel) + n(user));
                }
                let _ = CloseHandle(p);
            }
        }
        Some(())
    }

    /// The answer, or none if the browser doesn't know how.
    unsafe fn call(&mut self, view: &ICoreWebView2, name: &str, how: Value) -> Result<Option<Value>, String> {
        unsafe {
            let (tell, answer) = channel();
            let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |r, json| {
                let _ = tell.send(r.ok().map(|_| json));
                Ok(())
            }));
            if view.CallDevToolsProtocolMethod(&HSTRING::from(name), &HSTRING::from(how.to_string()), &done).is_err() {
                return Ok(None);
            }
            Ok(self.wait(&answer)?.and_then(|j| serde_json::from_str(&j).ok()))
        }
    }

    /// Takes the PDF from the browser piece by piece.
    unsafe fn save(&mut self, view: &ICoreWebView2, stream: &str, out: &Path) -> Result<(), String> {
        let mut f = File::create(out).map_err(|_| tr(WRITE))?;
        loop {
            let v = unsafe { self.call(view, "IO.read", json!({"handle": stream, "size": 1 << 20}))? }.ok_or(tr(FAILED))?;
            let data = v["data"].as_str().ok_or(tr(FAILED))?;
            let bytes = if v["base64Encoded"] == true { base64(data).ok_or(tr(FAILED))?.into() } else { Cow::Borrowed(data.as_bytes()) };
            f.write_all(&bytes).map_err(|_| tr(WRITE))?;
            if v["eof"] == true {
                break;
            }
        }
        unsafe { self.call(view, "IO.close", json!({"handle": stream}))? };
        Ok(())
    }

    /// For an old WebView2: without page numbers and bookmarks.
    unsafe fn simple(&mut self, view: &ICoreWebView2, paper: Paper, out: &Path) -> Result<(), String> {
        let no = |_| tr(FAILED).to_string();
        unsafe {
            let env = self.env.clone().ok_or(tr(FAILED))?;
            let s = env.cast::<ICoreWebView2Environment6>().and_then(|e| e.CreatePrintSettings()).map_err(no)?;
            let [width, height, top, side, bottom] = paper.inches();
            s.SetPageWidth(width).and_then(|_| s.SetPageHeight(height)).map_err(no)?;
            s.SetMarginTop(top).and_then(|_| s.SetMarginBottom(bottom)).map_err(no)?;
            s.SetMarginLeft(side).and_then(|_| s.SetMarginRight(side)).map_err(no)?;
            s.SetShouldPrintBackgrounds(true).and_then(|_| s.SetShouldPrintHeaderAndFooter(false)).map_err(no)?;
            let (tell, answer) = channel();
            let done = PrintToPdfCompletedHandler::create(Box::new(move |r, ok| {
                let _ = tell.send(r.is_ok() && ok);
                Ok(())
            }));
            view.cast::<ICoreWebView2_7>().and_then(|v| v.PrintToPdf(&HSTRING::from(out), &s, &done)).map_err(no)?;
            if self.wait(&answer)? { Ok(()) } else { Err(tr(FAILED).into()) }
        }
    }

    /// Ends the browser, so its folder can go.
    unsafe fn close(&mut self) {
        unsafe {
            if let Some(p) = self.process.filter(|_| self.still > STILL) {
                // It wouldn't answer. It's our own, as no one else has this folder.
                let _ = TerminateProcess(p, 1);
            }
            for (_, wait) in self.asked.take() {
                let _ = wait.Complete();
            }
            if let Some(c) = self.control.take() {
                let _ = c.Close();
            }
            self.env = None;
            let Some(p) = self.process.take() else { return };
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                messages();
                if MsgWaitForMultipleObjectsEx(Some(&[p]), 100, QS_ALLINPUT, MWMO_INPUTAVAILABLE) == WAIT_OBJECT_0 {
                    break;
                }
            }
            let _ = CloseHandle(p);
        }
    }
}

const NUMBER: &str = "<div style=\"width:100%;text-align:center;font:11px 'Segoe UI',sans-serif;color:#666;padding-bottom:8px\"><span class=\"pageNumber\"></span></div>";

unsafe fn messages() {
    let mut m = MSG::default();
    unsafe {
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

/// The browser writes its name and version, and with it that of Windows, into each file. They don't
/// have to be there. If the file looks different than expected, it stays as it is.
///
/// (Vertical books could also get a note that their pages go from right to left. But then PDFium, and
/// with it Shorui, Chrome and Edge, reads their sentences in the wrong order.)
fn finish(out: &Path) -> Option<()> {
    let mut f = File::options().read(true).write(true).open(out).ok()?;
    let mut b = Vec::new();
    (&mut f).take(1 << 14).read_to_end(&mut b).ok()?;
    let find = |what: &[u8]| b.windows(what.len()).position(|w| w == what);
    let (from, to) = (find(b"
/Creator (Mozilla/")? + 1, find(b")
/Producer (")? + 1);
    const NAME: &str = "/Creator (Shorui)";
    if (from + NAME.len()..from + 400).contains(&to) {
        f.seek(SeekFrom::Start(from as u64)).ok()?;
        f.write_all(format!("{NAME:0$}", to - from).as_bytes()).ok()?;
    }
    Some(())
}

/// A PDF with a page for each picture, as large as the picture. JPEGs go in as they are, the others
/// without loss. A picture that can't be read leaves an empty page. Gives which those are, from 0.
pub fn pictures(pages: impl Iterator<Item = Result<Picture, String>>, title: &str, out: &Path) -> Result<Vec<usize>, String> {
    let mut pdf = Pdf::new(out).map_err(|_| tr(WRITE))?;
    let mut empty = Vec::new();
    let done = pages.into_iter().enumerate().try_for_each(|(n, p)| {
        if !pdf.add(&p?.bytes).map_err(|_| tr(WRITE))? {
            empty.push(n);
        }
        Ok(())
    });
    let done = done.and_then(|_| if pdf.some { pdf.end(title).map_err(|_| tr(WRITE).into()) } else { Err(tr("There are no pictures in it.").into()) });
    if done.is_err() {
        drop(pdf);
        let _ = std::fs::remove_file(out);
    }
    done.map(|()| empty)
}

/// A picture the way a PDF takes it.
#[derive(Default)]
struct Image<'a> {
    width: u32,
    height: u32,
    /// Parts of a pixel: grey, RGB or CMYK.
    parts: u8,
    bits: u8,
    palette: Option<&'a [u8]>,
    /// What else a PDF has to know.
    more: String,
    data: Vec<&'a [u8]>,
    /// The profile its colours are meant for.
    profile: Vec<u8>,
    /// As in EXIF, 1 to 8.
    turn: u8,
    dpi: Option<f32>,
}

struct Pdf {
    out: BufWriter<File>,
    at: u64,
    /// Where each object starts. The first three are written last.
    objects: Vec<u64>,
    pages: Vec<usize>,
    /// The last colour profile, as most pages have the same.
    profile: (Vec<u8>, usize),
    dpi: Option<f32>,
    size: [f32; 2],
    some: bool,
}

const CATALOG: usize = 1;
const PAGES: usize = 2;
const INFO: usize = 3;

impl Pdf {
    fn new(out: &Path) -> std::io::Result<Self> {
        let out = BufWriter::with_capacity(1 << 20, File::create(out)?);
        let mut pdf = Self { out, at: 0, objects: vec![0; 3], pages: Vec::new(), profile: (Vec::new(), 0), dpi: None, size: [450.0, 600.0], some: false };
        pdf.write(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n")?;
        Ok(pdf)
    }

    fn write(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.at += b.len() as u64;
        self.out.write_all(b)
    }

    fn object(&mut self, id: usize, what: &str) -> std::io::Result<()> {
        self.objects[id - 1] = self.at;
        self.write(format!("{id} 0 obj\n{what}\nendobj\n").as_bytes())
    }

    fn new_object(&mut self, what: &str) -> std::io::Result<usize> {
        self.objects.push(0);
        self.object(self.objects.len(), what)?;
        Ok(self.objects.len())
    }

    fn stream(&mut self, what: &str, data: &[&[u8]]) -> std::io::Result<usize> {
        self.objects.push(self.at);
        let (id, len) = (self.objects.len(), data.iter().map(|d| d.len()).sum::<usize>());
        self.write(format!("{id} 0 obj\n<<{what}/Length {len}>>\nstream\n").as_bytes())?;
        for d in data {
            self.write(d)?;
        }
        self.write(b"\nendstream\nendobj\n")?;
        Ok(id)
    }

    /// Whether the picture could be read.
    fn add(&mut self, b: &[u8]) -> std::io::Result<bool> {
        if let Some(i) = jpeg(b).or_else(|| flat(b)) {
            return self.page(Some(&i), None).map(|()| true);
        }
        let Some(d) = Drawn::new(b) else { return self.page(None, None).map(|()| false) };
        let mut i = flat(&d.colors);
        if let Some(i) = &mut i {
            (i.turn, i.profile, i.dpi) = (d.turn, d.profile, flat_dpi(b));
        }
        self.page(i.as_ref(), d.alpha.as_deref().and_then(flat).as_ref()).map(|()| i.is_some())
    }

    fn page(&mut self, image: Option<&Image>, alpha: Option<&Image>) -> std::io::Result<()> {
        let (mut things, mut draw) = (String::new(), String::new());
        if let Some(i) = image {
            let alpha = match alpha {
                Some(a) => format!("/SMask {} 0 R", self.image(a, "")?),
                None => String::new(),
            };
            let id = self.image(i, &alpha)?;
            things = format!("/XObject<</I {id} 0 R>>");
            // The first one counts for all. Often only some say it, and the pages would jump in size.
            let dpi = *self.dpi.get_or_insert(i.dpi.unwrap_or(96.0));
            let (a, b) = if i.turn > 4 { (i.height, i.width) } else { (i.width, i.height) };
            // No page can be larger than 14400.
            let scale = (72.0 / dpi).min(14400.0 / a.max(b) as f32);
            let (w, h) = ((a as f32 * scale).max(3.0), (b as f32 * scale).max(3.0));
            let m = match i.turn {
                2 => [-w, 0.0, 0.0, h, w, 0.0],
                3 => [-w, 0.0, 0.0, -h, w, h],
                4 => [w, 0.0, 0.0, -h, 0.0, h],
                5 => [0.0, -h, -w, 0.0, w, h],
                6 => [0.0, -h, w, 0.0, 0.0, h],
                7 => [0.0, h, w, 0.0, 0.0, 0.0],
                8 => [0.0, h, -w, 0.0, w, 0.0],
                _ => [w, 0.0, 0.0, h, 0.0, 0.0],
            };
            draw = format!("q {} cm /I Do Q", m.map(|n| n.to_string()).join(" "));
            (self.size, self.some) = ([w, h], true);
        }
        let draw = self.stream("", &[draw.as_bytes()])?;
        let [w, h] = self.size;
        let page = self.new_object(&format!("<</Type/Page/Parent {PAGES} 0 R/MediaBox[0 0 {w} {h}]/Resources<<{things}>>/Contents {draw} 0 R>>"))?;
        self.pages.push(page);
        Ok(())
    }

    fn image(&mut self, i: &Image, more: &str) -> std::io::Result<usize> {
        let (device, space) = match i.parts {
            1 => ("/DeviceGray", b"GRAY"),
            3 => ("/DeviceRGB", b"RGB "),
            _ => ("/DeviceCMYK", b"CMYK"),
        };
        let mut colors = device.to_string();
        // Anything else than sRGB would look wrong without its profile.
        if i.profile.get(16..20) == Some(space) && i.profile.get(36..40) == Some(b"acsp") && !i.profile.windows(8).any(|w| w == b"sRGB IEC") {
            if self.profile.0 != i.profile {
                let id = self.stream(&format!("/N {}/Alternate{device}", i.parts), &[&i.profile])?;
                self.profile = (i.profile.clone(), id);
            }
            colors = format!("[/ICCBased {} 0 R]", self.profile.1);
        }
        if let Some(p) = i.palette {
            colors = format!("[/Indexed{colors} {}<{}>]", p.len() / 3 - 1, hex(p));
        }
        let what = format!("/Type/XObject/Subtype/Image/Width {}/Height {}/BitsPerComponent {}/ColorSpace{colors}{}{more}", i.width, i.height, i.bits, i.more);
        self.stream(&what, &i.data)
    }

    fn end(&mut self, title: &str) -> std::io::Result<()> {
        let kids: Vec<String> = self.pages.iter().map(|p| format!("{p} 0 R")).collect();
        self.object(CATALOG, &format!("<</Type/Catalog/Pages {PAGES} 0 R/ViewerPreferences<</DisplayDocTitle true>>>>"))?;
        self.object(PAGES, &format!("<</Type/Pages/Count {}/Kids[{}]>>", kids.len(), kids.join(" ")))?;
        let title: Vec<u8> = title.encode_utf16().flat_map(|c| c.to_be_bytes()).collect();
        self.object(INFO, &format!("<</Title<FEFF{}>/Producer(Shorui)>>", hex(&title)))?;
        let (start, count) = (self.at, self.objects.len() + 1);
        let table: String = self.objects.iter().map(|at| format!("{at:010} 00000 n \n")).collect();
        self.write(format!("xref\n0 {count}\n0000000000 65535 f \n{table}trailer\n<</Size {count}/Root {CATALOG} 0 R/Info {INFO} 0 R>>\nstartxref\n{start}\n%%EOF\n").as_bytes())?;
        self.out.flush()
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect()
}

fn be16(b: &[u8], i: usize) -> Option<u32> {
    Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?) as u32)
}

fn be32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// What a picture says about its size, if it's likely to mean it: 72 is what programs write when
/// they don't know.
fn dpi(x: f32, y: f32) -> Option<f32> {
    ((x - y).abs() < 1.0 && (90.0..=2400.0).contains(&x)).then_some(x)
}

/// A JPEG as it is, if it's of a kind that every PDF reader knows.
fn jpeg(b: &[u8]) -> Option<Image<'_>> {
    if !b.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut out = Image { data: vec![b], bits: 8, turn: 1, ..Default::default() };
    let (mut i, mut adobe, mut jfif, mut names) = (2, None, false, &b[..0]);
    loop {
        while *b.get(i)? != 0xFF {
            i += 1;
        }
        while *b.get(i)? == 0xFF {
            i += 1;
        }
        let kind = b[i];
        i += 1;
        if matches!(kind, 0 | 1 | 0xD0..=0xD8) {
            continue;
        }
        if matches!(kind, 0xD9 | 0xDA) {
            break;
        }
        let s = b.get(i + 2..i + be16(b, i)? as usize)?;
        i += 2 + s.len();
        match kind {
            0xE0 if s.starts_with(b"JFIF\0") && s.len() >= 12 => {
                jfif = true;
                let (x, y) = (be16(s, 8)? as f32, be16(s, 10)? as f32);
                let unit = [0.0, 1.0, 2.54].get(s[7] as usize).copied().unwrap_or(0.0);
                out.dpi = dpi(x * unit, y * unit).or(out.dpi);
            }
            0xE1 if s.starts_with(b"Exif\0\0") => {
                let (turn, dpi) = exif(&s[6..]);
                (out.turn, out.dpi) = (turn, out.dpi.or(dpi));
            }
            0xE2 if s.starts_with(b"ICC_PROFILE\0") && s.len() > 14 && out.profile.len() < 8 << 20 => out.profile.extend(&s[14..]),
            0xEE if s.starts_with(b"Adobe") => adobe = s.get(11),
            0xC0..=0xC2 => {
                if *s.first()? != 8 {
                    return None;
                }
                (out.height, out.width, out.parts) = (be16(s, 1)?, be16(s, 3)?, *s.get(5)?);
                names = s;
            }
            // Arithmetic coding and other rare kinds.
            0xC3 | 0xC5..=0xCB | 0xCD..=0xCF => return None,
            _ => {}
        }
    }
    if out.width == 0 || out.height == 0 || !matches!(out.parts, 1 | 3 | 4) {
        return None;
    }
    out.more = "/Filter/DCTDecode".into();
    if out.parts == 3 && adobe.is_none() && !jfif && [6, 9, 12].map(|i| names.get(i).copied()) == [b'R', b'G', b'B'].map(Some) {
        out.more += "/DecodeParms<</ColorTransform 0>>";
    }
    // Photoshop writes CMYK the wrong way round, and everyone follows it.
    if out.parts == 4 && adobe.is_some() {
        out.more += "/Decode[1 0 1 0 1 0 1 0]";
    }
    Some(out)
}

/// How a picture is turned (1 to 8), and its resolution.
fn exif(b: &[u8]) -> (u8, Option<f32>) {
    let little = b.starts_with(b"II");
    let n = |i: usize, len: usize| {
        let b = b.get(i..i.checked_add(len)?)?;
        Some(b.iter().enumerate().fold(0usize, |n, (k, b)| n | (*b as usize) << (8 * if little { k } else { len - 1 - k })))
    };
    let (mut turn, mut x, mut y, mut unit) = (1, 0.0, 0.0, 1.0);
    let mut read = || {
        let start = n(4, 4)?;
        for e in (0..n(start, 2)?).map(|i| start + 2 + i * 12) {
            let ratio = || Some(n(n(e + 8, 4)?, 4)? as f32 / n(n(e + 8, 4)? + 4, 4)? as f32);
            match n(e, 2)? {
                0x112 => turn = n(e + 8, 2).filter(|t| (1..=8).contains(t)).unwrap_or(1) as u8,
                0x11A => x = ratio().unwrap_or(0.0),
                0x11B => y = ratio().unwrap_or(0.0),
                0x128 if n(e + 8, 2)? == 3 => unit = 2.54,
                _ => {}
            }
        }
        Some(())
    };
    read();
    (turn, dpi(x * unit, y * unit))
}

/// The parts of a PNG.
fn chunks(b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut i = if b.starts_with(b"\x89PNG\r\n\x1A\n") { 8 } else { b.len() };
    std::iter::from_fn(move || {
        let len = be32(b, i)? as usize;
        let (kind, rest) = b.get(i + 4..)?.split_at_checked(4)?;
        i += 12 + len;
        Some((kind, &rest[..len.min(rest.len())]))
    })
}

fn flat_dpi(b: &[u8]) -> Option<f32> {
    let (_, s) = chunks(b).find(|c| c.0 == b"pHYs")?;
    (s.get(8) == Some(&1)).then_some(())?;
    dpi(be32(s, 0)? as f32 * 0.0254, be32(s, 4)? as f32 * 0.0254)
}

/// A PNG as it is: a PDF packs pixels the same way, only not in several passes and not with
/// transparency.
fn flat(b: &[u8]) -> Option<Image<'_>> {
    let mut all = chunks(b);
    let head = all.next().filter(|c| c.0 == b"IHDR" && c.1.len() == 13)?.1;
    let (width, height, bits, kind) = (be32(head, 0)?, be32(head, 4)?, head[8], head[9]);
    let parts = if kind == 2 { 3 } else { 1 };
    let good = match kind {
        0 => matches!(bits, 1 | 2 | 4 | 8 | 16),
        2 => matches!(bits, 8 | 16),
        3 => matches!(bits, 1 | 2 | 4 | 8),
        _ => false,
    };
    if !good || head[10..] != [0, 0, 0] || !(1..=65_500).contains(&width) || !(1..=65_500).contains(&height) {
        return None;
    }
    let mut out = Image { width, height, parts: if kind == 3 { 3 } else { parts }, bits, turn: 1, dpi: flat_dpi(b), ..Default::default() };
    out.more = format!("/Filter/FlateDecode/DecodeParms<</Predictor 15/Colors {parts}/BitsPerComponent {bits}/Columns {width}>>");
    for (name, s) in all {
        match name {
            b"tRNS" => return None,
            b"PLTE" if kind == 3 => out.palette = Some(s).filter(|p| p.len() % 3 == 0 && (3..=768).contains(&p.len())),
            b"IDAT" => out.data.push(s),
            b"eXIf" => out.turn = exif(s).0,
            b"iCCP" => {
                let packed = s.iter().position(|c| *c == 0).and_then(|i| s.get(i + 2..)).unwrap_or_default();
                out.profile = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(packed, 8 << 20).unwrap_or_default();
            }
            b"IEND" => break,
            _ => {}
        }
    }
    (!out.data.is_empty() && (kind != 3 || out.palette.is_some())).then_some(out)
}

/// Any other picture, as one or two PNGs that `flat` can take.
struct Drawn {
    colors: Vec<u8>,
    alpha: Option<Vec<u8>>,
    turn: u8,
    profile: Vec<u8>,
}

impl Drawn {
    fn new(b: &[u8]) -> Option<Self> {
        const MOST: u64 = 600 << 20;
        let mut r = image::ImageReader::new(Cursor::new(b)).with_guessed_format().ok()?;
        let mut limits = image::Limits::default();
        (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(65_500), Some(65_500), Some(MOST));
        r.limits(limits);
        let mut d = r.into_decoder().ok()?;
        if d.total_bytes() > MOST || d.dimensions().0 == 0 || d.dimensions().1 == 0 {
            return None;
        }
        let turn = d.orientation().map_or(1, |o| o.to_exif());
        let profile = d.icc_profile().ok().flatten().unwrap_or_default();
        let img = image::DynamicImage::from_decoder(d).ok()?;
        let (w, h) = (img.width(), img.height());
        let mut alpha = None;
        if img.color().has_alpha() {
            let a: Vec<u8> = img.to_rgba8().pixels().map(|p| p.0[3]).collect();
            if a.iter().any(|a| *a < 255) {
                alpha = Some(pack(&a, w, h, ExtendedColorType::L8)?);
            }
        }
        let rgb = img.into_rgb8();
        let colors = if rgb.pixels().all(|p| p.0[0] == p.0[1] && p.0[1] == p.0[2]) {
            let grey: Vec<u8> = rgb.pixels().map(|p| p.0[0]).collect();
            pack(&grey, w, h, ExtendedColorType::L8)?
        } else {
            pack(&rgb, w, h, ExtendedColorType::Rgb8)?
        };
        Some(Self { colors, alpha, turn, profile })
    }
}

fn pack(pixels: &[u8], w: u32, h: u32, kind: ExtendedColorType) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    png::PngEncoder::new_with_quality(&mut out, png::CompressionType::Default, png::FilterType::Adaptive).write_image(pixels, w, h, kind).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_pictures_out() {
        let html = "<!DOCTYPE html><html><body><img src=\"data:image/png;base64,AAAA\" alt=\"a\"/>&lt;img src=\"data:image/png;base64,BBBB\"<img alt=\"b\" src=\"data:text/html;base64,CC\"><img src=\"data:image/gif;base64,DD";
        let (page, pictures) = unpack(html, "<title>T</title>");
        assert_eq!(page, html.replace("<html>", "<title>T</title><html>").replacen("data:image/png;base64,AAAA", "/1", 1));
        assert_eq!(pictures, [("image/png", "AAAA")]);
        assert_eq!(unpack("", "x").0, "x");
        assert_eq!(unpack("あいうえお", "x").0, "xあいうえお");
    }

    #[test]
    fn reads_exif() {
        let mut b = b"MM *                  2       2    ".to_vec();
        assert_eq!(exif(&b), (6, None));
        b.resize(0x32, 0);
        b.extend([0, 0, 1, 44, 0, 0, 0, 1]);
        assert_eq!(exif(&b), (6, Some(300.0)));
        for i in 0..b.len() {
            exif(&b[..i]);
        }
    }

    #[test]
    fn makes_a_pdf_of_pictures() {
        let out = std::env::temp_dir().join(format!("shorui-pictures-{}.pdf", std::process::id()));
        let grey = pack(&[0, 255, 255, 0], 2, 2, ExtendedColorType::L8).unwrap();
        let clear = pack(&[9, 9, 8, 0], 1, 1, ExtendedColorType::Rgba8).unwrap();
        let mut jpg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpg).encode_image(&image::RgbImage::new(960, 96)).unwrap();
        let all = [&jpg, &grey, &clear, &b"junk".to_vec(), &jpg[..9].to_vec(), &grey[..40].to_vec()].map(|b| Ok(Picture { bytes: b.as_slice().into(), mime: "" }));
        assert_eq!(pictures(all.into_iter(), "本", &out).unwrap(), [3, 4, 5]);
        let b = std::fs::read(&out).unwrap();
        assert!(b.windows(jpg.len()).any(|w| w == jpg));
        let text = String::from_utf8_lossy(&b);
        for what in ["/Count 6/", "/MediaBox[0 0 720 72]", "/Title<FEFF672C>", "/SMask", "/DeviceGray"] {
            assert!(text.contains(what), "{what}");
        }
        // Every object is where the table says.
        let table = b.windows(5).rposition(|w| w == b"xref
" ).and_then(|end| b[..end].windows(5).rposition(|w| w == b"xref
")).unwrap();
        let lines = String::from_utf8(b[table..].to_vec()).unwrap();
        for (id, l) in lines.lines().skip(3).take_while(|l| l.ends_with(" n ")).enumerate() {
            let at: usize = l[..10].parse().unwrap();
            assert!(b[at..].starts_with(format!("{} 0 obj
", id + 1).as_bytes()));
        }
        assert!(lines.contains(&format!("startxref
{table}
")));
        assert!(pictures([].into_iter(), "", &out).is_err() && !out.exists());
    }

    /// Not a test, but a way to run the real thing in a process of its own:
    /// `SHORUI_PDF="page.html|out.pdf|A4"` or a folder of pictures, then `to_pdf::tests::make --ignored`.
    #[test]
    #[ignore]
    fn make() {
        let what = std::env::var("SHORUI_PDF").unwrap();
        let [from, to, paper] = what.split('|').collect::<Vec<_>>()[..] else { panic!() };
        let start = Instant::now();
        let r = if Path::new(from).is_dir() {
            let mut all: Vec<_> = std::fs::read_dir(from).unwrap().map(|e| e.unwrap().path()).collect();
            all.sort();
            pictures(all.iter().map(|p| Ok(Picture { bytes: std::fs::read(p).unwrap().into(), mime: "" })), "絵 & (pictures)", Path::new(to)).map(drop)
        } else {
            let html = std::fs::read_to_string(from).unwrap();
            let paper = [Paper::A4, Paper::A5, Paper::Letter].into_iter().find(|p| format!("{p:?}") == paper).unwrap();
            print(&html, "本 & <title>", paper, Path::new(to), &Work { step: &|p| println!("{:.1} s: {p:.3}", start.elapsed().as_secs_f32()) })
        };
        println!("{r:?} after {:.1} s", start.elapsed().as_secs_f32());
    }
}
