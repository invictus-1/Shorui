//! One window for opened files. A PDF opened from Explorer while Shorui is running becomes a tab
//! there instead of starting a second Shorui. Started without a file, Shorui still opens another
//! window, for reading two things side by side.
//!
//! The first Shorui holds a named mutex and keeps a hidden "inbox" window. Later ones send it what
//! they were asked to open and leave.

use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc::{Receiver, Sender},
    },
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        System::{DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowExW, GetMessageW,
            GetWindowThreadProcessId, HWND_MESSAGE, IsIconic, MSG, RegisterClassW, SMTO_ABORTIFHUNG, SW_RESTORE,
            SendMessageTimeoutW, SetForegroundWindow, ShowWindowAsync, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COPYDATA,
            WNDCLASSW,
        },
    },
    core::{HSTRING, PCWSTR},
};

/// Asks the open window for its Settings page, in place of a file.
pub const SETTINGS: &str = "--settings";
const TAG: usize = 0x5368_6f72;
/// Far more than any list of files Windows can start a program with.
const MOST: u32 = 256 * 1024;

#[derive(PartialEq)]
pub enum Start {
    /// The running Shorui took it: nothing left to do here.
    Handed,
    /// The first window. It takes files from later ones and remembers the tabs.
    First,
    /// One more window.
    Extra,
}

/// What the inbox needs to pass things on. Set once, by the first window.
static INBOX: OnceLock<(Sender<PathBuf>, egui::Context)> = OnceLock::new();
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static CLOSED: AtomicBool = AtomicBool::new(false);

/// Portable copies and test runs with their own settings folder don't meet the real Shorui.
fn name() -> HSTRING {
    let own = crate::place::own().unwrap_or_default().into_os_string();
    let own: String = own.to_string_lossy().chars().filter(|c| c.is_alphanumeric()).collect();
    HSTRING::from(format!("Shorui-inbox-{}", &own.chars().rev().take(100).collect::<String>()))
}

/// Becomes the first window, if there is none. One more window doesn't hold on to the name: after the first has
/// closed, the next start would look for an inbox that isn't there.
fn claim(name: &HSTRING) -> Option<HANDLE> {
    let mutex = unsafe { CreateMutexW(None, false, name) };
    let taken = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let mutex = mutex.ok()?;
    if taken {
        let _ = unsafe { CloseHandle(mutex) };
        return None;
    }
    Some(mutex)
}

/// Finds out whether Shorui is already running, and if so hands it `wanted`.
pub fn start(wanted: &[OsString]) -> Start {
    let name = name();
    // Kept until the process ends.
    if claim(&name).is_some() {
        return Start::First;
    }
    if wanted.is_empty() {
        return Start::Extra;
    }
    let text: Vec<u16> = wanted.join(OsStr::new("\0")).encode_wide().collect();
    let data = COPYDATASTRUCT { dwData: TAG, cbData: (text.len() * 2) as u32, lpData: text.as_ptr() as _ };
    // Several files opened together start several Shoruis at once: wait for the first to get ready.
    for _ in 0..60 {
        if let Ok(inbox) = unsafe { FindWindowExW(Some(HWND_MESSAGE), None, &name, PCWSTR::null()) } {
            let mut took = 0usize;
            unsafe {
                let mut process = 0;
                GetWindowThreadProcessId(inbox, Some(&mut process));
                let _ = AllowSetForegroundWindow(process);
                let data = LPARAM(&raw const data as isize);
                SendMessageTimeoutW(inbox, WM_COPYDATA, WPARAM(0), data, SMTO_ABORTIFHUNG, 3000, Some(&mut took));
            }
            return if took == 1 { Start::Handed } else { Start::Extra };
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Start::Extra
}

/// Opens the inbox. What arrives goes to `to`.
pub fn listen(to: Sender<PathBuf>, ctx: egui::Context) {
    if INBOX.set((to, ctx)).is_err() {
        return;
    }
    std::thread::spawn(|| unsafe {
        let name = name();
        let Ok(module) = GetModuleHandleW(None) else { return };
        let class = WNDCLASSW {
            lpfnWndProc: Some(receive),
            hInstance: module.into(),
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&class);
        let (ex, style) = (WINDOW_EX_STYLE(0), WINDOW_STYLE(0));
        let made = CreateWindowExW(ex, &name, &name, style, 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(module.into()), None);
        if made.is_err() {
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    });
}

/// The window to bring to the front when something arrives.
pub fn set_window(hwnd: isize) {
    WINDOW.store(hwnd, Ordering::Relaxed);
}

/// This window is going: later Shoruis must open their files themselves.
pub fn close() {
    CLOSED.store(true, Ordering::Relaxed);
}

/// The files that came as this window was closing. They open in a new one, once this one has saved.
pub fn pass_on(inbox: &Receiver<PathBuf>, open: impl FnOnce(Vec<PathBuf>)) {
    let left: Vec<PathBuf> = inbox.try_iter().collect();
    if !left.is_empty() {
        open(left);
    }
}

#[test]
fn a_file_that_came_as_the_window_closed_is_not_lost() {
    let (to, inbox) = std::sync::mpsc::channel();
    pass_on(&inbox, |_| panic!("nothing came"));
    to.send(PathBuf::from("a.pdf")).unwrap();
    to.send(PathBuf::from("b.pdf")).unwrap();
    let mut opened = Vec::new();
    pass_on(&inbox, |files| opened = files);
    assert_eq!(opened, [PathBuf::from("a.pdf"), PathBuf::from("b.pdf")]);
}

unsafe extern "system" fn receive(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg != WM_COPYDATA {
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    // Windows has copied the sender's data into this process, as long as it says.
    let Some(data) = (unsafe { (l.0 as *const COPYDATASTRUCT).as_ref() }) else { return LRESULT(0) };
    let fits = data.dwData == TAG && !data.lpData.is_null() && data.cbData % 2 == 0 && data.cbData <= MOST;
    let Some((to, ctx)) = INBOX.get().filter(|_| fits && !CLOSED.load(Ordering::Relaxed)) else { return LRESULT(0) };
    let text = unsafe { std::slice::from_raw_parts(data.lpData as *const u16, data.cbData as usize / 2) };
    for part in text.split(|&c| c == 0).filter(|p| !p.is_empty()) {
        let _ = to.send(OsString::from_wide(part).into());
    }
    let window = HWND(WINDOW.load(Ordering::Relaxed) as _);
    if !window.is_invalid() {
        unsafe {
            if IsIconic(window).as_bool() {
                let _ = ShowWindowAsync(window, SW_RESTORE);
            }
            let _ = SetForegroundWindow(window);
        }
    }
    ctx.request_repaint();
    LRESULT(1)
}

#[test]
fn a_second_window_doesn_t_keep_the_place() {
    let name = HSTRING::from(format!("shorui-test-{}", std::process::id()));
    let first = claim(&name).unwrap();
    assert!(claim(&name).is_none());
    let _ = unsafe { CloseHandle(first) };
    // The second window is still open. The next start is the first again.
    let next = claim(&name).expect("the second window kept it");
    let _ = unsafe { CloseHandle(next) };
}
