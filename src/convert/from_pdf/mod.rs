//! PDF: its text in reading order with headings, paragraphs and pictures, or its pages as pictures.
//!
//! A PDF only knows letters at places on a page. `read` gets them out of PDFium, `layout` finds the
//! lines, columns and tables of each page, and `flow` makes one document of all pages.

mod flow;
mod layout;
mod read;

use crate::words::{fill, tr};
use std::{cell::Cell, path::Path};

use image::{DynamicImage, ExtendedColorType, ImageEncoder, RgbImage, imageops::FilterType};
use pdfium_render::prelude::*;
use windows::Media::Ocr::OcrEngine;

use super::doc::{Block, Doc, Inline, Picture, Shown, Work};
use crate::ocr::{self, Engine};
use flow::{Mark, Sheet};
use layout::{Item, kana, kanji};
use read::{Faces, Letter, Page, Rect, Target, area, cut};

/// The longest side of a picture taken from a page.
const LONGEST: f32 = 2400.0;
/// Past this many bytes of pictures, the rest are kept smaller.
const PLENTY: usize = 400 << 20;

pub struct Pdf {
    doc: PdfDocument<'static>,
    name: String,
}

impl Pdf {
    /// How many pages it has.
    pub fn len(&self) -> usize {
        self.doc.pages().len().max(0) as usize
    }
}

/// PDFium, loaded once. It may only be used by one thread at a time.
pub fn pdfium() -> Result<&'static Pdfium, String> {
    thread_local! {
        static LOADED: Cell<Option<&'static Pdfium>> = const { Cell::new(None) };
    }
    if let Some(p) = LOADED.get() {
        return Ok(p);
    }
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("pdfium.dll")));
    // Tests run from another folder.
    #[cfg(test)]
    let beside = beside.filter(|p| p.exists()).or_else(|| Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/pdfium/pdfium.dll")));
    let pdfium: &Pdfium = Box::leak(Box::new(match Pdfium::bind_to_library(beside.ok_or(tr("Can't find pdfium.dll."))?) {
        Ok(b) => Pdfium::new(b),
        // Something else in this process has loaded it. This takes the same one.
        Err(PdfiumError::PdfiumLibraryBindingsAlreadyInitialized) => Pdfium::default(),
        Err(e) => return Err(fill("Can't load pdfium.dll. {why}", &[("why", &e)])),
    }));
    LOADED.set(Some(pdfium));
    Ok(pdfium)
}

/// `Err("password")` if it needs one, or another one.
pub fn open(path: &Path, password: Option<&str>) -> Result<Pdf, String> {
    use PdfiumInternalError::*;
    let file = std::fs::File::open(path).map_err(|_| tr("The file can't be opened.").to_string())?;
    let doc = pdfium()?.load_pdf_from_reader(file, password).map_err(|e| match e {
        PdfiumError::PdfiumLibraryInternalError(PasswordError) => "password".to_string(),
        PdfiumError::PdfiumLibraryInternalError(SecurityError) => tr("This file uses a kind of protection Shorui can't open.").into(),
        _ => tr("This isn't a PDF, or it is damaged.").into(),
    })?;
    if doc.pages().len() < 1 {
        return Err(tr("This PDF has no pages.").into());
    }
    Ok(Pdf { doc, name: path.file_stem().unwrap_or_default().to_string_lossy().into_owned() })
}

// ------------------------------------------------------------------ pictures

/// A part of a page, drawn at so many dots per point.
fn draw(page: &PdfPage, part: Rect, scale: f32, notes: bool) -> Option<RgbImage> {
    let size = |a: f32, b: f32| ((b - a) * scale).round().clamp(1.0, 20_000.0) as i32;
    let (w, h) = (size(part[0], part[2]), size(part[1], part[3]));
    if w as i64 * h as i64 > 120_000_000 {
        return None;
    }
    let mut bitmap = PdfBitmap::empty(w, h, PdfBitmapFormat::BGRA).ok()?;
    let config = PdfRenderConfig::new()
        .set_target_size(size(0.0, page.width().value), size(0.0, page.height().value))
        .set_origin(-(part[0] * scale).round() as i32, -(part[1] * scale).round() as i32)
        .set_format(PdfBitmapFormat::BGRA)
        .set_reverse_byte_order(true)
        .set_clear_color(PdfColor::new(255, 255, 255, 255))
        .render_annotations(notes)
        // Without it the origin is ignored.
        .render_form_data(true);
    page.render_into_bitmap_with_config(&mut bitmap, &config).ok()?;
    let raw = bitmap.as_raw_bytes();
    let (w, h) = (w as usize, h as usize);
    let stride = raw.len() / h;
    if stride < w * 4 {
        return None;
    }
    let rgb = raw.chunks_exact(stride).flat_map(|row| row[..w * 4].chunks_exact(4)).flat_map(|p| [p[0], p[1], p[2]]).collect();
    RgbImage::from_raw(w as u32, h as u32, rgb)
}

fn jpeg(image: &RgbImage, quality: u8) -> Option<Picture> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).write_image(image, image.width(), image.height(), ExtendedColorType::Rgb8).ok()?;
    Some(Picture { bytes: out.into(), mime: "image/jpeg" })
}

fn png(image: &RgbImage) -> Option<Picture> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out).write_image(image, image.width(), image.height(), ExtendedColorType::Rgb8).ok()?;
    Some(Picture { bytes: out.into(), mime: "image/png" })
}

/// Few colours are a drawing, many a photo.
fn pack(image: &RgbImage) -> Option<Picture> {
    let step = (image.width() as usize * image.height() as usize / 40_000).max(1) | 1;
    let colors: std::collections::HashSet<[u8; 3]> = image.pixels().step_by(step).map(|p| p.0.map(|v| v >> 2)).collect();
    if colors.len() < 600 { png(image) } else { jpeg(image, 88) }
}

/// The file's own JPEG, if the page shows just that and nothing else.
fn original(page: &PdfPage, obj: FPDF_PAGEOBJECT, shown: &RgbImage) -> Option<Picture> {
    let b = page.bindings();
    let mut bytes = Vec::new();
    unsafe {
        let len = b.FPDFImageObj_GetImageDataRaw(obj, std::ptr::null_mut(), 0) as usize;
        if len == 0 || len > 64 << 20 {
            return None;
        }
        bytes.resize(len, 0u8);
        b.FPDFImageObj_GetImageDataRaw(obj, bytes.as_mut_ptr().cast(), len as _);
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 << 20);
    reader.limits(limits);
    let own = reader.decode().ok()?;
    if own.color().channel_count() == 4 {
        return None;
    }
    let small = |i: &DynamicImage| i.resize_exact(48, 48, FilterType::Triangle).to_rgb8();
    let (a, b) = (small(&own), small(&DynamicImage::ImageRgb8(shown.clone())));
    let off: u32 = a.iter().zip(b.iter()).map(|(a, b)| a.abs_diff(*b) as u32).sum();
    (off < 48 * 48 * 3 * 5).then(|| Picture { bytes: bytes.into(), mime: "image/jpeg" })
}

/// Switches a page's text off or on.
fn text(page: &PdfPage, on: bool) {
    unsafe fn each(b: &dyn PdfiumLibraryBindings, obj: FPDF_PAGEOBJECT, on: bool, depth: u8) {
        unsafe {
            match b.FPDFPageObj_GetType(obj) {
                1 => drop(b.FPDFPageObj_SetIsActive(obj, on as _)),
                5 if depth < 8 => (0..b.FPDFFormObj_CountObjects(obj).max(0)).for_each(|i| each(b, b.FPDFFormObj_GetObject(obj, i as _), on, depth + 1)),
                _ => {}
            }
        }
    }
    let b = page.bindings();
    let handle = b.get_handle_from_page(page);
    unsafe {
        (0..b.FPDFPage_CountObjects(handle).max(0)).for_each(|i| each(b, b.FPDFPage_GetObject(handle, i), on, 0));
    }
}

/// Keeps what a part of the page shows as one of the document's pictures.
fn keep(doc: &mut Doc, held: &mut usize, page: &PdfPage, read: &Page, part: Rect, bare: bool, turn: u8) -> Option<usize> {
    let (w, h) = ((part[2] - part[0]).max(1.0), (part[3] - part[1]).max(1.0));
    let inside: Vec<_> = read.images.iter().filter(|i| area(cut(i.b, part)) > 0.5 * area(i.b)).collect();
    let main = inside.iter().max_by(|a, b| area(a.b).total_cmp(&area(b.b)));
    let dots = match main {
        // As many as the picture has, if it is most of what is shown.
        Some(i) if area(i.b) > 0.5 * w * h => (i.wide as f32 / (i.b[2] - i.b[0]).max(1.0)).clamp(1.0, 8.0),
        _ => 3.0,
    };
    let most = if *held > PLENTY { 900.0 } else { LONGEST };
    if bare {
        text(page, false);
    }
    let image = draw(page, part, dots.min(most / w.max(h)), false);
    if bare {
        text(page, true);
    }
    let image = image?;
    if image.pixels().all(|p| *p == image::Rgb([255; 3])) {
        return None;
    }
    let own = match (inside.as_slice(), main) {
        ([_], Some(i)) if turn == 0 && area(i.b) > 0.97 * w * h && *held <= PLENTY => i.jpeg.and_then(|o| original(page, o, &image)),
        _ => None,
    };
    let picture = match own {
        Some(p) => p,
        None => pack(&match turn {
            1 => image::imageops::rotate270(&image),
            2 => image::imageops::rotate180(&image),
            3 => image::imageops::rotate90(&image),
            _ => image,
        })?,
    };
    let before = doc.pictures.len();
    let n = doc.picture(&picture.bytes, picture.mime);
    if n == before {
        *held += picture.bytes.len();
    }
    Some(n)
}

// ------------------------------------------------------------------ scans

#[derive(Default)]
struct Scans {
    engines: Option<Vec<ocr::Windows>>,
}

impl Scans {
    /// Reads a page that is only a picture. The second part is how much of it isn't text.
    fn read(&mut self, page: &PdfPage, out: &mut Page) -> Option<f32> {
        let long = out.w.max(out.h);
        let scale = 2.9f32.min(2550.0 / long);
        let image = draw(page, [0.0, 0.0, out.w, out.h], scale, false)?;
        let (w, h) = image.dimensions();
        let bgra: Vec<u8> = image.pixels().flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let engines = self.engines.get_or_insert_with(engines);
        let read: Vec<ocr::Lines> = engines.iter_mut().filter_map(|e| e.recognise(&bgra, w, h)).collect();
        // The language that fits: kana can't come from anything but Japanese.
        let score = |l: &ocr::Lines| {
            let all = l.iter().flatten().filter(|c| !c.0.is_whitespace()).count();
            let east = l.iter().flatten().filter(|c| kana(c.0) || kanji(c.0)).count();
            (east * 5 > all * 2 && l.iter().flatten().any(|c| kana(c.0)), all)
        };
        let at = (0..read.len()).find(|&i| score(&read[i]).0).unwrap_or(0);
        if engines.len() > 1 && read.len() == engines.len() && score(&read[at]).1 > 60 {
            let best = engines.swap_remove(at);
            *engines = vec![best];
        }
        let lines = read.into_iter().nth(at)?;
        *out = Page { w: out.w, h: out.h, hidden: true, ..Default::default() };
        letters(&lines, scale, out);
        Some(rest(&image, scale, out))
    }
}

/// The one for the person's own language first, then Japanese, Chinese and Korean if Windows has them.
fn engines() -> Vec<ocr::Windows> {
    let mut out: Vec<ocr::Windows> = ocr::Windows::new().into_iter().collect();
    for l in OcrEngine::AvailableRecognizerLanguages().into_iter().flatten() {
        let east = l.LanguageTag().is_ok_and(|t| ["ja", "zh", "ko"].iter().any(|w| t.to_string().starts_with(w)));
        if let (true, Ok(engine)) = (east, OcrEngine::TryCreateFromLanguage(&l)) {
            out.push(ocr::Windows { engine, max_dim: OcrEngine::MaxImageDimension().unwrap_or(2600), enlarge: true });
        }
    }
    out
}

fn letters(lines: &ocr::Lines, scale: f32, out: &mut Page) {
    let mut sizes = Vec::new();
    let mut all = Vec::new();
    for line in lines {
        let words: Vec<&[(char, [f32; 4])]> = line.split(|c| c.0 == ' ').filter(|w| !w.is_empty()).collect();
        let east = line.iter().filter(|c| kana(c.0) || kanji(c.0)).count() * 4 > line.iter().filter(|c| c.0 != ' ').count();
        let mut high: Vec<f32> = words.iter().map(|w| (w[0].1[3] - w[0].1[1]) / scale).collect();
        high.sort_by(f32::total_cmp);
        let Some(&top) = high.get(high.len() * 4 / 5) else { continue };
        let size = if east { top / 0.92 } else { top / 0.88 };
        sizes.push((size, line.len()));
        all.push((words, size, east));
    }
    let usual = layout::common(sizes.iter().map(|s| ((s.0 * 2.0).round() / 2.0, s.1)));
    for (words, size, east) in all {
        let size = if (size - usual).abs() < 0.25 * usual { usual } else { size };
        let base = layout::median(words.iter().map(|w| w[0].1[3] / scale).collect());
        let from = out.letters.len();
        for w in words {
            // The big first letter of a chapter.
            let high = (w[0].1[3] - w[0].1[1]) / scale;
let (size, base) = if w.len() == 1 && w[0].0.is_alphabetic() && high > 1.45 * size { (high / 0.7, w[0].1[3] / scale) } else { (size, base) };
            for (k, (c, b)) in w.iter().enumerate() {
                let b = b.map(|v| v / scale);
                read::clean(*c, &mut |c| {
                    out.letters.push(Letter { c, b, at: [b[0], base], base: 0.0, size, face: 0, color: 0, turn: 0, space: k == 0, link: 0, under: false, strike: false, bold: false })
                });
            }
        }
        if !east {
            continue;
        }
        // Here every letter is a word of its own, in a box that is close around its ink.
        let l = &mut out.letters[from..];
        let (a, b) = (l[0].b, l[l.len() - 1].b);
        let way = (b[3] - a[1] > b[2] - a[0]) as usize;
        for i in 1..l.len() {
            let gap = l[i].b[way] - l[i - 1].b[way + 2];
            let tight = layout::solid(l[i].c) || layout::solid(l[i - 1].c);
            if gap < if tight { 1.1 } else { 0.3 } * size {
                l[i].space = false;
                if gap > 0.0 {
                    l[i - 1].b[way + 2] = l[i].b[way];
                }
            }
        }
    }
}

/// Photos on a scanned page: dark parts without text. Gives their share of the page.
fn rest(image: &RgbImage, scale: f32, out: &mut Page) -> f32 {
    const NET: f32 = 6.0;
    let (nx, ny) = ((out.w / NET) as usize, (out.h / NET) as usize);
    if nx < 8 || ny < 8 {
        return 0.0;
    }
    let mut dark = vec![false; nx * ny];
    for y in 0..ny {
        for x in 0..nx {
            let (px, py) = ((x as f32 * NET * scale) as u32, (y as f32 * NET * scale) as u32);
            let mut n = 0;
            for k in 0..64u32 {
                let (a, b) = (px + (k % 8) * (NET * scale) as u32 / 8, py + (k / 8) * (NET * scale) as u32 / 8);
                let p = image.get_pixel(a.min(image.width() - 1), b.min(image.height() - 1));
                n += (p.0.iter().map(|v| *v as u32).sum::<u32>() < 600) as u32;
            }
            dark[y * nx + x] = n > 22;
        }
    }
    for l in &out.letters {
        let at = |v: f32, n: usize| ((v / NET).max(0.0) as usize).min(n - 1);
        for y in at(l.b[1] - 1.0, ny)..=at(l.b[3] + 1.0, ny) {
            dark[y * nx + at(l.b[0], nx)..=y * nx + at(l.b[2], nx)].fill(false);
        }
    }
    let mut left = 0;
    for start in 0..dark.len() {
        if !std::mem::take(&mut dark[start]) {
            continue;
        }
        let (mut todo, mut n) = (vec![start], 0);
        let mut r = [nx, ny, 0, 0];
        while let Some(i) = todo.pop() {
            let (x, y) = (i % nx, i / nx);
            n += 1;
            r = [r[0].min(x), r[1].min(y), r[2].max(x + 1), r[3].max(y + 1)];
            for q in y.saturating_sub(1)..=(y + 1).min(ny - 1) {
                for p in x.saturating_sub(1)..=(x + 1).min(nx - 1) {
                    if std::mem::take(&mut dark[q * nx + p]) {
                        todo.push(q * nx + p);
                    }
                }
            }
        }
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        // The shadow at the edge of a scan is thin or mostly empty.
        if w as f32 * NET > 70.0 && h as f32 * NET > 50.0 && n * 3 > w * h {
            left += n;
            let b = r.map(|v| v as f32 * NET);
            out.images.push(read::Image { b: [b[0], b[1], b[2].min(out.w), b[3].min(out.h)], wide: (w as f32 * NET * 2.5) as u32, jpeg: None });
        }
    }
    left as f32 / (nx * ny) as f32
}

// ------------------------------------------------------------------ the document

fn marks(doc: &PdfDocument) -> Vec<Mark> {
    let b = doc.bindings();
    let d = b.get_handle_from_document(doc);
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Broken files have bookmarks that lead back to themselves.
    let mut todo: Vec<(FPDF_BOOKMARK, u8)> = vec![(std::ptr::null_mut(), 0)];
    while let Some((node, depth)) = todo.pop() {
        if out.len() > 20_000 || !node.is_null() && !seen.insert(node as usize) {
            continue;
        }
        unsafe {
            if !node.is_null() {
                todo.push((b.FPDFBookmark_GetNextSibling(d, node), depth));
                if todo.last().is_some_and(|t| t.0.is_null()) {
                    todo.pop();
                }
                let title = read::text16(|p, n| b.FPDFBookmark_GetTitle(node, p.cast(), n as _) as u32);
                let mut dest = b.FPDFBookmark_GetDest(d, node);
                if dest.is_null() {
                    let action = b.FPDFBookmark_GetAction(node);
                    if !action.is_null() {
                        dest = b.FPDFAction_GetDest(d, action);
                    }
                }
                if let Some(Target::Page(page, _)) = read::place(b, d, dest) {
                    out.push(Mark { depth, title, page });
                }
            }
            let child = b.FPDFBookmark_GetFirstChild(d, node);
            if !child.is_null() && depth < 12 {
                todo.push((child, depth + !node.is_null() as u8));
            }
        }
    }
    out
}

fn meta(pdf: &Pdf, doc: &mut Doc) {
    let b = pdf.doc.bindings();
    let d = b.get_handle_from_document(&pdf.doc);
    let get = |tag: &str| unsafe { read::text16(|p, n| b.FPDF_GetMetaText(d, tag, p.cast(), n as _) as u32) }.chars().filter(|c| !c.is_control()).take(300).collect::<String>().trim().to_string();
    let title = get("Title");
    let low = title.to_lowercase();
    let file = [".doc", ".docx", ".pdf", ".indd", ".qxd", ".tex", ".dvi", ".ppt", ".pptx", ".html", ".odt", ".txt", ".rtf", ".xls", ".xlsx"].iter().any(|e| low.ends_with(e));
    if !file && !low.starts_with("microsoft ") && !low.starts_with("untitled") && !low.starts_with("http") && low != "about:blank" && low.len() > 1 {
        doc.meta.title = title;
    }
    doc.meta.author = get("Author");
    doc.meta.language = unsafe { read::text16(|p, n| b.FPDFCatalog_GetLanguage(d, p, n as _) as u32) }.chars().take(20).filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
}

/// A guess from the text, for files that don't say.
fn language(doc: &Doc) -> String {
    let (mut kanas, mut hans, mut hangul, mut all) = (0, 0, 0, 0);
    let mut words = std::collections::HashMap::new();
    for b in &doc.blocks {
        let Block::Para(t, _) = b else { continue };
        let t = super::doc::plain(t);
        for c in t.chars().filter(|c| c.is_alphabetic()) {
            all += 1;
            kanas += kana(c) as usize;
            hans += kanji(c) as usize;
            hangul += ('\u{ac00}'..='\u{d7a3}').contains(&c) as usize;
        }
        for w in t.split(|c: char| !c.is_alphabetic()).filter(|w| (2..5).contains(&w.len())) {
            *words.entry(w.to_lowercase()).or_insert(0) += 1;
        }
        if all > 60_000 {
            break;
        }
    }
    if (kanas + hans) * 4 > all && all > 0 {
        return if kanas * 10 > hans { "ja" } else { "zh" }.into();
    }
    if hangul * 4 > all && all > 0 {
        return "ko".into();
    }
    let lists = [("en", "the and of to in that it was"), ("de", "der die und das ist nicht ein den"), ("fr", "le les et des une est dans pas"), ("es", "el los que una por las del con"), ("it", "il che di per non una sono gli"), ("nl", "de het een van en niet dat zijn"), ("pt", "que não os uma para com do em")];
    let score = |l: &str| l.split(' ').map(|w| words.get(w).copied().unwrap_or(0)).sum::<usize>();
    let mut best: Vec<(usize, &str)> = lists.iter().map(|l| (score(l.1), l.0)).collect();
    best.sort();
    let (n, name) = best[best.len() - 1];
    if n > 20 && n * 2 > best[best.len() - 2].0 * 3 { name.into() } else { String::new() }
}

/// Filled forms and notes typed on the page become part of it. Gives whether there were any.
fn settle(page: &PdfPage) -> bool {
    const TYPED: i32 = 3;
    const STAMP: i32 = 13;
    const FIELD: i32 = 20;
    let b = page.bindings();
    let handle = b.get_handle_from_page(page);
    unsafe {
        let any = (0..b.FPDFPage_GetAnnotCount(handle).min(5000)).any(|i| {
            let a = b.FPDFPage_GetAnnot(handle, i);
            if a.is_null() {
                return false;
            }
            let kind = b.FPDFAnnot_GetSubtype(a);
            b.FPDFPage_CloseAnnot(a);
            [TYPED, STAMP, FIELD].contains(&kind)
        });
        any && b.FPDFPage_Flatten(handle, 0) == 1
    }
}

pub fn doc(pdf: &Pdf, work: &Work) -> Result<Doc, String> {
    let mut doc = Doc::default();
    meta(pdf, &mut doc);
    let marks = marks(&pdf.doc);
    let mut faces = Faces::default();
    faces.all.push(Default::default());
    let mut scans = Scans::default();
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut held = 0;
    let count = pdf.len();
    for n in 0..count {
        (work.step)(0.95 * n as f32 / count as f32);
        sheets.push(sheet(pdf, n, &mut doc, &mut faces, &mut scans, &mut held).unwrap_or_default());
    }
    flow::build(sheets, &marks, &mut doc);
    (work.step)(0.98);
    unused(&mut doc);
    if doc.blocks.is_empty() && doc.cover.is_none() {
        return Err(tr("There is nothing to read in this PDF.").into());
    }
    if doc.meta.title.is_empty() {
        doc.meta.title = pdf.name.clone();
    }
    if doc.meta.language.is_empty() {
        doc.meta.language = language(&doc);
    }
    (work.step)(1.0);
    Ok(doc)
}

fn sheet(pdf: &Pdf, n: usize, doc: &mut Doc, faces: &mut Faces, scans: &mut Scans, held: &mut usize) -> Option<Sheet> {
    let mut page = pdf.doc.pages().get(n as PdfPageIndex).ok()?;
    let m = read::view(&page)?;
    // Links are gone once a form is settled.
    let links = read::links(&pdf.doc, &page, &m);
    if settle(&page) {
        drop(page);
        page = pdf.doc.pages().get(n as PdfPageIndex).ok()?;
    }
    let (mut read, bad) = read::page(&page, &m, links, faces)?;
    let sheet = read.w * read.h;
    let whole = [0.0, 0.0, read.w, read.h];
    let anything = !read.images.is_empty() || !read.shapes.is_empty() || !read.boxes.is_empty() || read.letters.len() > 3;
    let picture = read.images.iter().any(|i| area(i.b) > 0.5 * sheet);
    let few = read.letters.len() < 12 && (picture || read.shapes.len() > 60) || bad > 0.3 && read.letters.len() > 3 || read.letters.is_empty() && anything;
    let mut scan = read.hidden;
    if few && anything {
        let before = std::mem::take(&mut read.links);
        let shown = scans.read(&page, &mut read);
        read.links = before;
        scan = true;
        let letters = read.letters.iter().filter(|l| l.c.is_alphanumeric()).count();
        let sound = letters * 10 > read.letters.len() * 6;
        // A picture with a word in it stays a picture.
        if shown.is_none_or(|rest| !sound || letters < 3 || rest > 0.3 || rest > 0.12 && letters < 150) {
            read.images.clear();
            let dots: f32 = if *held > PLENTY { 1.2 } else { 2.2 };
            let image = draw(&page, whole, dots.min(LONGEST / read.w.max(read.h)), false)?;
            if image.pixels().all(|p| p.0.iter().all(|v| *v > 250)) {
                return None;
            }
            let packed = pack(&image)?;
            *held += packed.bytes.len();
            let k = doc.picture(&packed.bytes, packed.mime);
            if n == 0 && pdf.len() > 1 {
                doc.cover = Some(k);
                return None;
            }
            let area = layout::Area { x1: read.w, full: true, items: vec![Item::Shown(k, whole)], ..Default::default() };
            return Some(Sheet { areas: vec![area], w: read.w, h: read.h, vertical: false, turn: 0, scan, links: Vec::new() });
        }
    }
    let mut laid = layout::lay(&mut read, &faces.all);
    for item in laid.areas.iter_mut().flat_map(|a| &mut a.items) {
        if let Item::Picture(r, bare) = *item {
            if let Some(k) = keep(doc, held, &page, &read, r, bare, laid.turn) {
                *item = Item::Shown(k, r);
            }
        }
    }
    for a in &mut laid.areas {
        a.items.retain(|i| !matches!(i, Item::Picture(..)));
    }
    Some(Sheet { areas: laid.areas, w: read.w, h: read.h, vertical: laid.vertical, turn: laid.turn, scan, links: read.links.into_iter().map(|l| l.1).collect() })
}

/// Leaves out pictures nothing shows any more.
fn unused(doc: &mut Doc) {
    fn text(t: &mut [Inline], each: &mut dyn FnMut(&mut Shown)) {
        for i in t {
            match i {
                Inline::Picture(s) => each(s),
                Inline::Link(_, t) | Inline::Ruby(t, _) => text(t, each),
                Inline::Note(b) => b.iter_mut().for_each(|b| block(b, each)),
                _ => {}
            }
        }
    }
    fn block(b: &mut Block, each: &mut dyn FnMut(&mut Shown)) {
        match b {
            Block::Picture(s) => each(s),
            Block::Heading(_, t) | Block::Para(t, _) => text(t, each),
            Block::Quote(v) => v.iter_mut().for_each(|b| block(b, each)),
            Block::List(_, v) => v.iter_mut().flatten().for_each(|b| block(b, each)),
            Block::Table(t) => t.rows.iter_mut().flatten().flat_map(|c| &mut c.blocks).for_each(|b| block(b, each)),
            _ => {}
        }
    }
    let mut to = vec![None; doc.pictures.len()];
    let mut kept = Vec::new();
    let mut each = |n: &mut usize| {
        *n = *to[*n].get_or_insert_with(|| {
            kept.push(doc.pictures[*n].clone());
            kept.len() - 1
        });
    };
    doc.cover.iter_mut().for_each(&mut each);
    doc.blocks.iter_mut().for_each(|b| block(b, &mut |s| each(&mut s.picture)));
    doc.pictures = kept;
}

/// Every page as a picture, one after the other: JPEG or PNG.
pub fn pages(pdf: &Pdf, dpi: f32, as_jpeg: bool, each: &mut dyn FnMut(Picture) -> Result<(), String>, work: &Work) -> Result<(), String> {
    let count = pdf.len();
    for n in 0..count {
        (work.step)(n as f32 / count as f32);
        let failed = || fill("Page {n} can't be drawn.", &[("n", &(n + 1))]);
        let page = pdf.doc.pages().get(n as PdfPageIndex).map_err(|_| failed())?;
        let (w, h) = (page.width().value.max(1.0), page.height().value.max(1.0));
        let scale = (dpi / 72.0).min(14_000.0 / w.max(h)).min((100e6 / (w * h)).sqrt()).max(0.001);
        let image = draw(&page, [0.0, 0.0, w, h], scale, true).ok_or_else(failed)?;
        each(if as_jpeg { jpeg(&image, 90) } else { png(&image) }.ok_or_else(failed)?)?;
    }
    (work.step)(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PDF with one page for each text of PDF commands.
    fn made(pages: &[String]) -> Vec<u8> {
        let mut parts = vec!["<</Type/Catalog/Pages 2 0 R>>".to_string()];
        let kids: String = (0..pages.len()).map(|k| format!("{} 0 R ", 5 + 2 * k)).collect();
        parts.push(format!("<</Type/Pages/Kids[{kids}]/Count {}>>", pages.len()));
        parts.push("<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".into());
        parts.push("<</Type/Font/Subtype/Type1/BaseFont/Helvetica-Bold>>".into());
        for (k, p) in pages.iter().enumerate() {
            parts.push(format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 600]/Resources<</Font<</F 3 0 R/B 4 0 R>>>>/Contents {} 0 R>>", 6 + 2 * k));
            parts.push(format!("<</Length {}>>stream\n{p}\nendstream", p.len()));
        }
        let mut out = "%PDF-1.4\n".to_string();
        let mut at = Vec::new();
        for (k, p) in parts.iter().enumerate() {
            at.push(out.len());
            out += &format!("{} 0 obj{p}endobj\n", k + 1);
        }
        let start = out.len();
        out += &format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1);
        at.iter().for_each(|a| out += &format!("{a:010} 00000 n \n"));
        out += &format!("trailer<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF", at.len() + 1);
        out.into_bytes()
    }

    fn words(x: i32, y: i32, size: i32, font: char, t: &str) -> String {
        format!("BT /{font} {size} Tf {x} {y} Td ({t}) Tj ET\n")
    }

    /// All in one: PDFium can't do two things at once.
    #[test]
    fn a_small_pdf() {
        let _turn = crate::testing::turn();
        let dir = std::env::temp_dir().join("shorui-test-from-pdf");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("small.pdf");
        let long = ["The boats lay still along the old harbour wall and", "nobody in the village knew how long the extraordi-", "nary silence would last, or what had brought it to", "them in the middle of a summer that was so warm."];
        let page = |n: i32, title: &str, rows: &[&str]| {
            let mut p = words(50, 570, 8, 'F', "A Small Book") + &words(198, 25, 8, 'F', &n.to_string()) + &words(50, 520, 20, 'B', title);
            rows.iter().enumerate().for_each(|(k, t)| p += &words(50, 480 - 14 * k as i32, 11, 'F', t));
            p
        };
        std::fs::write(&file, made(&[page(1, "The Wall", &long), page(2, "The Boats", &long), page(3, "The Storm", &long)])).unwrap();
        let pdf = open(&file, None).unwrap();
        let steps = std::cell::Cell::new(0);
        let work = Work { step: &|_| steps.set(steps.get() + 1) };
        let made = doc(&pdf, &work).unwrap();
        assert!(steps.get() >= 3);
        let text = |b: &Block| match b {
            Block::Heading(_, text) | Block::Para(text, _) => text.iter().map(|t| if let Inline::Text(t, _) = t { t.as_str() } else { "" }).collect::<String>(),
            _ => "?".into(),
        };
        let all: Vec<String> = made.blocks.iter().map(text).collect();
        let body = long.join(" ").replace("extraordi- nary", "extraordinary");
        assert_eq!(all, ["The Wall", &body, "The Boats", &body, "The Storm", &body]);
        assert!(matches!(made.blocks[2], Block::Heading(..)));
        // Words that stand sideways come along. A stamp along the edge and a watermark don't.
        let side = dir.join("side.pdf");
        let turned = |x: i32, y: i32, size: i32, t: &str| format!("BT /F {size} Tf 0 1 -1 0 {x} {y} Tm ({t}) Tj ET\n");
        std::fs::write(&side, self::made(&[page(1, "The Wall", &long) + &turned(200, 300, 11, "Total") + &turned(12, 200, 11, "Stamped") + &turned(300, 100, 60, "DRAFT")])).unwrap();
        let all = format!("{:?}", doc(&open(&side, None).unwrap(), &work).unwrap().blocks);
        assert!(all.contains("Total") && all.contains("The boats lay still") && !all.contains("Stamped") && !all.contains("DRAFT"), "{all}");
        let mut sizes = Vec::new();
        for jpeg in [true, false] {
            pages(&pdf, 72.0, jpeg, &mut |p| Ok(sizes.push(image::load_from_memory(&p.bytes).unwrap().to_rgb8().dimensions())), &work).unwrap();
        }
        assert_eq!(sizes, [(400, 600); 6]);
        let bad = dir.join("bad.pdf");
        std::fs::write(&bad, b"not a PDF").unwrap();
        assert!(open(&bad, None).is_err_and(|e| e.contains("isn't a PDF")));
    }
}
