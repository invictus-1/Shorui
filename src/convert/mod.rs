//! Turns one kind of document into another. All of it happens on this PC.
//!
//! The window starts Shorui a second time for it (`shorui --convert <from> <to>`), so a damaged file
//! that brings a conversion down takes nothing else with it.

pub mod doc;
pub mod from_book;
pub mod from_office;
#[cfg(windows)]
pub mod from_pdf;
pub mod from_text;
pub mod kinds;
pub mod read;
pub mod to_book;
#[cfg(windows)]
pub mod to_office;
#[cfg(windows)]
pub mod to_pdf;
pub mod to_text;
#[cfg(windows)]
pub mod window;
#[cfg(windows)]
pub mod work;

use std::path::{Path, PathBuf};

/// Where something is made before it gets its name, so half a file never looks like a whole one.
pub fn part(to: &Path) -> PathBuf {
    let mut p = to.as_os_str().to_os_string();
    p.push(".part");
    p.into()
}

/// A name nothing else has yet: "Book", "Book (2)" and so on.
pub fn free(path: &Path) -> PathBuf {
    let end = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = name.strip_suffix(&end).unwrap_or(&name);
    (1..).map(|n| if n == 1 { path.to_path_buf() } else { path.with_file_name(format!("{stem} ({n}){end}")) }).find(|p| !p.exists() && !part(p).exists()).expect("numbers don't run out")
}
