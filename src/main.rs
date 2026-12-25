#![cfg_attr(not(any(debug_assertions, test)), windows_subsystem = "windows")]

mod app;
mod cache_guard;
mod books;
mod convert;
mod crop;
mod draw;
mod fill_in;
mod menu;
mod neural;
mod ocr;
mod print;
mod problem_page;
mod redact_page;
mod render;
mod settings;
mod shutdown;
mod single;
#[cfg(test)]
mod testing;
mod theme;
mod updates;
mod window;
mod words;
#[cfg(test)]
mod words_list;

use std::{ffi::OsString, path::PathBuf, time::Instant};

/// The same words as in Seikatsu and in Shorui's setup.
fn normal_start() {
    use windows::{Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MessageBoxW}, core::{HSTRING, w}};
    let text = words::tr("Close this window and open Shorui normally, without Run as administrator. This also applies to setup and removal.");
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Shorui"), MB_ICONINFORMATION) };
}

fn main() -> eframe::Result {
    let t0 = Instant::now();
    if std::env::args_os().nth(1).is_some_and(|a| a == "--convert") {
        // Deeply nested documents need room.
        let work = std::thread::Builder::new().stack_size(256 << 20).spawn(|| convert::work::run(std::env::args_os().skip(2).collect()));
        std::process::exit(work.ok().and_then(|w| w.join().ok()).unwrap_or(3));
    }
    // Shorui works with this user's own files. With an administrator's rights, any program of theirs could use it
    // to reach further than it may itself.
    if shorui_problems::raised() {
        words::speak(None);
        normal_start();
        return Ok(());
    }
    // A thread reading a damaged book may fail, and the book is refused. Any other panic ends
    // Shorui on the spot.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        if std::thread::current().name() != Some(books::THREAD) {
            std::process::abort();
        }
    }));
    let (options, files): (Vec<OsString>, Vec<OsString>) =
        std::env::args_os().skip(1).partition(|a| a.as_encoded_bytes().starts_with(b"--"));
    let mut files: Vec<PathBuf> =
        files.into_iter().map(PathBuf::from).map(|f| std::path::absolute(&f).unwrap_or(f)).collect();
    let show_settings = options.iter().any(|o| o == single::SETTINGS);
    let testing = std::env::var_os("SHORUI_SELFTEST").is_some();
    let mut first = false;
    if !testing {
        let mut wanted: Vec<OsString> = files.iter().map(|f| f.clone().into()).collect();
        if show_settings {
            wanted.push(single::SETTINGS.into());
        }
        match single::start(&wanted) {
            single::Start::Handed => return Ok(()),
            start => first = start == single::Start::First,
        }
    }
    // From here on this is a window of its own. Not in the converter's helper above, which is ended and
    // brought down on purpose: the window it works for sees how it went. The hook above still has the last word.
    let ended_badly = !testing
        && problem_folder().is_some_and(|dir| shorui_problems::start(&dir, || std::thread::current().name() == Some(books::THREAD)));
    if !testing {
        std::thread::spawn(|| updates::sweep(&std::env::temp_dir()));
    }
    let saved = settings::Settings::load();
    saved.speak();
    let books: Vec<PathBuf> = files.extract_if(.., |f| books::is_book(f)).collect();
    let restored = files.is_empty() && books.is_empty() && first && saved.restore_session;
    if restored {
        // Nothing asked for: bring back the tabs from last time.
        files = saved.session.iter().map(|s| s.0.clone()).collect();
    }
    // A neural OCR removal started last time finishes before anything can load its files.
    neural::finish_removal();
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Shorui")
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([560.0, 360.0])
            .with_drag_and_drop(true)
            .with_icon(egui::IconData { rgba: include_bytes!("../assets/icon-64.rgba").to_vec(), width: 64, height: 64 }),
        ..Default::default()
    };
    // Start PDFium and begin opening the files before the window exists, so the two overlap.
    let ctx = egui::Context::default();
    let (to_app, inbox) = std::sync::mpsc::channel();
    if first {
        single::listen(to_app, ctx.clone());
    }
    let gens = std::sync::Arc::new(render::Gens::default());
    gens.ocr.store(saved.ocr, std::sync::atomic::Ordering::Relaxed);
    gens.night.store(saved.night, std::sync::atomic::Ordering::Relaxed);
    let engine = match std::env::var("SHORUI_OCR_ENGINE").ok().and_then(|k| ocr::Kind::from_key(&k)) {
        Some(k) => k,
        None => saved.ocr_engine,
    };
    let (req, resp) = render::spawn(ctx.clone(), gens.clone(), engine);
    for (i, path) in files.iter().enumerate() {
        let _ = req.send(render::Req::Open { id: i as u64 + 1, path: path.clone(), password: None });
    }

    let ended = eframe::run_native_ext(
        "Shorui",
        native,
        Some(ctx),
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, app::Launch { files, books, restored, first, show_settings, inbox, ended_badly }, t0, gens, req, resp)))),
    );
    if ended.is_err() {
        shorui_problems::note(shorui_problems::Problem::Window, shorui_problems::Detail::None);
    }
    shorui_problems::finish();
    ended
}

/// Where the list of problems is, beside what else stays on this PC. The uninstaller knows it too.
fn problem_folder() -> Option<PathBuf> {
    // As for the settings: a portable copy, or a test run.
    match std::env::var_os("SHORUI_CONFIG_DIR") {
        Some(dir) => Some(PathBuf::from(dir)),
        None => Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Shorui")),
    }
}
