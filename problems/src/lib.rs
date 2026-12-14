//! The problem log's place in Shorui: what may be noted, by whom, and the few questions to Windows that go
//! with it. The log itself is `problems.rs`; how several windows share it is in `problem_share.rs`.

// Unchanged in every app of the suite, so it keeps its own layout.
#[macro_use]
#[allow(clippy::all)]
#[rustfmt::skip]
mod problems;
mod problem_list;
mod problem_share;

pub use problem_list::Problem;
pub use problem_share::{another_crashed, clear, finish, keeper, list, note, set_on, start, Keeper};
pub use problems::{is_on, report, Detail, Shown};

use std::io::Error;

// ---- what could tell a kind of file -----------------------------------------------------
//
// An entry gives the line it was noted from. These are noted from here whatever the file was: the line in a
// source file about comics would tell that someone reads one.

/// A file couldn't be opened, whatever the reason. Not for one that is gone, or has a password.
pub fn unreadable() {
    note(Problem::Open, Detail::None);
}

/// A file or a change couldn't be written.
pub fn not_saved(e: &Error) {
    unfinished(e.into());
}

/// The same, when the reason isn't Windows'. Also for a change to a page, and a print.
pub fn not_made() {
    unfinished(Detail::None);
}

fn unfinished(why: Detail) {
    note(Problem::Save, why);
}

/// The PDF engine, which is loaded at every start. Android 5 can't have it, so there it is no problem.
pub fn no_engine() {
    if cfg!(windows) {
        note(Problem::Engine, Detail::None);
    }
}

/// Marks, notes or changes in a damaged file, which was set aside.
pub fn notes_damaged() {
    note(Problem::NotesDamaged, Detail::None);
}

/// Marks, notes or changes that couldn't be read just then.
pub fn notes_unread() {
    note(Problem::NotesRead, Detail::None);
}

/// Something failed in the page of the bookshelf and reader. It can only say where.
pub fn page_problem(line: u32, column: u32) {
    note(Problem::Page, if line == 0 { Detail::None } else { Detail::Page(line, column) });
}

/// What an answer of GitHub's other than "here it is" means.
pub fn answered(status: u16) {
    match status {
        403 | 429 => note(Problem::Limit, Detail::Http(status)),
        500..=599 => note(Problem::Web, Detail::Http(status)),
        _ => note(Problem::Answer, Detail::Http(status)),
    }
}

// ---- Windows ----------------------------------------------------------------------------

#[cfg(windows)]
pub use on_windows::*;

#[cfg(windows)]
mod on_windows {
    use std::ffi::c_void;

    /// Runs `start`, which starts a program or loads a library. If that file is damaged, Windows would show a
    /// box of its own and hold Shorui up until someone closes it. This way the start just fails.
    pub fn quietly<T>(start: impl FnOnce() -> T) -> T {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetThreadErrorMode(mode: u32, before: *mut u32) -> i32;
        }
        const FAIL_CRITICAL_ERRORS: u32 = 0x0001;
        const NO_OPEN_FILE_ERROR_BOX: u32 = 0x8000;
        let mut before = 0;
        let set = unsafe { SetThreadErrorMode(FAIL_CRITICAL_ERRORS | NO_OPEN_FILE_ERROR_BOX, &mut before) } != 0;
        let result = start();
        if set {
            unsafe { SetThreadErrorMode(before, std::ptr::null_mut()) };
        }
        result
    }

    /// Windows signs out or shuts down, and ends Shorui without its usual way out. Call on the window's thread.
    pub fn at_sign_out(hwnd: isize) {
        type SubclassProc = unsafe extern "system" fn(*mut c_void, u32, usize, isize, usize, usize) -> isize;
        #[link(name = "comctl32")]
        extern "system" {
            fn SetWindowSubclass(hwnd: *mut c_void, proc: SubclassProc, id: usize, data: usize) -> i32;
            fn DefSubclassProc(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> isize;
        }
        unsafe extern "system" fn heard(hwnd: *mut c_void, msg: u32, w: usize, l: isize, _: usize, _: usize) -> isize {
            const WM_ENDSESSION: u32 = 0x16;
            if msg == WM_ENDSESSION && w != 0 {
                crate::finish();
            }
            DefSubclassProc(hwnd, msg, w, l)
        }
        unsafe { SetWindowSubclass(hwnd as *mut c_void, heard, 0x5368, 0) };
    }

    /// Whether someone chose "Run as administrator". Not where Windows gives every program those rights.
    pub fn raised() -> bool {
        #[link(name = "advapi32")]
        extern "system" {
            fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
            fn GetTokenInformation(token: *mut c_void, what: i32, into: *mut c_void, room: u32, size: *mut u32) -> i32;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut c_void;
            fn CloseHandle(h: *mut c_void) -> i32;
        }
        const TOKEN_QUERY: u32 = 8;
        const TOKEN_ELEVATION_TYPE: i32 = 18;
        const FULL: i32 = 2;
        let (mut token, mut kind, mut size) = (std::ptr::null_mut(), 0i32, 0);
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return true;
            }
            let asked = GetTokenInformation(token, TOKEN_ELEVATION_TYPE, (&raw mut kind).cast(), 4, &mut size);
            CloseHandle(token);
            asked == 0 || kind == FULL
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::problem_list::{FILES, TELLING};

    #[test]
    fn the_version_is_the_apps() {
        for cargo in ["../Cargo.toml", "../installer/Cargo.toml"] {
            let text = std::fs::read_to_string(cargo).unwrap();
            assert!(text.contains(&format!("\nversion = \"{}\"", env!("CARGO_PKG_VERSION"))), "{cargo}");
        }
    }

    /// A line in one of them would tell what kind of file it was about.
    #[test]
    fn telling_files_note_nothing_themselves() {
        assert!(TELLING.iter().all(|t| FILES.contains(t)));
        let mut seen = 0;
        let mut look = vec![std::path::PathBuf::from("../src"), "../android/core/src".into()];
        while let Some(at) = look.pop() {
            if at.is_dir() {
                look.extend(std::fs::read_dir(at).unwrap().map(|e| e.unwrap().path()));
            } else if at.file_name().is_some_and(|n| TELLING.iter().any(|t| n == *t)) {
                let text = std::fs::read_to_string(&at).unwrap();
                assert!(!text.contains("note(Problem") && !text.contains("problems::note"), "{}", at.display());
                seen += 1;
            }
        }
        assert!(seen >= TELLING.len());
    }

    #[cfg(windows)]
    #[test]
    fn a_damaged_program_only_fails_to_start() {
        // The test's own start may have handed "no boxes" on already.
        #[link(name = "kernel32")]
        extern "system" {
            fn SetErrorMode(mode: u32) -> u32;
        }
        unsafe { SetErrorMode(0) };
        let file = std::env::temp_dir().join(format!("shorui-damaged-{}.exe", std::process::id()));
        std::fs::write(&file, b"MZ, and then nothing that could run").unwrap();
        let started = quietly(|| std::process::Command::new(&file).spawn().map(drop));
        std::fs::remove_file(&file).unwrap();
        assert!(started.is_err());
    }
}
