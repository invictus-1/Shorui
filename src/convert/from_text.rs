//! RTF, HTML, Markdown, plain text and CSV.

use std::{collections::HashMap, path::Path};

use super::doc::Doc;

mod css;
mod html;
mod markdown;
pub(super) mod parts;
pub use parts::LOCKED;
mod rtf;
pub(crate) mod simple;
mod soup;

pub(super) use html::numeral;
pub(super) use rtf::{encoding, read as read_rtf};
use parts::{decode, finish, read, safely};

/// Pictures in RTF take twice their size, and more.
const MOST_RTF: u64 = 512 << 20;
const MOST_HTML: u64 = 128 << 20;
const MOST_TEXT: u64 = 48 << 20;

/// What a file really is, when it isn't what its name says: RTF and web pages are often called
/// ".doc" or ".xls".
pub(super) fn by_content(b: &[u8], path: &Path) -> Option<Result<Doc, String>> {
    let head = String::from_utf8_lossy(&b[..b.len().min(2000)]).to_lowercase();
    let t = head.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with("{\\rtf") {
        return Some(rtf::read(b).and_then(|d| finish(d, path)));
    }
    if html::is_archive(b) {
        return Some(html::archive(b, path));
    }
    let wide = b.starts_with(&[0xff, 0xfe]) && b.get(2) == Some(&b'<');
    let page = t.starts_with('<') && ["<html", "<!doctype html", "<head", "<body", "<table", "<meta", "<div", "<p"].iter().any(|s| t.contains(s));
    (page || wide).then(|| html::page(&html::decode(b), &HashMap::new(), path))
}

pub fn rtf(path: &Path) -> Result<Doc, String> {
    safely(|| {
        let b = read(path, MOST_RTF)?;
        if b.starts_with(b"PK") || b.starts_with(&[0xd0, 0xcf]) {
            return super::from_office::any(path);
        }
        by_content(&b, path).unwrap_or_else(|| finish(rtf::read(&b)?, path))
    })
}

/// Real-world tag soup. Pictures only from data: addresses, or from inside a web archive.
pub fn html(path: &Path) -> Result<Doc, String> {
    safely(|| {
        let b = read(path, MOST_HTML)?;
        by_content(&b, path).unwrap_or_else(|| html::page(&html::decode(&b), &HashMap::new(), path))
    })
}

pub fn markdown(path: &Path) -> Result<Doc, String> {
    safely(|| html::page(&markdown::to_html(&decode(&read(path, MOST_TEXT)?)), &HashMap::new(), path))
}

pub fn text(path: &Path) -> Result<Doc, String> {
    safely(|| finish(simple::text(&decode(&read(path, MOST_TEXT)?)), path))
}

pub fn csv(path: &Path) -> Result<Doc, String> {
    safely(|| finish(simple::csv(&decode(&read(path, MOST_HTML)?))?, path))
}
