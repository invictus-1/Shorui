//! What every kind of book looks like to the reader: chapters in order, contents, and files.

use std::path::Path;

use serde::Serialize;

#[derive(Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Text that fits itself to the window.
    Flow,
    /// Pages with a fixed size, as web pages (manga and picture books in EPUB).
    Fixed,
    /// Pages that are pictures.
    Images,
    /// A PDF, which has a view of its own (pdf.rs).
    Pdf,
}

#[derive(Serialize, Clone, Debug)]
pub struct Chapter {
    pub href: String,
    /// Bytes, as a measure of how far through the book it is.
    pub size: u64,
    /// "left", "right" or "center" in fixed pages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spread: Option<&'static str>,
    /// Only links lead here. These come last.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub aside: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct Toc {
    pub title: String,
    pub href: String,
    pub depth: u8,
}

#[derive(Default, Clone, Debug)]
pub struct Meta {
    pub title: String,
    pub author: String,
    pub language: String,
    pub series: String,
    pub number: f32,
}

pub struct File {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

/// Where a book's files come from.
pub trait Source: Send + Sync {
    fn get(&self, href: &str) -> Option<File>;
}

pub struct Book {
    pub meta: Meta,
    pub kind: Kind,
    pub spine: Vec<Chapter>,
    pub toc: Vec<Toc>,
    /// Pages turn from right to left.
    pub rtl: bool,
    /// Meant to be read in vertical lines, though the file itself can't say so.
    pub vertical: bool,
    pub cover: Option<String>,
    pub source: Box<dyn Source>,
}

pub const PROTECTED: &str = "This book is copy-protected (DRM), so only the shop's own app can open it.";
pub const GONE: &str = "The file isn't there any more. If it was moved, add it again: your place and notes come back.";
pub const DAMAGED: &str = "This file is damaged or isn't really a book.";

/// Files that can be books, by the end of their name.
pub const KINDS: [&str; 9] = ["epub", "azw3", "mobi", "azw", "prc", "cbz", "fb2", "fbz", "txt"];

/// What else the shelf takes: PDFs and documents, which the PDF side and the converter know too.
pub const PAPERS: [&str; 21] = [
    "pdf", "docx", "docm", "doc", "odt", "rtf", "pptx", "pptm", "odp", "xlsx", "xlsm", "xls", "ods", "csv", "tsv", "html", "htm", "xhtml", "md", "markdown", "log",
];

/// A file for the shelf, by the end of its name.
pub fn format(path: &Path) -> Option<&'static str> {
    book_format(path).or_else(|| {
        let name = path.file_name()?.to_string_lossy().to_lowercase();
        let ext = name.rsplit_once('.')?.1;
        PAPERS.into_iter().find(|f| *f == ext)
    })
}

/// The same, for real books only.
pub fn book_format(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    if name.ends_with(".fb2.zip") {
        return Some("fbz");
    }
    let ext = name.rsplit_once('.')?.1;
    KINDS.into_iter().find(|f| *f == ext)
}

pub fn open(path: &Path) -> Result<Book, String> {
    if !super::files::exists(path) {
        return Err(GONE.into());
    }
    let mut book = match format(path) {
        Some("epub") => super::epub::open(path),
        Some("cbz") => super::comic::open(path),
        Some("fb2" | "fbz") => super::text::open_fb2(path),
        Some("txt") => super::text::open_txt(path),
        Some("pdf") => super::pdf::book(path),
        Some(f) if PAPERS.contains(&f) => crate::convert::read::book(path),
        Some(_) => super::mobi::open(path),
        None => Err("Shorui doesn't know this kind of book.".into()),
    }?;
    book.spine.truncate(50_000);
    if book.spine.iter().all(|c| c.aside) {
        return Err(DAMAGED.into());
    }
    if book.meta.title.is_empty() {
        book.meta.title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    }
    for s in [&mut book.meta.title, &mut book.meta.author, &mut book.meta.series] {
        *s = s.chars().take(300).collect();
    }
    book.meta.language = book.meta.language.chars().take(35).collect();
    Ok(book)
}

/// What a file inside a book is served as. Never a script.
pub fn mime(href: &str) -> &'static str {
    match href.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "xhtml" | "html" | "htm" | "xml" => "application/xhtml+xml",
        "css" => "text/css",
        "jpg" | "jpeg" | "jpe" | "jfif" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "mp3" => "audio/mpeg",
        "m4a" | "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// `href` as seen from the file `base`, without "./" and "../".
pub fn resolve(base: &str, href: &str) -> String {
    let mut parts: Vec<&str> = match href.strip_prefix('/') {
        Some(_) => Vec::new(),
        None => base.rsplit_once('/').map_or(Vec::new(), |b| b.0.split('/').collect()),
    };
    for p in href.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// "%20" and the like back to what they stand for.
pub fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten();
        match hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()) {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Text in whatever encoding it turns out to be.
pub fn decode(bytes: &[u8]) -> String {
    if let Some((enc, _)) = encoding_rs::Encoding::for_bom(bytes) {
        return enc.decode_with_bom_removal(bytes).0.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    // An XML file may name its encoding in the first line.
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]).to_lowercase();
    if let Some((_, r)) = head.split_once("encoding=") {
        let label: String = r.trim_start_matches(['"', '\'']).chars().take_while(|c| !matches!(c, '"' | '\'' | '?' | '>')).collect();
        if let Some(enc) = encoding_rs::Encoding::for_label(label.trim().as_bytes()) {
            return enc.decode(bytes).0.into_owned();
        }
    }
    for enc in [encoding_rs::SHIFT_JIS, encoding_rs::EUC_JP, encoding_rs::GB18030] {
        let (s, bad) = enc.decode_without_bom_handling(bytes);
        let mut kana = s.chars().filter(|c| ('\u{3041}'..='\u{30fe}').contains(c));
        if !bad && (kana.nth(5).is_some() || enc == encoding_rs::GB18030 && s.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).count() * 3 > s.chars().count()) {
            return s.into_owned();
        }
    }
    encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(resolve("OEBPS/text/a.xhtml", "../img/b%20c.png"), "OEBPS/img/b%20c.png");
        assert_eq!(resolve("a.opf", "../../../x"), "x");
        assert_eq!(resolve("a/b", "/c/d"), "c/d");
        assert_eq!(unquote("b%20c%E6%9C%AC%zz%"), "b c本%zz%");
    }

    #[test]
    fn encodings() {
        let ja = "吾輩は猫である。名前はまだ無い。どこで生れたか";
        assert_eq!(decode(ja.as_bytes()), ja);
        assert_eq!(decode(&encoding_rs::SHIFT_JIS.encode(ja).0), ja);
        assert_eq!(decode(&encoding_rs::EUC_JP.encode(ja).0), ja);
        assert_eq!(decode(b"caf\xe9 au lait"), "café au lait");
        assert_eq!(decode(b"\xff\xfea\0b\0"), "ab");
        assert_eq!(decode("<?xml version=\"1.0\" encoding=\"windows-1251\"?>".as_bytes()).len(), 45);
    }
}
