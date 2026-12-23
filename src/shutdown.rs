//! Windows signs out, restarts or shuts down. With unsaved changes Shorui asks it to wait, and its own window
//! asks about them. When Windows ends Shorui anyway, tabs, pages and the window's place are saved first.

use crate::words::tr;
use std::{
    ffi::c_void,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
};

use windows::core::{HSTRING, PCWSTR};

use crate::settings::Settings;

const WM_QUERYENDSESSION: u32 = 0x11;
const WM_ENDSESSION: u32 = 0x16;

static UNSAVED: AtomicBool = AtomicBool::new(false);
/// Windows asked, and the window doesn't know it yet.
static ASKED: AtomicBool = AtomicBool::new(false);
/// The window Windows was given a reason for.
static HELD: AtomicIsize = AtomicIsize::new(0);
static KEPT: Mutex<Option<Settings>> = Mutex::new(None);
/// Keeps what was done to a PDF on the shelf.
static SHELF: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);
static CTX: OnceLock<egui::Context> = OnceLock::new();

type SubclassProc = unsafe extern "system" fn(*mut c_void, u32, usize, isize, usize, usize) -> isize;
#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(hwnd: *mut c_void, heard: SubclassProc, id: usize, data: usize) -> i32;
    fn DefSubclassProc(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> isize;
}
#[link(name = "user32")]
unsafe extern "system" {
    fn ShutdownBlockReasonCreate(hwnd: *mut c_void, why: PCWSTR) -> i32;
    fn ShutdownBlockReasonDestroy(hwnd: *mut c_void) -> i32;
}

#[derive(PartialEq, Debug)]
enum Answer {
    /// Not now.
    Wait,
    /// It ends now: save what can be saved.
    Save,
    /// Nothing to do with Shorui.
    Pass,
}

fn answer(msg: u32, w: usize, unsaved: bool) -> Answer {
    match msg {
        WM_QUERYENDSESSION if unsaved => Answer::Wait,
        WM_ENDSESSION if w != 0 => Answer::Save,
        _ => Answer::Pass,
    }
}

/// Call on the window's thread, after `shorui_problems::at_sign_out`: what comes later hears it first.
pub fn listen(hwnd: isize, ctx: egui::Context) {
    unsafe extern "system" fn heard(hwnd: *mut c_void, msg: u32, w: usize, l: isize, _: usize, _: usize) -> isize {
        match answer(msg, w, UNSAVED.load(Ordering::Relaxed)) {
            Answer::Wait => {
                // What Windows shows under Shorui's name. It takes a copy.
                let why = HSTRING::from(tr("Unsaved changes in a PDF"));
                unsafe { ShutdownBlockReasonCreate(hwnd, PCWSTR(why.as_ptr())) };
                HELD.store(hwnd as isize, Ordering::Relaxed);
                ASKED.store(true, Ordering::Relaxed);
                if let Some(ctx) = CTX.get() {
                    ctx.request_repaint();
                }
                return 0;
            }
            Answer::Save => save(),
            Answer::Pass => {}
        }
        unsafe { DefSubclassProc(hwnd, msg, w, l) }
    }
    let _ = CTX.set(ctx);
    unsafe { SetWindowSubclass(hwnd as *mut c_void, heard, 0x5369, 0) };
}

pub fn save() {
    if let Some(mut s) = KEPT.lock().ok().and_then(|mut k| k.take()) {
        s.save();
    }
    if let Some(keep) = SHELF.lock().ok().as_deref().and_then(Option::as_ref) {
        keep();
    }
}

/// What else is saved then.
pub fn shelf(keep: impl Fn() + Send + 'static) {
    if let Ok(mut s) = SHELF.lock() {
        *s = Some(Box::new(keep));
    }
}

/// What to save when Windows ends Shorui. The window itself can't be asked then: it may be waiting for a dialog.
pub fn keep(settings: Settings) {
    if let Ok(mut k) = KEPT.lock() {
        *k = Some(settings);
    }
}

pub fn set_unsaved(on: bool) {
    UNSAVED.store(on, Ordering::Relaxed);
}

/// Whether Windows was told to wait since the last call.
pub fn asked() -> bool {
    ASKED.swap(false, Ordering::Relaxed)
}

/// The question was answered, or there is nothing to ask about any more. Call on the window's thread.
pub fn answered() {
    if ASKED.load(Ordering::Relaxed) {
        return; // it hasn't been shown yet
    }
    let hwnd = HELD.swap(0, Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { ShutdownBlockReasonDestroy(hwnd as *mut c_void) };
    }
}

/// For tests: whether Windows would be told to wait, whether it was given a reason, and as if it had asked.
#[cfg(test)]
pub fn holds() -> bool {
    UNSAVED.load(Ordering::Relaxed)
}

#[cfg(test)]
pub fn reason() -> bool {
    HELD.load(Ordering::Relaxed) != 0
}

#[cfg(test)]
pub fn pretend() {
    HELD.store(-1, Ordering::Relaxed);
    ASKED.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unsaved_changes_hold_it_up() {
        assert_eq!(answer(WM_QUERYENDSESSION, 0, true), Answer::Wait);
        assert_eq!(answer(WM_QUERYENDSESSION, 0, false), Answer::Pass);
        // Called off (0), and then for real.
        assert_eq!(answer(WM_ENDSESSION, 0, true), Answer::Pass);
        assert_eq!(answer(WM_ENDSESSION, 1, true), Answer::Save);
        assert_eq!(answer(WM_ENDSESSION, 1, false), Answer::Save);
        assert_eq!(answer(0x10, 0, true), Answer::Pass);
    }

    #[test]
    fn the_shelf_is_kept_too() {
        let (tell, told) = std::sync::mpsc::channel();
        shelf(move || {
            let _ = tell.send(());
        });
        save();
        assert!(told.try_recv().is_ok());
    }
}
