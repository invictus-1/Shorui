//! One conversion, in a process of its own: `shorui --convert <from>... <to>`.
//!
//! It answers in lines: "step 0.5", then "made <path>" or "failed <why>", and before "made" a "note
//! <what>" if something isn't in the new file. "refused <why>" instead of "failed" if nothing went wrong
//! and the file only isn't one for this; "refused password" if it needs one, or another one. The first line
//! it is given is the password of a PDF, or empty.

use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

use windows::{
    Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode},
    Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
};

use super::{
    free, part,
    doc::{Block, Doc, Picture, Work},
    from_book, from_pdf,
    kinds::{self, Kind},
    read, to_book, to_office, to_pdf, to_text,
};
use crate::{
    books::book,
    words::{self, fill, key, tr},
};

/// Dots per inch of pages that become pictures.
const DPI: f32 = 200.0;
const MOST: u64 = 2 << 30;

fn tell(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{}", line.replace(['\r', '\n'], " "));
    let _ = out.flush();
}

/// Something that isn't in the new file, for the person.
fn note(what: &str) {
    tell(&format!("note {what}"));
}

/// The folder for what is only needed on the way, gone when this ends.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Result<Self, String> {
        let stamp = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("shorui-convert-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).map_err(|e| fill("Windows' folder for temporary files can't be used: {why}", &[("why", &e)]))?;
        Ok(Self(dir))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The exit code.
pub fn run(args: Vec<OsString>) -> i32 {
    let mut paper = to_pdf::Paper::A4;
    let mut files = Vec::new();
    for a in args {
        match a.to_str() {
            Some("--a5") => paper = to_pdf::Paper::A5,
            Some("--letter") => paper = to_pdf::Paper::Letter,
            // What this says is shown as it is in the window that started it.
            Some(l) if l.starts_with("--lang=") => words::set(words::Lang::from_tag(&l[7..]).unwrap_or(words::Lang::En)),
            _ => files.push(std::path::absolute(&a).unwrap_or(a.into())),
        }
    }
    let Some(to) = files.pop().filter(|_| !files.is_empty()) else {
        tell("failed Say what to convert, and into what: shorui --convert book.pdf book.epub");
        return 2;
    };
    let mut password = String::new();
    let _ = std::io::stdin().read_line(&mut password);
    let password = Some(password.trim_end_matches(['\r', '\n'])).filter(|p| !p.is_empty());
    match convert(&files, &to, password, paper) {
        Ok(made) => {
            tell(&format!("made {}", made.display()));
            0
        }
        Err(e) => {
            tell(&format!("{} {e}", if is_problem(&e) { "failed" } else { "refused" }));
            1
        }
    }
}

/// Whether the problem log hears of it: not when the file just isn't one for this, or someone has to choose
/// something else.
fn is_problem(why: &str) -> bool {
    const NORMAL: [&str; 24] = [
        key("There is already a file with that name."),
        key("This file is too large to convert."),
        key("This book is too large to convert."),
        key("This book is too large for a Kindle."),
        key("This file is too large to be a book."),
        key("The result would be too large for this kind of file."),
        key("There is no table in this file."),
        key("There are no pages in this file."),
        key("There are no pages to save."),
        key("This PDF has no pages."),
        key("There are no pictures in it."),
        key("There is nothing in this book that can be converted."),
        key("There is nothing in this file that could be converted."),
        key("There is nothing to read in this PDF."),
        key("Shorui can't turn this file into that."),
        key("Shorui doesn't write this kind of file."),
        key("Shorui doesn't know this kind of file."),
        key("This file uses a kind of protection Shorui can't open."),
        key("Only pictures can be put together into one file."),
        key("The pages of this book are more than pictures, so they can't be converted."),
        key("The pictures in this book are AVIF, which Shorui can't convert yet."),
        key("Windows can't read this picture. For HEIC and AVIF it needs Microsoft's extension from the Store."),
        key("This file was made by a very old version of Office. Save it in a newer format first."),
        key("Windows doesn't allow saving in this folder."),
    ];
    let books = [book::PROTECTED, book::GONE, super::from_text::LOCKED];
    // Of many pictures, the name of the one it is about comes first. The numbers are Windows' own in every
    // language: the file, or its folder, is gone.
    why != "password" && !NORMAL.iter().chain(&books).any(|k| why.ends_with(tr(k))) && !["(os error 2)", "(os error 3)"].iter().any(|n| why.contains(n))
}

pub(crate) fn convert(from: &[PathBuf], to: &Path, password: Option<&str>, paper: to_pdf::Paper) -> Result<PathBuf, String> {
    let end = to.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let first = &from[0];
    for f in from {
        if !kinds::can(f, &end) {
            return Err(tr("Shorui can't turn this file into that.").into());
        }
        let size = std::fs::metadata(f).map_err(|e| fill("The file can't be read: {why}", &[("why", &e)]))?.len();
        if size > MOST {
            return Err(tr("This file is too large to convert.").into());
        }
    }
    if from.len() > 1 && !(from.iter().all(|f| kinds::of(f).is_some_and(|k| k.1 == Kind::Picture)) && matches!(end.as_str(), "pdf" | "cbz")) {
        return Err(tr("Only pictures can be put together into one file.").into());
    }
    if to.exists() {
        return Err(tr("There is already a file with that name.").into());
    }
    // A long way goes in two stages, so the bar doesn't start again.
    let shown = Cell::new(-1.0f32);
    let step = |v: f32| {
        if v - shown.get() >= 0.005 {
            shown.set(v);
            tell(&format!("step {v:.3}"));
        }
    };
    let temp = Temp::new()?;
    let job = Job { first, from, title: title(first), password, paper, temp: &temp.0, step: &step, of: Default::default() };
    let half = part(to);
    let done = match end.as_str() {
        "jpg" | "png" => return job.to_pictures(to, end == "jpg"),
        "pdf" => job.to_pdf(&half),
        "cbz" => job.to_cbz(&half),
        _ => job.to_text(&end, &half, to),
    };
    let done = done.and_then(|()| std::fs::rename(&half, to).map_err(write_error));
    if done.is_err() {
        let _ = std::fs::remove_file(&half);
    }
    done.map(|()| to.to_path_buf())
}

fn write_error(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::StorageFull => tr("The disk is full.").into(),
        std::io::ErrorKind::PermissionDenied => tr("Windows doesn't allow saving in this folder.").into(),
        _ => fill("The new file can't be saved: {why}", &[("why", &e)]),
    }
}

fn title(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

struct Job<'a> {
    first: &'a Path,
    from: &'a [PathBuf],
    title: String,
    password: Option<&'a str>,
    paper: to_pdf::Paper,
    temp: &'a Path,
    step: &'a dyn Fn(f32),
    /// Which of the files each picture so far is from. Some hold several.
    of: RefCell<Vec<usize>>,
}

impl Job<'_> {
    fn kind(&self) -> (&'static str, Kind) {
        kinds::of(self.first).expect("it was asked before")
    }

    /// A document with text, whatever it was. Progress goes to `share`.
    fn doc(&self, share: f32) -> Result<Doc, String> {
        let step = |v: f32| (self.step)(v * share);
        let work = Work { step: &step };
        let f = self.first;
        let mut doc = match self.kind() {
            ("pdf", _) => from_pdf::doc(&from_pdf::open(f, self.password)?, &work)?,
            (_, Kind::Book | Kind::Comic) => from_book::doc(&book::open(f)?)?,
            (_, Kind::Picture) => {
                // As a scan: the PDF reader finds the words in it.
                let pdf = self.temp.join("scan.pdf");
                self.pictures_to_pdf(&pdf)?;
                from_pdf::doc(&from_pdf::open(&pdf, None)?, &work)?
            }
            _ => read::doc(f)?,
        };
        if doc.meta.title.trim().is_empty() {
            doc.meta.title = self.title.clone();
        }
        let [rows, columns, sheets] = doc.hidden;
        if rows + columns + sheets > 0 {
            note(&fill("What is hidden in the file was left out (rows: {rows}, columns: {columns}, sheets: {sheets})", &[("rows", &rows), ("columns", &columns), ("sheets", &sheets)]));
        }
        (self.step)(share);
        Ok(doc)
    }

    fn pictures_to_pdf(&self, out: &Path) -> Result<(), String> {
        let empty = to_pdf::pictures(self.pictures(), &self.title, out)?;
        if !empty.is_empty() {
            let of = self.of.borrow();
            let mut names: Vec<_> = empty.iter().filter_map(|n| self.from[*of.get(*n)?].file_name()).map(|n| n.to_string_lossy()).collect();
            names.dedup();
            names.truncate(20);
            note(&fill("Some pictures couldn't be read, and their pages are empty: {files}", &[("files", &names.join(", "))]));
        }
        Ok(())
    }

    /// The files themselves, when they are pictures.
    fn pictures(&self) -> impl Iterator<Item = Result<Picture, String>> + '_ {
        let n = self.from.len() as f32;
        self.from.iter().enumerate().flat_map(move |(i, f)| {
            (self.step)(i as f32 / n);
            match look(f) {
                Ok(all) => {
                    self.of.borrow_mut().extend(all.iter().map(|_| i));
                    all.into_iter().map(Ok).collect()
                }
                Err(e) => vec![Err(if self.from.len() > 1 { format!("{}: {e}", title(f)) } else { e })],
            }
        })
    }

    /// Every page as a picture, one after another.
    fn pages(&self, jpeg: bool, each: &mut dyn FnMut(Picture) -> Result<(), String>) -> Result<(), String> {
        let step = |v: f32| (self.step)(v);
        let (end, kind) = self.kind();
        match kind {
            Kind::Pdf => from_pdf::pages(&from_pdf::open(self.first, self.password)?, DPI, jpeg, each, &Work { step: &step }),
            Kind::Picture => self.pictures().try_for_each(|p| each(p?)),
            _ => {
                if matches!(end, "cbz" | "epub" | "mobi" | "azw3") {
                    let b = book::open(self.first)?;
                    if b.kind != book::Kind::Flow {
                        return from_book::pages(&b, each);
                    }
                }
                let pdf = self.temp.join("pages.pdf");
                self.to_pdf(&pdf)?;
                from_pdf::pages(&from_pdf::open(&pdf, None)?, DPI, jpeg, each, &Work { step: &step })
            }
        }
    }

    fn to_pdf(&self, out: &Path) -> Result<(), String> {
        let (_, kind) = self.kind();
        if kind == Kind::Picture {
            return self.pictures_to_pdf(out);
        }
        if matches!(kind, Kind::Book | Kind::Comic) {
            let b = book::open(self.first)?;
            if b.kind != book::Kind::Flow {
                // Kept on disk on the way: a comic can be larger than the memory.
                let mut files = Vec::new();
                from_book::pages(&b, &mut |p| {
                    let f = self.temp.join(files.len().to_string());
                    std::fs::write(&f, &p.bytes).map_err(write_error)?;
                    files.push((f, p.mime));
                    Ok(())
                })?;
                let all = files.iter().map(|(f, mime)| Ok(Picture { bytes: std::fs::read(f).map_err(|e| e.to_string())?.into(), mime }));
                let empty = to_pdf::pictures(all, &b.meta.title, out)?;
                if !empty.is_empty() {
                    let pages: Vec<_> = empty.iter().take(20).map(|n| (n + 1).to_string()).collect();
                    note(&fill("Some pages couldn't be read and are empty: {pages}", &[("pages", &pages.join(", "))]));
                }
                return Ok(());
            }
        }
        let mut doc = self.doc(0.3)?;
        if kind == Kind::Slides {
            // A page for each.
            for b in std::mem::take(&mut doc.blocks) {
                if matches!(b, Block::Heading(1, _)) && !doc.blocks.is_empty() {
                    doc.blocks.push(Block::PageBreak);
                }
                doc.blocks.push(b);
            }
        }
        let html = to_text::html(&doc);
        let title = doc.meta.title.clone();
        drop(doc);
        let step = |v: f32| (self.step)(0.3 + v * 0.7);
        to_pdf::print(&html, &title, self.paper, out, &Work { step: &step })
    }

    fn to_cbz(&self, out: &Path) -> Result<(), String> {
        let mut files = Vec::new();
        self.pages(true, &mut |p| {
            let f = self.temp.join(format!("c{}", files.len()));
            std::fs::write(&f, &p.bytes).map_err(write_error)?;
            files.push((f, p.mime));
            Ok(())
        })?;
        let all = files.iter().map(|(f, mime)| Ok(Picture { bytes: std::fs::read(f).map_err(|e| e.to_string())?.into(), mime }));
        let mut file = BufWriter::new(File::create(out).map_err(write_error)?);
        to_book::cbz(&mut file, all)?;
        file.into_inner().map_err(|e| write_error(e.into_error())).and_then(|f| f.sync_all().map_err(write_error))
    }

    fn to_text(&self, end: &str, out: &Path, to: &Path) -> Result<(), String> {
        let doc = self.doc(0.9)?;
        let bytes = match end {
            "epub" => to_book::epub(&doc)?,
            "mobi" => to_book::mobi(&doc)?,
            "fb2" => to_book::fb2(&doc)?,
            "docx" => to_office::docx(&doc)?,
            "odt" => to_office::odt(&doc)?,
            "rtf" => to_office::rtf(&doc)?,
            "html" => to_text::html(&doc).into_bytes(),
            "txt" => to_text::text(&doc).into_bytes(),
            "csv" => to_text::csv(&doc).ok_or(tr("There is no table in this file."))?.into_bytes(),
            "md" => {
                let (mut text, pictures) = to_text::markdown(&doc);
                if let Some((first, _)) = pictures.first() {
                    // In a new folder beside the file: these names may be taken.
                    let stem = first.rsplit_once('-').map_or("", |n| n.0);
                    let beside = to.parent().unwrap_or(Path::new(""));
                    let name = (1..).map(|n| if n == 1 { format!("{stem}-pictures") } else { format!("{stem}-pictures-{n}") }).find(|n| !beside.join(n).exists()).expect("numbers don't run out");
                    let dir = beside.join(&name);
                    std::fs::create_dir(&dir).map_err(write_error)?;
                    for (file, p) in &pictures {
                        if let Err(e) = std::fs::write(dir.join(file), &p.bytes) {
                            let _ = std::fs::remove_dir_all(&dir);
                            return Err(write_error(e));
                        }
                        text = text.replace(&format!("]({file})"), &format!("]({name}/{file})")).replace(&format!("\"{file}\""), &format!("\"{name}/{file}\""));
                    }
                }
                text.into_bytes()
            }
            _ => return Err(tr("Shorui doesn't write this kind of file.").into()),
        };
        (self.step)(0.98);
        std::fs::write(out, bytes).map_err(write_error)
    }

    /// One page becomes a file, more a folder of them.
    fn to_pictures(&self, to: &Path, jpeg: bool) -> Result<PathBuf, String> {
        let dir = part(to);
        std::fs::create_dir(&dir).map_err(write_error)?;
        let end = if jpeg { "jpg" } else { "png" };
        let mut n = 0;
        let mut make = || -> Result<PathBuf, String> {
            self.pages(jpeg, &mut |p| {
                n += 1;
                let p = as_kind(p, jpeg)?;
                std::fs::write(dir.join(format!("{n:04}.{end}")), &p.bytes).map_err(write_error)
            })?;
            match n {
                0 => Err(tr("There are no pages in this file.").into()),
                1 => {
                    std::fs::rename(dir.join(format!("0001.{end}")), to).map_err(write_error)?;
                    let _ = std::fs::remove_dir(&dir);
                    Ok(to.to_path_buf())
                }
                _ => {
                    let folder = free(&to.with_extension(""));
                    std::fs::rename(&dir, &folder).map_err(write_error)?;
                    Ok(folder)
                }
            }
        };
        let made = make();
        if made.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        made
    }
}

fn as_kind(p: Picture, jpeg: bool) -> Result<Picture, String> {
    let want = if jpeg { "image/jpeg" } else { "image/png" };
    if p.mime == want {
        return Ok(p);
    }
    let img = crate::books::library::picture(&p.bytes).ok_or(tr("A picture in this file can't be read."))?;
    let mut out = std::io::Cursor::new(Vec::new());
    let done = if jpeg {
        let flat = crate::books::library::on_paper(&img);
        flat.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90))
    } else {
        img.write_to(&mut out, image::ImageFormat::Png)
    };
    done.map_err(|e| e.to_string())?;
    Ok(Picture { bytes: out.into_inner().into(), mime: want })
}

/// A picture file. Some kinds hold several pages.
fn look(path: &Path) -> Result<Vec<Picture>, String> {
    let bytes = std::fs::read(path).map_err(|e| fill("The file can't be read: {why}", &[("why", &e)]))?;
    let mime = match bytes.get(..12) {
        Some([0xff, 0xd8, 0xff, ..]) => "image/jpeg",
        Some([0x89, b'P', b'N', b'G', ..]) => "image/png",
        Some([b'G', b'I', b'F', b'8', ..]) => "image/gif",
        Some([b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P']) => "image/webp",
        Some([b'B', b'M', ..]) => "image/bmp",
        // The rest is Windows' to read: TIFF, HEIC, AVIF and others, if it knows them.
        _ => return windows_reads(&bytes).map_err(|_| tr("Windows can't read this picture. For HEIC and AVIF it needs Microsoft's extension from the Store.").into()),
    };
    Ok(vec![Picture { bytes: bytes.into(), mime }])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_problems_are_noted() {
        use book::{DAMAGED, GONE, PROTECTED};
        for why in [PROTECTED, GONE, "There is already a file with that name.", "Shorui can't turn this file into that.", "This book is too large to convert.", "This PDF has no pages.", "The file can't be read: not found (os error 2)", "password", "photo: Windows can't read this picture. For HEIC and AVIF it needs Microsoft's extension from the Store."] {
            assert!(!is_problem(why), "{why}");
        }
        for why in [DAMAGED, "This file is damaged, or too much for Shorui.", "There is no room for temporary files.", "The PDF couldn't be saved."] {
            assert!(is_problem(why), "{why}");
        }
    }

    /// Turns a made-up file into another kind, as the process does.
    fn made(name: &str, from: &[u8], end: &str) -> Vec<u8> {
        let dir = std::env::temp_dir().join(format!("shorui-work-{}-{name}-{end}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), from).unwrap();
        let to = dir.join(format!("out.{end}"));
        convert(&[dir.join(name)], &to, None, to_pdf::Paper::A4).unwrap();
        let bytes = std::fs::read(&to).unwrap();
        let _ = std::fs::remove_dir_all(dir);
        bytes
    }

    #[test]
    fn lines_end_once_and_a_table_starts_with_one_mark() {
        let text = made("a.md", b"One\n\nTwo\n", "txt");
        assert_eq!(String::from_utf8(text).unwrap(), "One\r\n\r\nTwo\r\n");
        let table = String::from_utf8(made("a.html", b"<table><tr><td>Name<td>Town<tr><td>Mara<td>Oslo</table>", "csv")).unwrap();
        assert!(table.starts_with("\u{feff}Name,") && table.matches('\u{feff}').count() == 1, "{table:?}");
    }
}

fn windows_reads(bytes: &[u8]) -> Result<Vec<Picture>, Box<dyn std::error::Error>> {
    let stream = InMemoryRandomAccessStream::new()?;
    let w = DataWriter::CreateDataWriter(&stream)?;
    w.WriteBytes(bytes)?;
    w.StoreAsync()?.join()?;
    w.FlushAsync()?.join()?;
    w.DetachStream()?;
    stream.Seek(0)?;
    let d = BitmapDecoder::CreateAsync(&stream)?.join()?;
    let mut out = Vec::new();
    for i in 0..d.FrameCount()?.min(2000) {
        let f = d.GetFrameAsync(i)?.join()?;
        let (pw, ph) = (f.OrientedPixelWidth()?, f.OrientedPixelHeight()?);
        if u64::from(pw) * u64::from(ph) > 400_000_000 {
            return Err("too large".into());
        }
        let data = f
            .GetPixelDataTransformedAsync(BitmapPixelFormat::Rgba8, BitmapAlphaMode::Straight, &BitmapTransform::new()?, ExifOrientationMode::RespectExifOrientation, ColorManagementMode::ColorManageToSRgb)?
            .join()?
            .DetachPixelData()?;
        let img = image::RgbaImage::from_raw(pw, ph, data.to_vec()).ok_or("its size is wrong")?;
        // A photo without see-through parts needs no alpha.
        let solid = img.pixels().all(|p| p.0[3] == 255);
        let img = image::DynamicImage::from(img);
        let img = if solid { image::DynamicImage::from(img.into_rgb8()) } else { img };
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png)?;
        out.push(Picture { bytes: png.into_inner().into(), mime: "image/png" });
    }
    if out.is_empty() { Err("nothing in it".into()) } else { Ok(out) }
}
