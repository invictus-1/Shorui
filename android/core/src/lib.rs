// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Shorui for Android: the native half. The book engine is the one of the Windows app (src/books);
//! here is only what connects it to the app (Native.kt).

// Its place on Windows is taken by a stand-in: there is no text recognition here.
mod ocr;
mod refused;
#[allow(dead_code)]
#[path = "../../../src/render.rs"]
mod render;
mod settings;
#[path = "../../../src/words.rs"]
mod words;

/// Documents for the shelf. What the converter writes isn't offered here yet.
#[allow(dead_code)]
#[path = "../../../src/convert/mod.rs"]
mod convert;

// Some of it is only for the window on Windows.
#[allow(dead_code)]
mod books {
    #[path = "../../../../src/books/book.rs"]
    pub mod book;
    #[path = "../../../../src/books/comic.rs"]
    mod comic;
    #[path = "../../../../src/books/edit.rs"]
    mod edit;
    #[path = "../../../../src/books/epub.rs"]
    pub mod epub;
    #[path = "../files.rs"]
    pub mod files;
    #[path = "../../../../src/books/kindle.rs"]
    pub mod kindle;
    #[path = "../../../../src/books/library.rs"]
    pub mod library;
    #[path = "../../../../src/books/mobi.rs"]
    mod mobi;
    #[path = "../../../../src/books/pdf.rs"]
    mod pdf;
    #[path = "../../../../src/books/serve.rs"]
    pub mod serve;
    #[path = "../../../../src/books/text.rs"]
    pub mod text;
    #[path = "../../../../src/books/xml.rs"]
    pub mod xml;
    #[path = "../../../../src/books/zip.rs"]
    pub mod zip;

    pub const THREAD: &str = "books";
}

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        mpsc::{Receiver, channel},
    },
};

use books::{
    book,
    serve::{Answer, Ask, Shared, Wish, fail, serve},
};
use jni::{
    JNIEnv,
    objects::{JByteArray, JClass, JString},
    sys::{jboolean, jbyteArray, jint, jstring},
};
use serde_json::{Value, json};
use shorui_problems::{self as problems, Detail, Problem};
use words::tr;

struct App {
    shared: Arc<Shared>,
    wishes: Mutex<Receiver<Wish>>,
    /// Where copies of added books are, each in a folder of its own.
    own: PathBuf,
}

static APP: OnceLock<App> = OnceLock::new();

fn text(env: &mut JNIEnv, s: &JString) -> Option<String> {
    env.get_string(s).ok().map(|s| s.into())
}

/// Books are read on a thread of their own, with room for deeply nested ones. One that makes it
/// panic is refused. The problem log hears of that as of any file that can't be read.
fn apart<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let run = move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| problems::unreadable()).ok();
    std::thread::Builder::new().name(books::THREAD.into()).stack_size(8 << 20).spawn(run).ok()?.join().ok()?
}

/// A panic on this thread is caught by `apart`, and so no crash.
fn caught() -> bool {
    std::thread::current().name() == Some(books::THREAD)
}

/// `data`: the app's own folder. `own`: where copies of added books are, each in a folder of its own.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_invictus1_shorui_Native_start(mut env: JNIEnv, class: JClass, data: JString, own: JString) {
    let (Some(data), Some(own)) = (text(&mut env, &data), text(&mut env, &own)) else { return };
    if APP.get().is_some() || !books::files::init(&mut env, class) {
        return;
    }
    // Android ends apps without telling them, so there is no notice of that here, and no `finish`.
    problems::start(Path::new(&data), caught);
    let (send, wishes) = channel();
    let shared = Shared::new(PathBuf::from(data).join("books"), move |w| {
        let _ = send.send(w);
    });
    // Says so when a PDF is opened, if it can't run here (before Android 6).
    let _ = std::thread::Builder::new().spawn(|| render::spawn(egui::Context, Default::default(), ocr::Kind::None).1.iter().for_each(drop));
    let s = shared.clone();
    if APP.set(App { shared, wishes: Mutex::new(wishes), own: PathBuf::from(&own) }).is_ok() {
        let t = s.clone();
        if apart(move || t.library.tidy(own.into())) == Some(true) {
            // Reading them takes a while, and the shelf can be used meanwhile.
            let _ = std::thread::Builder::new().spawn(move || {
                apart(move || s.library.put_back(settings::now(), || s.wish(Wish::Event(json!({"type": "shelf"})))))
            });
        }
    }
}

/// Answers the page. A line of JSON with the code, the kind of file and the rules, then the file.
/// `api` is what our own page sent along, or null.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_invictus1_shorui_Native_serve(mut env: JNIEnv, _: JClass, path: JString, query: JString, api: JByteArray) -> jbyteArray {
    let none = std::ptr::null_mut();
    let Some(app) = APP.get() else { return none };
    let Some(path) = text(&mut env, &path) else { return none };
    let query = if query.is_null() { None } else { text(&mut env, &query) };
    let body = if api.is_null() { None } else { env.convert_byte_array(&api).ok() };
    let s = app.shared.clone();
    let a: Answer = if let ("/api/problems", Some(wish)) = (path.as_str(), &body) { problem_page(wish) } else { apart(move || serve(&s, &Ask { path: &path, query: query.as_deref(), api: body.as_deref() })).unwrap_or_else(|| fail(tr(book::DAMAGED))) };
    let headers: serde_json::Map<String, Value> = a.headers().into_iter().map(|(k, v)| (k.to_string(), v.into())).collect();
    let mut out = json!({"code": a.code, "mime": a.mime, "headers": headers}).to_string().into_bytes();
    out.push(b'\n');
    out.extend_from_slice(&a.bytes);
    env.byte_array_from_slice(&out).map_or(none, |b| b.into_raw())
}

/// The page Settings, Problems (ui/shelf.js): does what it wants, and tells how the list is now.
/// Only our own page gets here, as with everything that comes with a body.
fn problem_page(wish: &[u8]) -> Answer {
    let wish: Value = serde_json::from_slice(wish).unwrap_or_default();
    let done = match wish["do"].as_str() {
        Some("clear") => problems::clear(),
        Some("on") => problems::set_on(true),
        Some("off") => problems::set_on(false),
        _ => true,
    };
    // The list first: it reads the file again if that failed before, and so decides what is on.
    let list: Vec<Value> = problems::list()
        .into_iter()
        .map(|e| json!({"when": e.when, "version": e.version, "place": tr(e.place), "what": tr(e.what), "fix": tr(e.fix), "code": e.code, "detail": e.detail, "spot": e.spot, "times": e.times}))
        .collect();
    let mut a = fail("");
    a.code = 200;
    a.bytes = json!({"done": done, "on": problems::is_on(), "list": list, "report": problems::report()}).to_string().into_bytes().into();
    a
}

/// What only Kotlin can know of. It gives a number of `Problem`'s, and GitHub's answer or 0: never a text.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_invictus1_shorui_Native_problem(_: JNIEnv, _: JClass, code: jint, answer: jint) {
    use Problem::*;
    let known = [Crash, PageStart, PageStopped, Open, Save, Reach, Answer, UpdateDownload, UpdateSave, UpdateRefused, UpdateStart, Clipboard];
    let Some(problem) = known.into_iter().find(|p| *p as jint == code) else { return };
    let answer = u16::try_from(answer).ok().filter(|a| (100..=599).contains(a));
    match (problem, answer) {
        (Open, _) => problems::unreadable(),
        (Save, _) => problems::not_made(),
        // Limited, or down for now. Anything else says what it was asked for.
        (_, Some(a @ (403 | 429 | 500..))) => problems::answered(a),
        (_, a) => problems::note(problem, a.map_or(Detail::None, Detail::Http)),
    }
}

/// The words in the language that counts, as the page gets them: `{"lang", "table", "en"}`. `tag` is the phone's
/// language ("de-AT"), which counts unless another one was chosen. For Kotlin's own texts; it's asked first of all,
/// and again when the phone's language changes.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_invictus1_shorui_Native_words(mut env: JNIEnv, _: JClass, tag: JString) -> jstring {
    words::phone_speaks(&text(&mut env, &tag).unwrap_or_default());
    match APP.get() {
        Some(app) => app.shared.speak(),
        None => words::speak(None),
    }
    env.new_string(words::json(words::lang())).map_or(std::ptr::null_mut(), |s| s.into_raw())
}

/// Waits for the next thing the page or the engine wants, as JSON.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_invictus1_shorui_Native_next(env: JNIEnv, _: JClass) -> jstring {
    let none = std::ptr::null_mut();
    let Some(app) = APP.get() else { return none };
    let Ok(w) = app.wishes.lock().unwrap_or_else(|e| e.into_inner()).recv() else { return none };
    let v = match w {
        Wish::Event(e) => json!({"do": "event", "event": e}),
        Wish::Ready => json!({"do": "ready"}),
        Wish::AddFiles => json!({"do": "files"}),
        Wish::AddFolder => json!({"do": "folder"}),
        Wish::Title(t) => json!({"do": "title", "title": t}),
        Wish::FullScreen(on) => json!({"do": "full", "on": on}),
        Wish::SaveNotes(name, text) => json!({"do": "notes", "name": name, "text": text}),
        Wish::SaveFile { file, name, print } => json!({"do": "file", "file": file, "name": name, "print": print}),
        Wish::Insert(at) => json!({"do": "insert", "at": at}),
        Wish::Link(url) => json!({"do": "link", "url": url}),
        Wish::Other(v) => v,
        Wish::Key(_) | Wish::Dropped(_) | Wish::Broken => json!({"do": ""}),
    };
    env.new_string(v.to_string()).map_or(none, |s| s.into_raw())
}

/// Adds files (one a line), and opens the last of them when `read`. Takes as long as it takes.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_invictus1_shorui_Native_add(mut env: JNIEnv, _: JClass, files: JString, read: jboolean) {
    let (Some(app), Some(files)) = (APP.get(), text(&mut env, &files)) else { return };
    let s = app.shared.clone();
    apart(move || add(&s, &app.own, &files.lines().map(PathBuf::from).collect::<Vec<_>>(), read != 0));
}

/// Puts these copies in `own` on the shelf. The ones refused for good are taken away again.
fn add(s: &Shared, own: &Path, files: &[PathBuf], read: bool) {
    s.add(files, read);
    let shelf = s.library.shelf().books;
    for f in files.iter().filter(|f| !shelf.iter().any(|b| b.path == **f)) {
        refused::clear(own, f, || on_shelf(s, f), broken);
    }
}

/// Whether a book on the shelf is this file, also one that was taken off. `None` if the list is damaged, older than
/// it should be, or still waits for books it lost.
fn on_shelf(s: &Shared, file: &Path) -> Option<bool> {
    let (shelf, trouble) = s.library.compare();
    trouble.is_none().then(|| shelf.books.iter().any(|b| b.path == file))
}

/// Whether this file is refused for what is in it. One with a password or copy protection isn't broken, and one that
/// brings the engine down may be fine for a later Shorui.
fn broken(file: &Path) -> bool {
    let why = std::panic::catch_unwind(|| book::open(file).err()).ok().flatten();
    why.is_some_and(|w| [book::DAMAGED, "This file is damaged or isn't what its name says.", "It isn't a PDF, or it is damaged."].iter().any(|k| words::is(&w, k)))
}

/// Puts a PDF into the open one, before page `at`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_invictus1_shorui_Native_insert(mut env: JNIEnv, _: JClass, file: JString, at: jint) {
    let (Some(app), Some(file)) = (APP.get(), text(&mut env, &file)) else { return };
    let s = app.shared.clone();
    apart(move || s.insert(Path::new(&file), at.max(0) as u32));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_invictus1_shorui_Native_addFolder(mut env: JNIEnv, _: JClass, folder: JString) {
    let (Some(app), Some(folder)) = (APP.get(), text(&mut env, &folder)) else { return };
    let s = app.shared.clone();
    apart(move || s.add_folder(folder.into()));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The engine as it is: a broken book is refused and leaves nothing that could come back with a damaged list.
    #[test]
    fn a_refused_book_leaves_no_copy() {
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("shorui-add-{stamp}"));
        let own = dir.join("own");
        let copy = |name: &str, text: &str| {
            let folder = own.join(name.replace('.', "-"));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(name), text).unwrap();
            folder.join(name)
        };
        let s = Shared::new(dir.join("books"), |_| {});
        let good = copy("Good.txt", "A lantern on the road.");
        let broken = ["Broken.epub", "Broken.fb2", "Broken.mobi", "Broken.docx"].map(|n| copy(n, "not a book"));
        add(&s, &own, &[vec![good.clone()], broken.to_vec()].concat(), false);
        for f in &broken {
            assert!(!f.parent().unwrap().exists(), "{f:?}");
        }
        // Taken off the shelf, it is still a book's file.
        s.library.change(|l| l.books[0].hidden = true).unwrap();
        add(&s, &own, &[copy("Again.epub", "not a book")], false);
        assert_eq!(std::fs::read_to_string(&good).unwrap(), "A lantern on the road.");
        assert_eq!(std::fs::read_dir(&own).unwrap().count(), 1);
        // With a damaged list nothing is certain.
        std::fs::write(dir.join("books").join("shelf.json"), "{").unwrap();
        let late = copy("Late.epub", "not a book");
        add(&s, &own, std::slice::from_ref(&late), false);
        assert!(late.is_file() && good.is_file());
    }
}
