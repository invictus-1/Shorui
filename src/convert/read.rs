//! Documents with text, as the converter sees them. Books, PDFs and pictures come another way.

use crate::words::tr;
use std::path::Path;

use super::{
    doc::Doc,
    from_office, from_text,
    kinds::{self, Kind},
    to_book,
};
use crate::books::{book::Book, epub, zip::Zip};

pub fn doc(path: &Path) -> Result<Doc, String> {
    match kinds::of(path) {
        Some(("docx" | "docm", _)) => from_office::docx(path),
        Some(("odt", _)) => from_office::odt(path),
        Some(("rtf", _)) => from_text::rtf(path),
        Some(("doc", _)) => from_office::doc(path),
        Some(("xls", _)) => from_office::xls(path),
        Some((_, Kind::Slides)) => from_office::slides(path),
        Some(("csv" | "tsv", _)) => from_text::csv(path),
        Some((_, Kind::Sheets)) => from_office::sheets(path),
        Some(("md" | "markdown", _)) => from_text::markdown(path),
        Some(("txt" | "log", _)) => from_text::text(path),
        Some((_, Kind::Text)) => from_text::html(path),
        _ => Err(tr("Shorui doesn't know this kind of file.").into()),
    }
}

/// A document for the bookshelf. It is called what its file is called: what is written in
/// documents as their title is often left over from another one.
pub fn book(path: &Path) -> Result<Book, String> {
    let mut d = doc(path)?;
    d.meta.title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let made = to_book::epub(&d)?;
    let mut b = epub::read_zip(Zip::of(std::io::Cursor::new(made)).ok_or(tr(crate::books::book::DAMAGED))?)?;
    // The first page is made from the title, which the shelf shows anyway.
    b.cover = b.cover.filter(|_| d.cover.is_some());
    Ok(b)
}
