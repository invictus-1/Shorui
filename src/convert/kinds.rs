//! What can be turned into what.

use crate::words::key;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Pdf,
    Book,
    Comic,
    Office,
    Slides,
    Sheets,
    Text,
    Picture,
}

/// Everything the converter reads, by the end of the name.
pub const READS: [(&str, Kind); 47] = [
    ("pdf", Kind::Pdf),
    ("epub", Kind::Book),
    ("mobi", Kind::Book),
    ("azw3", Kind::Book),
    ("azw", Kind::Book),
    ("prc", Kind::Book),
    ("fb2", Kind::Book),
    ("fbz", Kind::Book),
    ("cbz", Kind::Comic),
    ("cbr", Kind::Comic),
    ("cb7", Kind::Comic),
    ("docx", Kind::Office),
    ("docm", Kind::Office),
    ("odt", Kind::Office),
    ("rtf", Kind::Office),
    ("doc", Kind::Office),
    ("pptx", Kind::Slides),
    ("pptm", Kind::Slides),
    ("odp", Kind::Slides),
    ("xlsx", Kind::Sheets),
    ("xlsm", Kind::Sheets),
    ("xls", Kind::Sheets),
    ("ods", Kind::Sheets),
    ("csv", Kind::Sheets),
    ("tsv", Kind::Sheets),
    ("html", Kind::Text),
    ("htm", Kind::Text),
    ("xhtml", Kind::Text),
    ("md", Kind::Text),
    ("markdown", Kind::Text),
    ("txt", Kind::Text),
    ("log", Kind::Text),
    ("jpg", Kind::Picture),
    ("jpeg", Kind::Picture),
    ("jfif", Kind::Picture),
    ("png", Kind::Picture),
    ("gif", Kind::Picture),
    ("webp", Kind::Picture),
    ("bmp", Kind::Picture),
    ("tif", Kind::Picture),
    ("tiff", Kind::Picture),
    ("heic", Kind::Picture),
    ("heif", Kind::Picture),
    ("avif", Kind::Picture),
    ("jxl", Kind::Picture),
    ("jxr", Kind::Picture),
    ("dng", Kind::Picture),
];

/// Everything it writes: the end of the name, what people call it, and what it's good for. Both are keys for `tr`.
pub const WRITES: [(&str, &str, &str); 14] = [
    ("pdf", "PDF", key("Looks the same everywhere, ready to print")),
    ("epub", "EPUB", key("For e-readers, phones and the bookshelf")),
    ("mobi", "MOBI", key("For Kindles, old ones too")),
    ("fb2", "FB2", key("An ebook as one plain file")),
    ("cbz", "CBZ", key("Pages as pictures, for comic readers")),
    ("docx", "Word", key("DOCX, to edit in Word, Google Docs or LibreOffice")),
    ("odt", "ODT", key("To edit in LibreOffice")),
    ("rtf", "RTF", key("Opens in almost any word processor")),
    ("html", key("Web page"), key("One HTML file with everything in it")),
    ("md", "Markdown", key("Plain text that keeps headings, lists and links")),
    ("txt", key("Text||kind of file"), key("Only the words")),
    ("csv", "CSV", key("The tables, for spreadsheets")),
    ("jpg", "JPG", key("Every page as a picture")),
    ("png", "PNG", key("Every page as a picture, sharper and larger")),
];

/// Where a new heading starts in `WRITES`, for the window.
pub const GROUPS: [(&str, std::ops::Range<usize>); 3] = [(key("Read||heading over kinds of files that are good for reading"), 0..5), (key("Edit||heading over kinds of files that are good for editing"), 5..12), (key("Pictures||heading over kinds of files that are pictures"), 12..14)];

fn ending(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name.ends_with(".fb2.zip") { "fbz".into() } else { name.rsplit_once('.').map(|n| n.1.to_string()).unwrap_or_default() }
}

/// The end of the name as it is in `READS`, and what that is.
pub fn of(path: &Path) -> Option<(&'static str, Kind)> {
    let end = ending(path);
    READS.into_iter().find(|r| r.0 == end)
}

/// Different names for the same thing.
fn plain(end: &str) -> &str {
    match end {
        "jpeg" | "jfif" => "jpg",
        "htm" | "xhtml" => "html",
        "markdown" => "md",
        "log" => "txt",
        "fbz" => "fb2",
        "azw" | "prc" => "mobi",
        "docm" => "docx",
        e => e,
    }
}

pub fn can(from: &Path, to: &str) -> bool {
    let Some((end, kind)) = of(from) else { return false };
    plain(end) != to
        && match to {
            "csv" => !matches!(kind, Kind::Comic | Kind::Picture),
            "cbz" => matches!(kind, Kind::Pdf | Kind::Comic | Kind::Picture | Kind::Slides | Kind::Book),
            _ if kind == Kind::Comic => matches!(to, "pdf" | "epub" | "mobi" | "jpg" | "png"),
            _ => true,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs() {
        let can = |a: &str, b| can(Path::new(a), b);
        assert!(can("a.PDF", "epub") && can("b.fb2.zip", "epub") && can("c.docx", "pdf") && can("d.jpeg", "png"));
        assert!(!can("a.pdf", "pdf") && !can("d.jpeg", "jpg") && !can("x.exe", "pdf") && !can("c.cbz", "txt") && !can("pdf", "epub"));
        for (end, _, _) in WRITES {
            assert!(READS.iter().any(|r| r.0 == end), "{end} is written but not read");
        }
        assert_eq!(GROUPS.iter().map(|g| g.1.len()).sum::<usize>(), WRITES.len());
    }
}
