//! The PDFium worker. PDFium is single-threaded, so one thread owns the library and every open
//! document. The UI sends requests and gets back ready-to-draw textures; it never waits.
//! On Android the same worker runs behind android/core/src/pdf.rs, with a stand-in for egui.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::raw::c_int,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::SystemTime,
};

use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{ColorImage, TextureHandle, TextureOptions};
use pdfium_render::prelude::*;

use crate::{
    ocr::{self, Kind, Recognised},
    settings::write_safely,
    words::{self, count, fill, key, tr},
};

/// Tile edge in device pixels.
pub const TILE: u32 = 1024;
/// How many parsed pages stay loaded for fast re-rendering.
const PAGE_CACHE: usize = 24;
/// How many of those may be scans: PDFium keeps their pictures unpacked, 10 MB and more each.
const SCAN_CACHE: usize = if cfg!(windows) { 8 } else { 2 };
/// How much of a document's plain text is kept for searching.
const LETTERS: usize = if cfg!(windows) { 64 << 20 } else { 16 << 20 };
/// Undo history: how many steps, and how much memory whole-document snapshots may hold.
const UNDO_STEPS: usize = 40;
const UNDO_BYTES: usize = if cfg!(windows) { 512 << 20 } else { 96 << 20 };
/// Files up to this size are read into memory, so nothing stays locked and a file that changes or
/// goes away (a USB stick, a program saving over it) can't garble the open document.
const IN_MEMORY: u64 = 64 << 20;
/// How much memory such files may take together. Past it, they are read from disk as needed.
const IN_MEMORY_ALL: usize = 1 << 30;
/// Texts in a PDF that are only shown are cut here: some have megabytes of them.
const SHOWN: usize = 2000;
/// This one is known by the shelf.
pub const SECURED: &str = key("It uses a kind of protection Shorui can't open.");
const UNREADABLE: &str = key("Something in the file is damaged.");
const NOT_THERE: &str = key("It isn't there any more.");
/// Cropping leaves at least this much of a page each way, in points: about 1 cm.
pub const LEAST: f32 = 28.35;

// Annotation subtypes, from the PDF specification as PDFium numbers them.
const ANNOT_TEXT: c_int = 1;
const ANNOT_HIGHLIGHT: c_int = 9;
const ANNOT_UNDERLINE: c_int = 10;
const ANNOT_SQUIGGLY: c_int = 11;
const ANNOT_STRIKEOUT: c_int = 12;
const ANNOT_INK: c_int = 15;
const ANNOT_FLAG_PRINT: c_int = 4;

pub type DocId = u64;

/// Generation counters. The UI bumps one to make every older queued request of that kind stale.
#[derive(Default)]
pub struct Gens {
    pub tile: AtomicU64,
    pub thumb: AtomicU64,
    pub search: AtomicU64,
    /// Whether pages without text are run through OCR.
    pub ocr: AtomicBool,
    /// Night reading: pages are drawn light on dark.
    pub night: AtomicBool,
    /// Which OCR engine is running and how, for Settings.
    pub ocr_status: ocr::SharedStatus,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Markup {
    Highlight,
    Underline,
    Strikeout,
}

/// A change to a document. Positions are (page, character index); points are in top-left page
/// points, the same space as [`PageText::boxes`].
pub enum Edit {
    Rotate { pages: Vec<u32>, clockwise: bool },
    Delete { pages: Vec<u32> },
    /// Moves pages so they sit, in order, just before the page currently at `before`.
    Move { pages: Vec<u32>, before: u32 },
    /// Inserts every page of another PDF before the page currently at `at`.
    Insert { path: PathBuf, at: u32 },
    Markup { kind: Markup, from: (u32, u32), to: (u32, u32), color: [u8; 3] },
    Note { page: u32, at: [f32; 2], text: String },
    Ink { page: u32, points: Vec<[f32; 2]>, color: [u8; 3], width: f32 },
    /// Hides what is outside a frame (left, top, right, bottom) that was drawn on `page`, on all these pages. It stays
    /// in the file.
    Crop { page: u32, frame: [f32; 4], pages: Vec<u32> },
    /// Shows all of these pages again.
    Uncrop { pages: Vec<u32> },
    /// Puts an empty page before or after this one, as large as it is seen.
    Blank { page: u32, after: bool },
    /// Removes the topmost annotation under a point.
    RemoveAnnot { page: u32, at: [f32; 2] },
    /// A drawing, shape, text box or note: see marks.rs.
    Mark(marks::Change),
    /// Fills in the field with this number and name.
    Fill { page: u32, index: c_int, name: String, value: forms::Value },
    /// Takes what is in these places out of the document for good, and who made it unless that is to stay.
    Redact { marks: Vec<(u32, [f32; 4])>, keep_maker: bool },
}

/// For an `Edit` that means the pages as they are when its turn comes.
pub const NOW: u64 = u64::MAX;

pub enum Req {
    Open { id: DocId, path: PathBuf, password: Option<String> },
    Close { id: DocId },
    Tile { id: DocId, page: u32, scale: f32, tx: u32, ty: u32, stamp: u64 },
    Thumb { id: DocId, page: u32, width: u32, stamp: u64 },
    /// `over`: also when that breaks the signature in the file.
    Save { id: DocId, path: PathBuf, over: bool },
    /// Text, links and annotation areas of one page.
    Text { id: DocId, page: u32 },
    /// The marks on a page, to select and erase.
    Marks { id: DocId, page: u32 },
    /// Search of the whole document. A newer search stamp cancels this one.
    Search { id: DocId, query: String, stamp: u64, case: bool, whole: bool },
    /// The text between two (page, character) positions, inclusive.
    Copy { id: DocId, from: (u32, u32), to: (u32, u32) },
    /// Which of these pages have hidden edges.
    Cropped { id: DocId, pages: Vec<u32> },
    /// The places to fill in on one page.
    Fields { id: DocId, page: u32 },
    /// `seen`: the epoch of the pages it was made for. They may have changed since then.
    Edit { id: DocId, edit: Edit, seen: u64 },
    Undo { id: DocId },
    Redo { id: DocId },
    /// Writes the given pages to a new PDF.
    Extract { id: DocId, pages: Vec<u32>, path: PathBuf },
    #[cfg(windows)]
    Print { id: DocId, job: crate::print::Job },
    /// The first page of a file that isn't open, small, for the start screen.
    Cover { path: PathBuf, width: u32 },
    /// From the bookshelf (render_pages.rs), which waits for the answer.
    Call(pages::Call),
    /// From a helper thread: a file to open has been read, or can't be.
    Loaded { id: DocId, path: PathBuf, password: Option<String>, source: std::io::Result<Source> },
    /// From a helper thread: the file a cover was asked for.
    CoverFile { path: PathBuf, width: u32, file: Option<File> },
    /// Switches the OCR engine. Text read by the previous one is dropped.
    OcrEngine(Kind),
    /// Makes a copy whose scanned pages can be searched (render_scans.rs), or stops doing it.
    #[cfg(windows)]
    Searchable { id: DocId, path: PathBuf },
    #[cfg(windows)]
    StopSearchable { id: DocId },
    /// From the OCR thread: a page has been read. `result` is None when no engine could run.
    Ocr { id: DocId, page: u32, epoch: u64, kind: Kind, stand_in: bool, result: Option<Recognised> },
}

#[path = "night.rs"]
mod night;
#[cfg(not(target_os = "android"))]
pub use night::flip as to_night;
#[path = "render_pages.rs"]
pub mod pages;
#[cfg(windows)]
#[path = "render_scans.rs"]
pub mod scans;
#[path = "marks.rs"]
pub mod marks;
#[path = "render_forms.rs"]
pub mod forms;
#[path = "pdf_file.rs"]
mod pdf_file;
#[path = "redact.rs"]
mod redact;
#[path = "render_redact.rs"]
mod redacting;
#[path = "snapshots.rs"]
mod snapshots;
use snapshots::Snapshot;

static WORKER: OnceLock<Sender<Req>> = OnceLock::new();

#[derive(Clone, PartialEq)]
pub enum Link {
    Page(u32),
    Uri(String),
}

/// One outline (bookmark) entry: nesting depth, title and target page.
#[derive(Clone)]
pub struct OutlineItem {
    pub depth: u8,
    pub title: String,
    pub page: Option<u32>,
}

/// The characters of a page in reading order, each with its box in points from the page's
/// top-left corner (after page rotation). Characters without a shape have an empty box.
pub struct PageText {
    pub chars: Vec<char>,
    pub boxes: Vec<[f32; 4]>,
    /// Areas covered by annotations Shorui can remove, in the same space as `boxes`.
    pub marks: Vec<[f32; 4]>,
    /// Sticky notes: where they are and what they say.
    pub notes: Vec<([f32; 4], String)>,
    pub links: Vec<([f32; 4], Link)>,
    /// True when the characters came from OCR of a scanned page.
    pub ocr: bool,
    /// True once OCR has been considered for this page, so it isn't tried again.
    ocr_checked: bool,
    /// PDF page space to top-left points: origin, then the images of the x and y unit vectors.
    m: [f32; 6],
}

impl PageText {
    #[cfg(test)]
    pub fn made(chars: Vec<char>, boxes: Vec<[f32; 4]>) -> Self {
        Self { chars, boxes, marks: Vec::new(), notes: Vec::new(), links: Vec::new(), ocr: false, ocr_checked: true, m: [0.0, 0.0, 1.0, 0.0, 0.0, 1.0] }
    }

    /// One line of letters this wide, for tests of the window.
    #[cfg(all(test, windows))]
    pub fn line(text: &str, [x, y]: [f32; 2], wide: f32) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let boxes = (0..chars.len()).map(|k| [x + k as f32 * wide, y, x + (k + 1) as f32 * wide, y + wide]).collect();
        Self::made(chars, boxes)
    }

    fn to_view(&self, x: f32, y: f32) -> (f32, f32) {
        let m = &self.m;
        (m[0] + m[2] * x + m[4] * y, m[1] + m[3] * x + m[5] * y)
    }

    fn to_page(&self, vx: f32, vy: f32) -> (f32, f32) {
        let m = &self.m;
        let det = m[2] * m[5] - m[4] * m[3];
        let (dx, dy) = (vx - m[0], vy - m[1]);
        ((dx * m[5] - m[4] * dy) / det, (m[2] * dy - m[3] * dx) / det)
    }

    /// A PDF-space rectangle [left, bottom, right, top] as [x0, y0, x1, y1] in top-left points.
    fn rect_to_view(&self, r: [f32; 4]) -> [f32; 4] {
        let (x0, y0) = self.to_view(r[0], r[1]);
        let (x1, y1) = self.to_view(r[2], r[3]);
        [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
    }

    /// A top-left-points rectangle as [left, bottom, right, top] in PDF page space.
    fn rect_to_page(&self, r: &[f32; 4]) -> [f32; 4] {
        let (x0, y0) = self.to_page(r[0], r[1]);
        let (x1, y1) = self.to_page(r[2], r[3]);
        [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
    }
}

/// Merges character boxes into one rectangle per line. Lines may run across the page or, on
/// rotated pages, down it.
pub fn line_rects(boxes: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let mut out: Vec<[f32; 4]> = Vec::new();
    // Whether the rectangle being built runs down the page; unknown while it is one character.
    let mut vertical: Option<bool> = None;
    for b in boxes {
        let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
        if bw <= 0.0 || bh <= 0.0 {
            continue;
        }
        if let Some(cur) = out.last_mut() {
            let (cw, ch) = (cur[2] - cur[0], cur[3] - cur[1]);
            let y_overlap = cur[3].min(b[3]) - cur[1].max(b[1]);
            let x_overlap = cur[2].min(b[2]) - cur[0].max(b[0]);
            let (min_h, min_w) = (ch.min(bh), cw.min(bw));
            let across = vertical != Some(true) && y_overlap > 0.5 * min_h && b[0] >= cur[0] - min_h;
            let down = !across && vertical != Some(false) && x_overlap > 0.7 * min_w && -y_overlap < 0.6 * min_w;
            if across || down {
                vertical = Some(down);
                cur[0] = cur[0].min(b[0]);
                cur[1] = cur[1].min(b[1]);
                cur[2] = cur[2].max(b[2]);
                cur[3] = cur[3].max(b[3]);
                continue;
            }
        }
        vertical = None;
        out.push(*b);
    }
    out
}

/// One search match: a rectangle per line it spans, and the words around it.
pub struct Found {
    pub rects: Vec<[f32; 4]>,
    pub before: String,
    pub matched: String,
    pub after: String,
}

pub enum Resp {
    Fatal(String),
    Opened { id: DocId, sizes: Vec<[f32; 2]>, outline: Vec<OutlineItem> },
    OpenFailed { id: DocId, error: String, needs_password: bool, missing: bool },
    /// `night`: drawn for night reading. By the time it arrives, that may have been switched.
    Tile { id: DocId, epoch: u64, night: bool, page: u32, scale: f32, tx: u32, ty: u32, tex: TextureHandle, bytes: usize },
    Thumb { id: DocId, epoch: u64, night: bool, page: u32, tex: TextureHandle },
    /// The document changed. `pages` set: only those pages need redrawing (annotations).
    /// Otherwise the page list itself changed and everything is laid out again.
    Edited {
        id: DocId,
        epoch: u64,
        /// Empty when `pages` is set: nothing about them changed.
        sizes: Vec<[f32; 2]>,
        outline: Vec<OutlineItem>,
        pages: Option<Vec<u32>>,
        /// Page numbers may mean other pages now.
        moved: bool,
        note: &'static str,
        can_undo: bool,
        can_redo: bool,
    },
    EditFailed { error: String },
    /// The window's `Edit`, `Undo` or `Redo` is dealt with, whatever came of it. One for each, after the rest.
    EditDone { id: DocId },
    /// The same for `Save`, `Extract` and `Print`.
    JobDone,
    Saved { id: DocId, path: PathBuf },
    SaveFailed { id: DocId, error: String },
    /// Not saved: the file has a signature that wouldn't count any more. Asks for `Save` again.
    Signed { id: DocId },
    Text { id: DocId, epoch: u64, page: u32, text: Arc<PageText> },
    Marks { id: DocId, epoch: u64, page: u32, items: Arc<Vec<marks::Item>> },
    Hits { id: DocId, stamp: u64, page: u32, hits: Vec<Found> },
    /// The search is waiting for OCR to read this page.
    SearchReading { id: DocId, stamp: u64, page: u32 },
    SearchDone { id: DocId, stamp: u64 },
    /// Some pages that have hidden edges.
    Cropped { id: DocId, epoch: u64, pages: Vec<u32> },
    /// `other`: a form of a kind that can only be shown.
    Fields { id: DocId, epoch: u64, page: u32, fields: Arc<Vec<forms::Field>>, signed: bool, other: bool },
    /// Saved after a redaction: there is no way back any more.
    Final { id: DocId },
    Cover { path: PathBuf, night: bool, tex: Option<TextureHandle>, pages: u32 },
    Copied(String),
    /// How far a searchable copy is, or that nothing is being made any more.
    #[cfg(windows)]
    Searchable { step: Option<(DocId, scans::Step)> },
    /// A one-line result to show the user: extract and print outcomes.
    Notice { text: String, error: bool },
}

pub fn spawn(ctx: egui::Context, gens: Arc<Gens>, kind: Kind) -> (Sender<Req>, Receiver<Resp>) {
    let (req_tx, req_rx) = unbounded();
    let (resp_tx, resp_rx) = unbounded();
    let _ = WORKER.set(req_tx.clone());
    let ocr_tx = ocr::spawn(req_tx.clone(), gens.ocr_status.clone(), ctx.clone());
    let _ = ocr_tx.send(ocr::Msg::Use(kind));
    std::thread::Builder::new()
        .name("pdfium".into())
        .spawn({
            let self_tx = req_tx.clone();
            move || run(ctx, gens, req_rx, resp_tx, ocr_tx, self_tx, kind)
        })
        .expect("spawn pdfium thread");
    (req_tx, resp_rx)
}

/// An annotation to create, in PDF page space.
#[derive(Clone)]
enum AnnotSpec {
    Markup { page: u32, kind: Markup, rects: Vec<[f32; 4]>, color: [u8; 3] },
    Note { page: u32, at: [f32; 2], text: String },
    Mark { page: u32, mark: marks::Mark },
}

impl AnnotSpec {
    fn page(&self) -> u32 {
        match self {
            AnnotSpec::Markup { page, .. } | AnnotSpec::Note { page, .. } | AnnotSpec::Mark { page, .. } => *page,
        }
    }
}

/// How a page lies: what is visible of it in its own directions (left, bottom, right, top), and how many quarters it is
/// turned clockwise.
#[derive(Clone, Copy)]
struct Lie {
    seen: [f32; 4],
    quarters: u8,
}

impl Lie {
    fn of(page: &PdfPage<'static>) -> Result<Self, PdfiumError> {
        use PdfPageRenderRotation::*;
        let quarters = match page.rotation()? {
            None => 0,
            Degrees90 => 1,
            Degrees180 => 2,
            Degrees270 => 3,
        };
        Ok(Self { seen: sides(&page.boundaries().bounding()?.bounds), quarters })
    }

    /// A point given in points from the top-left corner as it is seen, in the page's own directions.
    fn to_page(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let [l, b, r, t] = self.seen;
        match self.quarters {
            0 => [l + x, t - y],
            1 => [l + y, b + x],
            2 => [r - x, b + y],
            _ => [r - y, t - x],
        }
    }

    /// The way back.
    fn to_view(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let [l, b, r, t] = self.seen;
        match self.quarters {
            0 => [x - l, t - y],
            1 => [y - b, x - l],
            2 => [r - x, y - b],
            _ => [t - y, r - x],
        }
    }

    /// Width and height as it is seen.
    fn size(&self) -> [f32; 2] {
        let [l, b, r, t] = self.seen;
        if self.quarters % 2 == 0 { [r - l, t - b] } else { [t - b, r - l] }
    }
}

/// Two opposite corners as a rectangle: the smaller numbers first.
fn between(a: [f32; 2], b: [f32; 2]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]
}

/// Left, bottom, right and top.
fn sides(r: &PdfRect) -> [f32; 4] {
    [r.left().value, r.bottom().value, r.right().value, r.top().value]
}

/// Sets what is visible of a page (its CropBox). The engine never says that it couldn't, so this looks.
fn show_only(page: &mut PdfPage<'static>, [l, b, r, t]: [f32; 4]) -> Result<(), PdfiumError> {
    page.boundaries_mut().set_crop(PdfRect::new_from_values(b, l, t, r))?;
    let now = Lie::of(page)?.seen;
    if now.iter().zip([l, b, r, t]).any(|(a, b)| (a - b).abs() > 0.1) {
        return Err(PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::Unknown));
    }
    Ok(())
}

/// All of a page (its MediaBox), if some of it is hidden.
fn whole(page: &mut PdfPage<'static>) -> Option<[f32; 4]> {
    let seen = Lie::of(page).ok()?.seen;
    let own = page.boundaries().media().map(|m| sides(&m.bounds)).ok().filter(|m| m[2] > m[0] && m[3] > m[1]);
    let all = match own {
        Some(all) => all,
        None => {
            // It has the size all pages of the file have, which the engine doesn't tell. With far too much shown, all is.
            let before = page.boundaries().crop().ok()?.bounds;
            const FAR: f32 = 1e7;
            page.boundaries_mut().set_crop(PdfRect::new_from_values(-FAR, -FAR, FAR, FAR)).ok()?;
            let all = Lie::of(page).map(|l| l.seen);
            page.boundaries_mut().set_crop(before).ok()?;
            all.ok()?
        }
    };
    // Less than that is only rounding.
    all.iter().zip(seen).any(|(a, b)| (a - b).abs() > 0.5).then_some(all)
}

/// One reversible step. Running a step returns the step that undoes it.
enum Step {
    Rotate { pages: Vec<u32>, clockwise: bool },
    /// Single-page moves applied in order: the page at index `.0` ends up at index `.1`.
    Moves(Vec<(u32, u32)>),
    AddAnnots(Vec<AnnotSpec>),
    /// What is to be visible of these pages, in their own directions: left, bottom, right, top.
    Show(Vec<(u32, [f32; 4])>),
    /// Makes an empty page of this size at this place, or takes it out again.
    Blank(u32, [f32; 2]),
    Unblank(u32, [f32; 2]),
    /// Removes the newest annotation on each spec's page, last spec first.
    PopAnnots(Vec<AnnotSpec>),
    /// Puts something else into the annotation with this number on this page.
    Mark { page: u32, index: c_int, state: marks::State },
    /// Replaces the whole document with these bytes, and what that does to the page numbers. Used for edits with no
    /// cheap inverse.
    Restore(Snapshot, Shift),
    Fill { page: u32, index: c_int, value: forms::Value },
    /// The document before a redaction, and after it.
    Unredact(Snapshot),
    Redact(Snapshot),
}

impl Step {
    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.whole().map_or(0, |s| s.bytes().len())
    }

    fn whole(&self) -> Option<&Snapshot> {
        if let Step::Restore(s, _) | Step::Unredact(s) | Step::Redact(s) = self { Some(s) } else { None }
    }
}

/// A file's contents, and what it looked like when it was opened.
pub struct Source {
    data: Data,
    stamp: Stamp,
}

enum Data {
    Bytes(Vec<u8>, Held),
    File(File),
}

/// Memory taken by opened files, given back when dropped.
struct Held(usize);
static HELD: AtomicUsize = AtomicUsize::new(0);

impl Held {
    fn take(len: usize) -> Option<Self> {
        let held = Held(len);
        (HELD.fetch_add(len, Ordering::Relaxed) + len <= IN_MEMORY_ALL).then_some(held)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        HELD.fetch_sub(self.0, Ordering::Relaxed);
    }
}

type Stamp = (Option<SystemTime>, u64);

fn stamp_of(m: &std::fs::Metadata) -> Stamp {
    (m.modified().ok(), m.len())
}

fn read_source(path: &Path) -> std::io::Result<Source> {
    let mut f = crate::books::files::open(path)?;
    let stamp = stamp_of(&f.metadata()?);
    if stamp.1 <= IN_MEMORY {
        if let Some(held) = Held::take(stamp.1 as usize) {
            let mut bytes = Vec::with_capacity(stamp.1 as usize);
            f.read_to_end(&mut bytes)?;
            return Ok(Source { data: Data::Bytes(bytes, held), stamp });
        }
    }
    Ok(Source { data: Data::File(f), stamp })
}

fn explain_io(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => tr("The file isn't there any more.").into(),
        std::io::ErrorKind::PermissionDenied => if cfg!(windows) { tr("Windows doesn't let Shorui use it.") } else { tr("Android doesn't let Shorui use it.") }.into(),
        _ => e.to_string(),
    }
}

/// For the problem log. Not a file that is gone, or that has a password.
fn note_unopened(e: &PdfiumError) {
    let normal = match e {
        PdfiumError::IoError(io) => io.kind() == std::io::ErrorKind::NotFound,
        e => matches!(e, PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)),
    };
    if !normal {
        shorui_problems::unreadable();
    }
}

fn explain(e: &PdfiumError) -> String {
    use PdfiumInternalError::*;
    match e {
        PdfiumError::IoError(io) => explain_io(io),
        PdfiumError::PdfiumLibraryInternalError(FormatError | FileError) => tr("It isn't a PDF, or it is damaged.").into(),
        PdfiumError::PdfiumLibraryInternalError(PasswordError) => tr("It is locked with a password.").into(),
        PdfiumError::PdfiumLibraryInternalError(SecurityError) => tr(SECURED).into(),
        _ => tr(UNREADABLE).into(),
    }
}

/// What a change does to the page numbers.
#[derive(Clone)]
enum Shift {
    /// Pages come in. These are their numbers then, in order.
    In(Vec<u32>),
    /// These go, in order.
    Out(Vec<u32>),
    /// As in [`Step::Moves`].
    Moves(Vec<(u32, u32)>),
}

impl Shift {
    /// The number a page has after it. None if it is gone.
    fn now(&self, page: u32) -> Option<u32> {
        match self {
            Shift::In(new) => Some(new.iter().fold(page, |p, n| p + u32::from(*n <= p))),
            Shift::Out(gone) if gone.contains(&page) => None,
            Shift::Out(gone) => Some(page - gone.iter().filter(|g| **g < page).count() as u32),
            Shift::Moves(moves) => Some(moves.iter().fold(page, |p, &(from, to)| match p {
                _ if p == from => to,
                _ if from < p && p <= to => p - 1,
                _ if to <= p && p < from => p + 1,
                _ => p,
            })),
        }
    }

    /// What undoing it does.
    fn back(self) -> Self {
        match self {
            Shift::In(p) => Shift::Out(p),
            Shift::Out(p) => Shift::In(p),
            Shift::Moves(m) => Shift::Moves(back(&m)),
        }
    }
}

fn back(moves: &[(u32, u32)]) -> Vec<(u32, u32)> {
    moves.iter().rev().map(|&(from, to)| (to, from)).collect()
}

/// What a step touched: every page, how some of them lie (and lay before), or just the annotations of some.
enum Changed {
    All(Shift),
    Turned(Vec<(u32, Lie)>),
    Pages(Vec<u32>),
}

struct Doc {
    doc: PdfDocument<'static>,
    path: PathBuf,
    epoch: u64,
    /// Bumped whenever pages are added, removed, moved or rotated, so OCR results for an older
    /// page order are recognised and dropped.
    layout: u64,
    password: Option<String>,
    /// What the file on disk looked like when it was opened or last saved.
    stamp: Stamp,
    /// For a big file read from disk as needed: the file, and its stamp then.
    file: Option<(File, Stamp)>,
    /// The file has a digital signature.
    signed: bool,
    /// How many redactions are in effect that aren't saved yet.
    redacted: u32,
    _held: Option<Held>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The latest changes to the pages and the epoch each began, for what was begun before them.
    past: VecDeque<(u64, Changed)>,
    /// Recognised text of scanned pages, kept so each page is read once.
    ocr: HashMap<u32, Arc<Recognised>>,
    /// The letters of pages read so far, as `normalise` gives them, and whether OCR had its say: a search opens only
    /// pages that have the word.
    letters: HashMap<u32, (String, bool)>,
    /// How many bytes those are.
    lettered: usize,
    /// True while the page order is still the file's, so recognised text can go in the disk cache.
    pristine: bool,
    cache_loaded: bool,
    /// Identifies the file's contents in the disk cache; worked out on first use.
    key: Option<String>,
}

impl Doc {
    fn forget_letters(&mut self) {
        self.letters.clear();
        self.lettered = 0;
    }

    /// The number now of a page that had this one in epoch `seen`, and how it lay then if that is different.
    fn since(&self, seen: u64, page: u32) -> Option<(u32, Option<Lie>)> {
        self.past.iter().filter(|(epoch, _)| *epoch > seen).try_fold((page, None), |(page, lay), (_, change)| match change {
            Changed::All(shift) => Some((shift.now(page)?, lay)),
            Changed::Turned(before) => Some((page, lay.or_else(|| before.iter().find(|b| b.0 == page).map(|b| b.1)))),
            Changed::Pages(_) => Some((page, lay)),
        })
    }

    /// Most of a big file is still only on the disk: it has to be there, and be the same.
    fn whole(&self) -> Result<(), PdfiumError> {
        let Some((mut f, stamp)) = self.file.as_ref().and_then(|(f, s)| Some((f.try_clone().ok()?, *s))) else { return Ok(()) };
        let same = f.metadata().is_ok_and(|m| stamp_of(&m) == stamp)
            && f.seek(SeekFrom::End(-1)).is_ok()
            && f.read_exact(&mut [0]).is_ok();
        if !same {
            shorui_problems::not_made();
            return Err(PdfiumError::IoError(std::io::Error::other(tr("The file you opened has changed or can't be reached, so a copy would have holes."))));
        }
        Ok(())
    }

    /// What its recognised text goes by in the disk cache. Nothing once another program has changed the file: the
    /// pages here are still the old ones.
    fn cache_key(&self) -> Option<String> {
        let key = ocr::file_key(&self.path)?;
        std::fs::metadata(&self.path).is_ok_and(|m| stamp_of(&m) == self.stamp).then_some(key)
    }
}

/// Renders a page for OCR at about 180 dpi, white behind it, annotations left out.
fn render_for_ocr(page: &PdfPage<'static>) -> Option<(Vec<u8>, u32, u32, f32)> {
    let (wpt, hpt) = (page.width().value.max(1.0), page.height().value.max(1.0));
    let scale = 2.5f32.min(3200.0 / wpt.max(hpt));
    let (pw, ph) = ((wpt * scale).round().max(1.0) as i32, (hpt * scale).round().max(1.0) as i32);
    let mut bitmap = PdfBitmap::empty(pw, ph, PdfBitmapFormat::BGRA).ok()?;
    let config = PdfRenderConfig::new()
        .set_target_size(pw, ph)
        .set_format(PdfBitmapFormat::BGRA)
        .set_clear_color(PdfColor::new(255, 255, 255, 255))
        .render_annotations(false);
    page.render_into_bitmap_with_config(&mut bitmap, &config).ok()?;
    let raw = bitmap.as_raw_bytes();
    let stride = raw.len() / ph as usize;
    if stride < pw as usize * 4 {
        return None;
    }
    let bgra: Vec<u8> = if stride == pw as usize * 4 {
        raw
    } else {
        raw.chunks_exact(stride).flat_map(|row| row[..pw as usize * 4].iter().copied()).collect()
    };
    Some((bgra, pw as u32, ph as u32, scale))
}

/// A page's text, or word that OCR is still reading it.
enum Text {
    Ready(Arc<PageText>),
    Reading,
}

struct Worker {
    pdfium: &'static Pdfium,
    docs: HashMap<DocId, Doc>,
    pages: VecDeque<((DocId, u32), PdfPage<'static>)>,
    texts: VecDeque<((DocId, u32), Arc<PageText>)>,
    /// The photographs on pages, for night reading, and at which epoch they were there.
    photos: HashMap<(DocId, u32), (u64, Photos)>,
    ctx: egui::Context,
    out: Sender<Resp>,
    gens: Arc<Gens>,
    ocr_tx: Sender<ocr::Msg>,
    /// The worker's own request queue, for results that don't come from the OCR thread.
    self_tx: Sender<Req>,
    ocr_kind: Kind,
    /// The page the OCR thread is reading, and the pages waiting their turn (visible pages first).
    ocr_busy: Option<(DocId, u32)>,
    /// The page that was being read when the engine was chosen anew: what comes back for it is the old engine's.
    ocr_old: Option<(DocId, u32)>,
    ocr_queue: VecDeque<(DocId, u32)>,
    /// Pages the UI asked for text of that are being read.
    text_waiters: HashSet<(DocId, u32)>,
    /// A copy that waits for OCR of its next page.
    copying: Option<CopyJob>,
    /// Files being read by a helper thread. Closing one forgets it.
    opening: HashSet<DocId>,
    #[cfg(windows)]
    making: Option<scans::Making>,
}

struct CopyJob {
    id: DocId,
    from: (u32, u32),
    to: (u32, u32),
    /// The page to take next, and the text so far.
    next: u32,
    out: String,
}

struct TileJob {
    id: DocId,
    page: u32,
    scale: f32,
    tx: u32,
    ty: u32,
    stamp: u64,
}

struct ThumbJob {
    id: DocId,
    page: u32,
    width: u32,
    stamp: u64,
}

struct SearchJob {
    id: DocId,
    query: Vec<char>,
    stamp: u64,
    next: u32,
    case: bool,
    whole: bool,
    /// Waiting for OCR to read page `next`.
    waiting: bool,
}

/// PDFium's signs for a word split at the end of a line.
fn split_sign(c: char) -> bool {
    matches!(c, '\u{2}' | '\u{fffe}' | '\u{ffff}')
}

/// Japanese and Chinese letters and their punctuation, which are written without spaces.
pub fn cjk(c: char) -> bool {
    matches!(c, '\u{3001}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff01}'..='\u{ff9f}' | '\u{20000}'..='\u{3ffff}')
}

/// Turns every whitespace run into one space (lower-casing too, unless `case`), keeping each output character's
/// index in the input. A word split at the end of a line comes out whole, and so does Japanese and Chinese text
/// that goes on in the next line.
fn normalise(chars: impl Iterator<Item = char>, case: bool) -> Vec<(char, usize)> {
    let chars: Vec<char> = chars.collect();
    let line_end = |c: Option<&char>| matches!(c, Some('\r' | '\n'));
    let mut out: Vec<(char, usize)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let (c, at) = (chars[i], i);
        i += 1;
        if split_sign(c) || c == '\u{ad}' {
            while line_end(chars.get(i)) {
                i += 1;
            }
        } else if c.is_whitespace() {
            while chars.get(i).is_some_and(|c| c.is_whitespace()) {
                i += 1;
            }
            let goes_on = out.last().is_some_and(|l| cjk(l.0)) && chars.get(i).is_some_and(|c| cjk(*c)) && chars[at..i].iter().any(|c| line_end(Some(c)));
            if !goes_on && out.last().is_some_and(|l| l.0 != ' ') {
                out.push((' ', at));
            }
        } else if case {
            out.push((c, at));
        } else {
            out.push((c.to_lowercase().next().unwrap_or(c), at));
        }
    }
    out
}

/// Text as it is copied: words split at the end of a line are whole again.
fn copied(chars: &[char]) -> String {
    let mut out = String::new();
    let mut split = false;
    for &c in chars {
        if split_sign(c) {
            split = true;
        } else if !(split && matches!(c, '\r' | '\n')) {
            split = false;
            out.push(c);
        }
    }
    out
}

/// Up to `n` characters of page text, each whitespace run shown as one space.
fn snippet(chars: &[char], n: usize, from_end: bool) -> String {
    let mut out: Vec<char> = Vec::new();
    let clean = |c: char| if c.is_whitespace() || split_sign(c) { ' ' } else { c };
    let it: Box<dyn Iterator<Item = &char>> = if from_end { Box::new(chars.iter().rev()) } else { Box::new(chars.iter()) };
    for &c in it.take(n) {
        let c = clean(c);
        if !(c == ' ' && out.last() == Some(&' ')) {
            out.push(c);
        }
    }
    if from_end {
        out.reverse();
    }
    out.into_iter().collect()
}

/// Every occurrence of the job's query (already normalised) on a page.
fn find(text: &PageText, job: &SearchJob) -> Vec<Found> {
    let query = &job.query;
    let norm = normalise(text.chars.iter().copied(), job.case);
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    let mut i = 0;
    while i + query.len() <= norm.len() {
        let matched = norm[i..i + query.len()].iter().map(|c| c.0).eq(query.iter().copied());
        let bounded = !job.whole
            || ((i == 0 || !is_word(norm[i - 1].0)) && norm.get(i + query.len()).is_none_or(|c| !is_word(c.0)));
        if matched && bounded {
            found.push((norm[i].1, norm[i + query.len() - 1].1));
            i += query.len();
        } else {
            i += 1;
        }
    }
    let wide = spaced(text, &norm, job);
    if !wide.is_empty() {
        found.extend(wide);
        found.sort_unstable();
        found.dedup_by(|b, a| b.0 <= a.1);
    }
    let mut hits = Vec::new();
    for (a, b) in found {
        let rects = line_rects(&text.boxes[a..=b]);
        if !rects.is_empty() {
            hits.push(Found {
                rects,
                before: snippet(&text.chars[a.saturating_sub(48)..a], 48, true),
                matched: snippet(&text.chars[a..=b], 200, false),
                after: snippet(&text.chars[b + 1..(b + 49).min(text.chars.len())], 48, false),
            });
        }
    }
    hits
}

/// How far these two letters are apart along their line, measured by its height. None if they aren't on one line.
fn apart(a: &[f32; 4], b: &[f32; 4]) -> Option<f32> {
    let both = |k: usize| a[k + 2].min(b[k + 2]) - a[k].max(b[k]);
    let size = |k: usize| (a[k + 2] - a[k]).min(b[k + 2] - b[k]);
    let (wide, high) = (size(0), size(1));
    if wide <= 0.0 || high <= 0.0 {
        return None;
    }
    // Beside each other, or one below the other as in upright text.
    if both(1) > 0.5 * high {
        Some(-both(0) / high)
    } else if both(0) > 0.5 * wide {
        Some(-both(1) / wide)
    } else {
        None
    }
}

/// Words set with wide gaps, "G e h e i m": in the text each letter is a word by itself then, or a few of them are.
/// They are found by where the letters are: all gaps inside the word are alike and wider than usual, and no letter beside
/// it is closer. So "an other" isn't "another", and "ab c de" has no "bcd". First and last letter, by their number.
fn spaced(text: &PageText, norm: &[(char, usize)], job: &SearchJob) -> Vec<(usize, usize)> {
    // Each letter, and whether a space is before it.
    let letters = |all: &mut dyn Iterator<Item = (char, usize)>| {
        let (mut out, mut space) = (Vec::new(), false);
        for (c, at) in all {
            if c == ' ' {
                space = true;
            } else {
                out.push((c, at, std::mem::take(&mut space)));
            }
        }
        out
    };
    let query = letters(&mut job.query.iter().map(|c| (*c, 0)));
    let all = letters(&mut norm.iter().copied());
    let n = query.len();
    let mut out = Vec::new();
    if n < 2 {
        return out;
    }
    // Between this letter and the one before it, if both are on the same line.
    let gap = |k: usize| {
        let (a, b) = (all.get(k.checked_sub(1)?)?.1, all.get(k)?.1);
        let line_end = text.chars[a..b].iter().any(|c| matches!(c, '\r' | '\n'));
        if line_end { None } else { apart(&text.boxes[a], &text.boxes[b]) }
    };
    let mut i = 0;
    while i + n <= all.len() {
        let here = &all[i..i + n];
        i += 1;
        // A space that was asked for has to be there. One that wasn't is what this is about.
        if !here.iter().zip(&query).all(|(a, q)| a.0 == q.0) || !(1..n).all(|k| here[k].2 || !query[k].2) || !(1..n).any(|k| here[k].2 && !query[k].2) {
            continue;
        }
        let first = i - 1;
        let Some(mut gaps) = (1..n).filter(|k| !query[*k].2).map(|k| gap(first + k)).collect::<Option<Vec<f32>>>() else { continue };
        gaps.sort_unstable_by(f32::total_cmp);
        let usual = gaps[gaps.len() / 2];
        let (least, most) = (0.4 * usual - 0.03, 1.6 * usual + 0.05);
        if !(0.06..2.0).contains(&usual) || gaps[0] < least || gaps[gaps.len() - 1] > most {
            continue;
        }
        let beside = [first, first + n].map(|k| gap(k).map(|g| (g, all[if k == first { k - 1 } else { k }].0)));
        // The gap to another word is only a little wider where only this one is set wide.
        let goes_on = |g: f32| job.whole && g <= 1.3 * usual + 0.03;
        if beside.iter().flatten().any(|(g, c)| (*g < least || goes_on(*g)) && (c.is_alphanumeric() || *c == '_')) {
            continue;
        }
        out.push((here[0].1, here[n - 1].1));
        i = first + n;
    }
    out
}

/// An existing annotation Shorui knows how to remove: where it is, and its note text if any.
struct AnnotInfo {
    index: c_int,
    /// Areas in PDF page space, [left, bottom, right, top].
    rects: Vec<[f32; 4]>,
    note: Option<String>,
}

/// Lists the markup, note and ink annotations on a page.
fn annots(page: &PdfPage<'static>) -> Vec<AnnotInfo> {
    let b = page.bindings();
    let handle = b.get_handle_from_page(page);
    let mut out = Vec::new();
    unsafe {
        for index in 0..b.FPDFPage_GetAnnotCount(handle) {
            let a = b.FPDFPage_GetAnnot(handle, index);
            if a.is_null() {
                continue;
            }
            let subtype = b.FPDFAnnot_GetSubtype(a);
            let markup = matches!(subtype, ANNOT_HIGHLIGHT | ANNOT_UNDERLINE | ANNOT_SQUIGGLY | ANNOT_STRIKEOUT);
            if markup || subtype == ANNOT_TEXT || subtype == ANNOT_INK || marks::others(subtype) {
                let mut rects = Vec::new();
                if markup {
                    for q in 0..b.FPDFAnnot_CountAttachmentPoints(a) {
                        let mut quad = FS_QUADPOINTSF { x1: 0.0, y1: 0.0, x2: 0.0, y2: 0.0, x3: 0.0, y3: 0.0, x4: 0.0, y4: 0.0 };
                        if b.is_true(b.FPDFAnnot_GetAttachmentPoints(a, q, &mut quad)) {
                            let xs = [quad.x1, quad.x2, quad.x3, quad.x4];
                            let ys = [quad.y1, quad.y2, quad.y3, quad.y4];
                            let min = |v: [f32; 4]| v.into_iter().fold(f32::MAX, f32::min);
                            let max = |v: [f32; 4]| v.into_iter().fold(f32::MIN, f32::max);
                            rects.push([min(xs), min(ys), max(xs), max(ys)]);
                        }
                    }
                }
                if rects.is_empty() {
                    let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
                    if b.is_true(b.FPDFAnnot_GetRect(a, &mut r)) {
                        let r = [r.left.min(r.right), r.top.min(r.bottom), r.left.max(r.right), r.top.max(r.bottom)];
                        rects.extend(marks::edges(subtype, r).unwrap_or_else(|| vec![r]));
                    }
                }
                let note = (subtype == ANNOT_TEXT).then(|| {
                    let len = b.FPDFAnnot_GetStringValue(a, "Contents", std::ptr::null_mut(), 0) as usize;
                    let mut buf = vec![0u16; len / 2 + 1];
                    b.FPDFAnnot_GetStringValue(a, "Contents", buf.as_mut_ptr(), (buf.len() * 2) as _);
                    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    String::from_utf16_lossy(&buf[..end.min(SHOWN)])
                });
                out.push(AnnotInfo { index, rects, note });
            }
            b.FPDFPage_CloseAnnot(a);
        }
    }
    out
}

/// Creates one annotation. PDFium draws its appearance from the colour and quads.
fn create_annot(page: &PdfPage<'static>, spec: &AnnotSpec) -> Result<(), PdfiumError> {
    if let AnnotSpec::Mark { mark, .. } = spec {
        return marks::create(page, mark);
    }
    let b = page.bindings();
    let handle = b.get_handle_from_page(page);
    let fail = || PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::Unknown);
    let color_type = 0; // FPDFANNOT_COLORTYPE_Color: the annotation's own colour
    unsafe {
        let (subtype, bounds, color) = match spec {
            AnnotSpec::Markup { kind, rects, color, .. } => {
                let mut u = *rects.first().ok_or_else(fail)?;
                for r in rects {
                    u = [u[0].min(r[0]), u[1].min(r[1]), u[2].max(r[2]), u[3].max(r[3])];
                }
                let subtype = match kind {
                    Markup::Highlight => ANNOT_HIGHLIGHT,
                    Markup::Underline => ANNOT_UNDERLINE,
                    Markup::Strikeout => ANNOT_STRIKEOUT,
                };
                (subtype, u, *color)
            }
            AnnotSpec::Note { at, .. } => (ANNOT_TEXT, [at[0], at[1] - 20.0, at[0] + 20.0, at[1]], [255, 216, 77]),
            AnnotSpec::Mark { .. } => return Err(fail()),
        };
        let a = b.FPDFPage_CreateAnnot(handle, subtype);
        if a.is_null() {
            return Err(fail());
        }
        let rect = FS_RECTF { left: bounds[0], bottom: bounds[1], right: bounds[2], top: bounds[3] };
        b.FPDFAnnot_SetRect(a, &rect);
        b.FPDFAnnot_SetColor(a, color_type, color[0] as _, color[1] as _, color[2] as _, 255);
        b.FPDFAnnot_SetFlags(a, ANNOT_FLAG_PRINT);
        match spec {
            AnnotSpec::Markup { rects, .. } => {
                for r in rects {
                    // PDF order: top-left, top-right, bottom-left, bottom-right.
                    let quad =
                        FS_QUADPOINTSF { x1: r[0], y1: r[3], x2: r[2], y2: r[3], x3: r[0], y3: r[1], x4: r[2], y4: r[1] };
                    b.FPDFAnnot_AppendAttachmentPoints(a, &quad);
                }
            }
            AnnotSpec::Note { text, .. } => {
                b.FPDFAnnot_SetStringValue_str(a, "Contents", text);
            }
            AnnotSpec::Mark { .. } => {}
        }
        b.FPDFPage_CloseAnnot(a);
    }
    Ok(())
}

/// Whether a page shows a picture of more than two million dots. A scan's comes among the first things on it.
fn is_scan(page: &PdfPage<'static>) -> bool {
    let b = page.bindings();
    let handle = b.get_handle_from_page(page);
    let (mut w, mut h) = (0, 0);
    // SAFETY: the page is open, and lets go of none of its things meanwhile. Anything but a picture answers 0.
    (0..unsafe { b.FPDFPage_CountObjects(handle) }.min(20)).any(|k| unsafe {
        b.FPDFImageObj_GetImagePixelSize(b.FPDFPage_GetObject(handle, k), &mut w, &mut h) != 0 && u64::from(w) * u64::from(h) > 2_000_000
    })
}

/// Leaves out letters whose middle is outside the visible part of a page. Between what is left, a space or a line end
/// stays one.
#[derive(Default)]
struct Hidden {
    now: bool,
    space: bool,
    line_end: bool,
}

impl Hidden {
    fn next(&mut self, out: &mut PageText, c: char, b: [f32; 4], [w, h]: [f32; 2]) {
        if !c.is_whitespace() && b[2] > b[0] && b[3] > b[1] {
            let (x, y) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
            let hidden = x < 0.0 || y < 0.0 || x > w || y > h;
            if !hidden && self.now {
                let last = out.chars.last().copied();
                let gap: &[char] = match last {
                    None => &[],
                    Some(l) if self.line_end && !matches!(l, '\r' | '\n') => &['\r', '\n'],
                    Some(l) if self.space && !l.is_whitespace() => &[' '],
                    _ => &[],
                };
                out.chars.extend(gap);
                out.boxes.extend(gap.iter().map(|_| [0.0; 4]));
                *self = Self::default();
            }
            self.now = hidden;
        }
        if self.now {
            self.space |= c.is_whitespace();
            self.line_end |= matches!(c, '\r' | '\n');
        } else {
            out.chars.push(c);
            out.boxes.push(b);
        }
    }

    /// Nothing comes after the last word that is left.
    fn end(&self, out: &mut PageText) {
        while self.now && out.chars.last().is_some_and(|c| c.is_whitespace()) {
            out.chars.pop();
            out.boxes.pop();
        }
    }
}

/// Reads a page's characters, links and annotations, mapped into top-left page points.
fn extract(page: &PdfPage<'static>) -> Option<PageText> {
    #[cfg(all(test, windows))]
    tests::EXTRACTED.fetch_add(1, Ordering::Relaxed);
    // Recover the page-to-view transform (rotation, crop offset) from three probe points.
    const S: f32 = 8.0;
    let config = PdfRenderConfig::new()
        .set_target_size((page.width().value * S).round() as i32, (page.height().value * S).round() as i32);
    let probe = |x: f32, y: f32| {
        page.points_to_pixels(PdfPoints::new(x), PdfPoints::new(y), &config).ok().map(|(a, b)| (a as f32 / S, b as f32 / S))
    };
    let (o, px, py) = (probe(0.0, 0.0)?, probe(1000.0, 0.0)?, probe(0.0, 1000.0)?);
    let (ax, ay) = ((px.0 - o.0) / 1000.0, (px.1 - o.1) / 1000.0);
    let (bx, by) = ((py.0 - o.0) / 1000.0, (py.1 - o.1) / 1000.0);
    if ax * by - bx * ay == 0.0 {
        return None;
    }
    let mut out = PageText {
        chars: Vec::new(),
        boxes: Vec::new(),
        marks: Vec::new(),
        notes: Vec::new(),
        links: Vec::new(),
        ocr: false,
        ocr_checked: false,
        m: [o.0, o.1, ax, ay, bx, by],
    };
    for a in annots(page) {
        for r in &a.rects {
            let v = out.rect_to_view(*r);
            if let Some(text) = &a.note {
                out.notes.push((v, text.clone()));
            }
            out.marks.push(v);
        }
    }
    for link in page.links().iter().take(20_000) {
        let Ok(r) = link.rect() else { continue };
        let action = link.action();
        let uri = action.as_ref().and_then(|a| a.as_uri_action()).and_then(|u| u.uri().ok());
        let target = match uri {
            Some(u) => Some(Link::Uri(u)),
            None => action
                .as_ref()
                .and_then(|a| a.as_local_destination_action())
                .and_then(|d| d.destination().ok())
                .and_then(|d| d.page_index().ok())
                .or_else(|| link.destination().and_then(|d| d.page_index().ok()))
                .map(|p| Link::Page(p as u32)),
        };
        if let Some(target) = target {
            out.links.push((out.rect_to_view(sides(&r)), target));
        }
    }
    // What is hidden can't be found, selected or copied.
    let (w, h) = (page.width().value, page.height().value);
    let shown = |r: &[f32; 4]| r[0] < w && r[1] < h && r[2] > 0.0 && r[3] > 0.0;
    out.marks.retain(shown);
    out.notes.retain(|n| shown(&n.0));
    out.links.retain(|l| shown(&l.0));
    if let Ok(text) = page.text() {
        let mut hidden = Hidden::default();
        // Rare letters come as two halves, one after the other.
        let mut half = None;
        for c in text.chars().iter() {
            let value = c.unicode_value();
            if (0xd800..0xdc00).contains(&value) {
                half = Some(value);
                continue;
            }
            let whole = half.take().filter(|_| (0xdc00..0xe000).contains(&value)).and_then(|h| char::from_u32(0x10000 + ((h - 0xd800) << 10) + (value - 0xdc00)));
            let b = match c.loose_bounds() {
                Ok(r) => out.rect_to_view(sides(&r)),
                Err(_) => [0.0; 4],
            };
            hidden.next(&mut out, whole.or(c.unicode_char()).unwrap_or('\u{fffd}'), b, [w, h]);
        }
        hidden.end(&mut out);
    }
    Some(out)
}

fn sizes_of(doc: &PdfDocument<'static>) -> Vec<[f32; 2]> {
    let pages = doc.pages();
    (0..pages.len())
        .map(|i| match pages.page_size(i) {
            // Also makes a size that isn't a number into one.
            Ok(r) => [r.width().value.max(1.0).min(200_000.0), r.height().value.max(1.0).min(200_000.0)],
            Err(_) => [612.0, 792.0],
        })
        .collect()
}

/// Flattens the document's bookmark tree, depth first.
fn outline_of(doc: &PdfDocument<'static>) -> Vec<OutlineItem> {
    fn walk(first: Option<PdfBookmark>, depth: u8, out: &mut Vec<OutlineItem>) {
        let mut node = first;
        while let Some(b) = node {
            if out.len() >= 5000 {
                return;
            }
            let page = b
                .destination()
                .and_then(|d| d.page_index().ok())
                .or_else(|| {
                    b.action()
                        .as_ref()
                        .and_then(|a| a.as_local_destination_action())
                        .and_then(|d| d.destination().ok())
                        .and_then(|d| d.page_index().ok())
                })
                .map(|p| p as u32);
            out.push(OutlineItem { depth, title: b.title().unwrap_or_default().chars().take(300).collect(), page });
            if depth < 8 {
                walk(b.first_child(), depth + 1, out);
            }
            node = b.next_sibling();
        }
    }
    let mut out = Vec::new();
    walk(doc.bookmarks().root(), 0, &mut out);
    out
}

fn run(
    ctx: egui::Context,
    gens: Arc<Gens>,
    rx: Receiver<Req>,
    out: Sender<Resp>,
    ocr_tx: Sender<ocr::Msg>,
    self_tx: Sender<Req>,
    kind: Kind,
) {
    let lib = if cfg!(windows) {
        std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("pdfium.dll"))).unwrap_or_else(|| PathBuf::from("pdfium.dll"))
    } else {
        // Beside our own library. By its name alone, Android up to 7 gives out a PDFium of its own.
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
        let ours = maps.lines().find_map(|l| l.get(l.find('/')?..)?.strip_suffix("/libshorui.so"));
        Path::new(ours.unwrap_or_default()).join("libpdfium.so")
    };
    #[cfg(all(test, windows))]
    let lib = { drop(lib); crate::testing::pdfium() };
    let pdfium = match Pdfium::bind_to_library(&lib) {
        Ok(b) => Pdfium::new(b),
        // Only in the tests: another one has loaded it. This takes the same one.
        Err(PdfiumError::PdfiumLibraryBindingsAlreadyInitialized) => Pdfium::default(),
        Err(e) => {
            shorui_problems::no_engine();
            let _ = out.send(Resp::Fatal(fill("Can't load {file}. {why}", &[("file", &lib.file_name().unwrap_or_default().to_string_lossy()), ("why", &e)])));
            ctx.request_repaint();
            return;
        }
    };
    // Leaked on purpose: documents borrow the library for the life of the process.
    let pdfium: &'static Pdfium = Box::leak(Box::new(pdfium));
    let mut w = Worker {
        pdfium,
        docs: HashMap::new(),
        pages: VecDeque::new(),
        texts: VecDeque::new(),
        photos: HashMap::new(),
        ctx,
        out,
        gens: gens.clone(),
        ocr_tx,
        self_tx,
        ocr_kind: kind,
        ocr_busy: None,
        ocr_old: None,
        ocr_queue: VecDeque::new(),
        text_waiters: HashSet::new(),
        copying: None,
        opening: HashSet::new(),
        #[cfg(windows)]
        making: None,
    };
    std::thread::spawn(ocr::cache_trim);

    let mut tiles: VecDeque<TileJob> = VecDeque::new();
    let mut thumbs: VecDeque<ThumbJob> = VecDeque::new();
    let mut texts: VecDeque<(DocId, u32)> = VecDeque::new();
    let mut search: Option<SearchJob> = None;
    let mut covers: VecDeque<(PathBuf, u32, Option<File>)> = VecDeque::new();
    let mut cropped: VecDeque<(DocId, VecDeque<u32>)> = VecDeque::new();

    loop {
        // Keep the OCR thread busy whenever a page is waiting to be read.
        w.pump_ocr();
        #[cfg(windows)]
        let making = w.making_ready();
        #[cfg(not(windows))]
        let making = false;
        let idle = !making && search.as_ref().is_none_or(|s| s.waiting);
        let first = if tiles.is_empty() && thumbs.is_empty() && texts.is_empty() && covers.is_empty() && cropped.is_empty() && idle {
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => return,
            }
        } else {
            None
        };
        for m in first.into_iter().chain(rx.try_iter()) {
            match m {
                Req::Tile { id, page, scale, tx, ty, stamp } => {
                    tiles.push_back(TileJob { id, page, scale, tx, ty, stamp })
                }
                Req::Thumb { id, page, width, stamp } => thumbs.push_back(ThumbJob { id, page, width, stamp }),
                Req::Text { id, page } => texts.push_back((id, page)),
                Req::CoverFile { path, width, file } => covers.push_back((path, width, file)),
                Req::Cropped { id, pages } => cropped.push_back((id, pages.into())),
                Req::Search { id, query, stamp, case, whole } => {
                    let query = normalise(query.trim().chars(), case).into_iter().map(|c| c.0).collect();
                    search = Some(SearchJob { id, query, stamp, next: 0, case, whole, waiting: false });
                }
                Req::Ocr { id, page, epoch, kind, stand_in, result } => {
                    w.ocr_done(id, page, epoch, kind, stand_in, result);
                    if let Some(job) = &mut search {
                        job.waiting = false;
                    }
                }
                other => w.control(other),
            }
        }

        if let Some(j) = tiles.pop_front() {
            if j.stamp < gens.tile.load(Ordering::Relaxed) {
                continue;
            }
            w.tile(j);
        } else if let Some(j) = thumbs.pop_front() {
            if j.stamp < gens.thumb.load(Ordering::Relaxed) {
                continue;
            }
            w.thumb(j);
        } else if let Some((id, page)) = texts.pop_front() {
            match w.page_text(id, page, true) {
                Some(Text::Ready(text)) => {
                    if let Some(epoch) = w.docs.get(&id).map(|d| d.epoch) {
                        w.send(Resp::Text { id, epoch, page, text });
                    }
                }
                // Sent when OCR has finished with the page.
                Some(Text::Reading) => {
                    w.text_waiters.insert((id, page));
                }
                None => {}
            }
        } else if let Some(job) = search.as_mut().filter(|j| !j.waiting) {
            // One page per turn, so tiles and selection always go first.
            let pages = w.docs.get(&job.id).map(|d| d.doc.pages().len() as u32).unwrap_or(0);
            if job.stamp < gens.search.load(Ordering::Relaxed) || job.query.is_empty() {
                search = None;
            } else if job.next >= pages {
                w.send(Resp::SearchDone { id: job.id, stamp: job.stamp });
                search = None;
            } else if w.lacks(job) {
                job.next += 1;
            } else {
                let page = job.next;
                match w.searched(job, |w| w.page_text(job.id, page, false)) {
                    Some(Text::Reading) => {
                        job.waiting = true;
                        w.send(Resp::SearchReading { id: job.id, stamp: job.stamp, page });
                    }
                    Some(Text::Ready(text)) => {
                        job.next += 1;
                        let hits = find(&text, job);
                        if !hits.is_empty() {
                            w.send(Resp::Hits { id: job.id, stamp: job.stamp, page, hits });
                        }
                    }
                    None => job.next += 1,
                }
            }
        } else if let Some((path, width, file)) = covers.pop_front() {
            w.cover(path, width, file);
        } else if let Some((id, pages)) = cropped.front_mut() {
            // A few at a time: there may be thousands.
            let (id, some) = (*id, pages.drain(..pages.len().min(4)).collect::<Vec<_>>());
            if pages.is_empty() {
                cropped.pop_front();
            }
            let pages = w.cropped(id, &some);
            if let Some(epoch) = w.docs.get(&id).map(|d| d.epoch).filter(|_| !pages.is_empty()) {
                w.send(Resp::Cropped { id, epoch, pages });
            }
        } else if making {
            #[cfg(windows)]
            w.make_on();
        }
    }
}

type Outcome = Result<(Step, Changed), PdfiumError>;

impl Worker {
    fn send(&self, r: Resp) {
        let _ = self.out.send(r);
        self.ctx.request_repaint();
    }

    /// A page's text, from a small cache shared by search, selection and copy. A page with no
    /// text of its own is read with OCR, once: until that is done this returns `Reading` and the
    /// page waits in the OCR queue, at the front when `urgent`.
    fn page_text(&mut self, id: DocId, page: u32, urgent: bool) -> Option<Text> {
        let want_ocr = self.gens.ocr.load(Ordering::Relaxed);
        if let Some(pos) = self.texts.iter().position(|(k, _)| *k == (id, page)) {
            let t = &self.texts[pos].1;
            if t.ocr_checked || !want_ocr {
                return Some(Text::Ready(t.clone()));
            }
            // Cached before OCR was switched on: read the page again.
            self.texts.remove(pos);
        }
        let p = self.page(id, page)?;
        let mut t = extract(p)?;
        let blank = p.objects().is_empty();
        if want_ocr {
            if !t.chars.iter().any(|c| !c.is_whitespace()) && !blank {
                self.load_cache(id);
                let saved = self.docs.get(&id).and_then(|d| d.ocr.get(&page).cloned());
                let Some(r) = saved else {
                    self.queue_ocr(id, page, urgent);
                    return Some(Text::Reading);
                };
                t.ocr = !r.0.is_empty();
                t.chars = r.0.clone();
                t.boxes = r.1.clone();
            }
            t.ocr_checked = true;
        }
        let text = Arc::new(t);
        if let Some(d) = self.docs.get_mut(&id).filter(|d| d.lettered < LETTERS && !d.letters.contains_key(&page)) {
            let letters: String = normalise(text.chars.iter().copied(), false).into_iter().map(|c| c.0).collect();
            d.lettered += letters.len();
            d.letters.insert(page, (letters, text.ocr_checked));
        }
        self.texts.push_front(((id, page), text.clone()));
        self.texts.truncate(64);
        Some(Text::Ready(text))
    }

    /// True if the next page of a search was read before and doesn't have the word.
    fn lacks(&self, job: &SearchJob) -> bool {
        let want_ocr = self.gens.ocr.load(Ordering::Relaxed);
        let Some((letters, checked)) = self.docs.get(&job.id).and_then(|d| d.letters.get(&job.next)) else { return false };
        let query: String = job.query.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
        let close = |s: &str| s.chars().filter(|c| *c != ' ').collect::<String>();
        // Letters with wide gaps have spaces between them: see `spaced`.
        (*checked || !want_ocr) && !letters.contains(&query) && !close(letters).contains(&close(&query))
    }

    /// The text of a page opened only for a search doesn't push out the pages someone is looking at.
    fn searched<T>(&mut self, job: &SearchJob, read: impl FnOnce(&mut Self) -> T) -> T {
        let key = (job.id, job.next);
        let open = self.pages.iter().any(|(k, _)| *k == key);
        let text = read(self);
        if !open {
            self.pages.retain(|(k, _)| *k != key);
        }
        text
    }

    /// A page's text as it is now, without waiting for OCR.
    fn text(&mut self, id: DocId, page: u32) -> Option<Arc<PageText>> {
        match self.page_text(id, page, false)? {
            Text::Ready(t) => Some(t),
            Text::Reading => self.page(id, page).and_then(extract).map(Arc::new),
        }
    }

    fn queue_ocr(&mut self, id: DocId, page: u32, urgent: bool) {
        if self.ocr_busy == Some((id, page)) {
            return;
        }
        if let Some(pos) = self.ocr_queue.iter().position(|k| *k == (id, page)) {
            if !urgent || pos == 0 {
                return;
            }
            self.ocr_queue.remove(pos);
        }
        if urgent { self.ocr_queue.push_front((id, page)) } else { self.ocr_queue.push_back((id, page)) }
    }

    /// Hands the next waiting page to the OCR thread, if it is free.
    fn pump_ocr(&mut self) {
        while self.ocr_busy.is_none() {
            let Some((id, page)) = self.ocr_queue.pop_front() else { return };
            let Some((epoch, done)) = self.docs.get(&id).map(|d| (d.layout, d.ocr.contains_key(&page))) else { continue };
            if done {
                continue;
            }
            let Some((bgra, width, height, scale)) = self.page(id, page).and_then(render_for_ocr) else {
                // Can't be rendered: report it as read with no text, so nothing waits on it.
                let _ = self.self_tx.send(Req::Ocr { id, page, epoch, kind: self.ocr_kind, stand_in: false, result: None });
                continue;
            };
            let job = ocr::Job { id, page, epoch, bgra, width, height, scale };
            if self.ocr_tx.send(ocr::Msg::Read(job)).is_ok() {
                self.ocr_busy = Some((id, page));
            }
        }
    }

    /// Takes a page back from the OCR thread.
    fn ocr_done(&mut self, id: DocId, page: u32, layout: u64, kind: Kind, stand_in: bool, result: Option<Recognised>) {
        if self.ocr_busy == Some((id, page)) {
            self.ocr_busy = None;
        }
        self.keep_read(id, page, layout, kind, stand_in, result);
        self.copy_on();
    }

    fn keep_read(&mut self, id: DocId, page: u32, layout: u64, kind: Kind, stand_in: bool, result: Option<Recognised>) {
        let old = self.ocr_old.take_if(|o| *o == (id, page)).is_some();
        let Some(d) = self.docs.get_mut(&id) else { return };
        if old || kind != self.ocr_kind || layout != d.layout {
            // Read by an engine no longer in use, or before the pages moved: read it again if
            // something is still waiting for it.
            if self.text_waiters.contains(&(id, page)) {
                self.queue_ocr(id, page, true);
            }
            return;
        }
        // No engine could run: the page counts as read, with no text.
        let r = Arc::new(result.unwrap_or_default());
        // Text from a file with a password isn't left readable on the disk. What Windows' engine read in place of one that
        // couldn't start isn't kept under that one's name either.
        if !stand_in && d.pristine && d.password.is_none() && !r.0.is_empty() {
            if d.key.is_none() {
                d.key = d.cache_key();
            }
            if let Some(key) = &d.key {
                ocr::cache_store(key, kind, page, &r);
            }
        }
        d.ocr.insert(page, r);
        if let Some((letters, _)) = d.letters.remove(&page) {
            d.lettered -= letters.len();
        }
        self.texts.retain(|(k, _)| *k != (id, page));
        if self.text_waiters.remove(&(id, page)) {
            if let Some(Text::Ready(text)) = self.page_text(id, page, true) {
                let epoch = self.docs.get(&id).map(|d| d.epoch).unwrap_or(0);
                self.send(Resp::Text { id, epoch, page, text });
            }
        }
    }

    /// Brings in pages recognised in earlier sessions, the first time the document needs OCR.
    fn load_cache(&mut self, id: DocId) {
        let kind = self.ocr_kind;
        let Some(d) = self.docs.get_mut(&id) else { return };
        if d.cache_loaded || !d.pristine {
            return;
        }
        d.cache_loaded = true;
        d.key = d.cache_key();
        let Some(key) = &d.key else { return };
        for (page, r) in ocr::cache_load(key, kind) {
            d.ocr.entry(page).or_insert_with(|| Arc::new(r));
        }
    }

    /// Copies the text between two positions, once OCR has read every page in between.
    fn copy(&mut self, id: DocId, from: (u32, u32), to: (u32, u32)) {
        self.copying = Some(CopyJob { id, from, to, next: from.0, out: String::new() });
        self.copy_on();
    }

    /// Carries on with a copy, up to the next page that still has to be read.
    fn copy_on(&mut self) {
        let Some(CopyJob { id, from, to, next, mut out }) = self.copying.take() else { return };
        for page in next..=to.0 {
            let text = match self.page_text(id, page, false) {
                Some(Text::Ready(text)) => text,
                Some(Text::Reading) => {
                    self.copying = Some(CopyJob { id, from, to, next: page, out });
                    return;
                }
                None => continue,
            };
            let start = if page == from.0 { from.1 as usize } else { 0 };
            let end = if page == to.0 { (to.1 as usize + 1).min(text.chars.len()) } else { text.chars.len() };
            if start < end {
                out += &copied(&text.chars[start..end]);
            }
            if page != to.0 && !out.ends_with('\n') {
                out.push_str("\r\n");
            }
        }
        self.send(Resp::Copied(out));
    }

    /// Renders the first page of a file that isn't open, for the start screen.
    fn cover(&mut self, path: PathBuf, width: u32, file: Option<File>) {
        let mut pages = 0;
        let night = self.gens.night.load(Ordering::Relaxed);
        let tex = file.and_then(|f| self.pdfium.load_pdf_from_reader(f, None).ok()).and_then(|doc| {
            pages = doc.pages().len() as u32;
            let page = doc.pages().get(0).ok()?;
            let scale = width as f32 / page.width().value.max(1.0);
            let ph = (page.height().value * scale).round().clamp(1.0, width as f32 * 2.0) as i32;
            let photos = night.then(|| photos(&page));
            let image = render(&page, width as i32, ph, 0, 0, width as i32, ph, photos.as_deref())?;
            Some(self.ctx.load_texture("cover", image, TextureOptions::LINEAR))
        });
        self.send(Resp::Cover { path, night, tex, pages });
    }

    fn drop_pages(&mut self, id: DocId) {
        self.pages.retain(|(k, _)| k.0 != id);
        self.texts.retain(|(k, _)| k.0 != id);
        self.photos.retain(|k, _| k.0 != id);
    }

    /// The photographs on a page if it is drawn for the night. They are looked for once.
    fn photos_at(&mut self, id: DocId, page: u32, night: bool) -> Option<Photos> {
        let epoch = self.docs.get(&id).filter(|_| night)?.epoch;
        if let Some((_, p)) = self.photos.get(&(id, page)).filter(|p| p.0 == epoch) {
            return Some(p.clone());
        }
        let found: Photos = Arc::new(photos(self.page(id, page)?));
        if self.photos.len() > 2_000 {
            self.photos.clear();
        }
        self.photos.insert((id, page), (epoch, found.clone()));
        Some(found)
    }

    /// Returns the parsed page, loading it if needed and keeping it at the front of the cache.
    fn page(&mut self, id: DocId, page: u32) -> Option<&PdfPage<'static>> {
        if let Some(pos) = self.pages.iter().position(|(k, _)| *k == (id, page)) {
            if pos != 0 {
                let e = self.pages.remove(pos)?;
                self.pages.push_front(e);
            }
        } else {
            let p = self.docs.get(&id)?.doc.pages().get(page as PdfPageIndex).ok()?;
            self.pages.push_front(((id, page), p));
            self.pages.truncate(PAGE_CACHE);
            let mut scans = 0;
            self.pages.retain(|(_, p)| {
                let scan = is_scan(p);
                scans += usize::from(scan);
                !scan || scans <= SCAN_CACHE
            });
        }
        self.pages.front().map(|(_, p)| p)
    }

    fn control(&mut self, req: Req) {
        match req {
            Req::Open { id, path, password } => {
                // A network drive that is gone can take half a minute to say so.
                self.opening.insert(id);
                let tx = self.self_tx.clone();
                std::thread::spawn(move || {
                    let source = read_source(&path);
                    let _ = tx.send(Req::Loaded { id, path, password, source });
                });
            }
            Req::Loaded { id, path, password, source } => {
                if !self.opening.remove(&id) {
                    return; // closed meanwhile
                }
                let source = match source {
                    Ok(s) => s,
                    Err(e) => {
                        let missing = e.kind() == std::io::ErrorKind::NotFound;
                        if !missing {
                            shorui_problems::unreadable();
                        }
                        self.send(Resp::OpenFailed { id, error: explain_io(&e), needs_password: false, missing });
                        return;
                    }
                };
                let stamp = source.stamp;
                let (result, file, held) = match source.data {
                    Data::Bytes(bytes, held) => {
                        (self.pdfium.load_pdf_from_byte_vec(bytes, password.as_deref()), None, Some(held))
                    }
                    Data::File(f) => {
                        let copy = f.try_clone().ok().map(|c| (c, stamp));
                        (self.pdfium.load_pdf_from_reader(f, password.as_deref()), copy, None)
                    }
                };
                match result {
                    Ok(doc) => {
                        let (sizes, outline) = (sizes_of(&doc), outline_of(&doc));
                        // A field that is still to be signed has nothing in it.
                        let signed = doc.signatures().iter().any(|s| !s.bytes().is_empty());
                        let d = Doc {
                            doc,
                            path,
                            epoch: 0,
                            layout: 0,
                            password,
                            stamp,
                            file,
                            signed,
                            redacted: 0,
                            _held: held,
                            undo: Vec::new(),
                            redo: Vec::new(),
                            past: VecDeque::new(),
                            ocr: HashMap::new(),
                            letters: HashMap::new(),
                            lettered: 0,
                            pristine: true,
                            cache_loaded: false,
                            key: None,
                        };
                        self.docs.insert(id, d);
                        self.send(Resp::Opened { id, sizes, outline });
                    }
                    Err(e) => {
                        let needs_password = matches!(
                            e,
                            PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)
                        );
                        note_unopened(&e);
                        self.send(Resp::OpenFailed { id, error: explain(&e), needs_password, missing: false });
                    }
                }
            }
            Req::Close { id } => {
                self.drop_pages(id);
                self.docs.remove(&id);
                self.opening.remove(&id);
                self.copying.take_if(|c| c.id == id);
                self.ocr_queue.retain(|k| k.0 != id);
                self.text_waiters.retain(|k| k.0 != id);
                #[cfg(windows)]
                self.stop_searchable(id);
            }
            #[cfg(windows)]
            Req::Searchable { id, path } => self.searchable(id, path),
            #[cfg(windows)]
            Req::StopSearchable { id } => self.stop_searchable(id),
            Req::Save { id, path, over } => {
                match self.save(id, &path, over) {
                    Ok(true) => self.send(Resp::Saved { id, path }),
                    Ok(false) => self.send(Resp::Signed { id }),
                    Err(error) => self.send(Resp::SaveFailed { id, error }),
                }
                self.send(Resp::JobDone);
            }
            Req::Copy { id, from, to } => self.copy(id, from, to),
            Req::Marks { id, page } => self.send_marks(id, page),
            Req::Fields { id, page } => self.fields(id, page),
            Req::Edit { id, edit, seen } => {
                self.edit(id, edit, seen);
                self.send(Resp::EditDone { id });
            }
            Req::Undo { id } => {
                self.history(id, true);
                self.send(Resp::EditDone { id });
            }
            Req::Redo { id } => {
                self.history(id, false);
                self.send(Resp::EditDone { id });
            }
            Req::Extract { id, mut pages, path } => {
                pages.sort_unstable();
                pages.dedup();
                let result = (|| -> Result<(), PdfiumError> {
                    let Some(d) = self.docs.get(&id) else { return Ok(()) };
                    d.whole()?;
                    let failed = |_: &PdfiumError| shorui_problems::not_made();
                    let mut new = self.pdfium.create_new_pdf().inspect_err(failed)?;
                    let list = pages.iter().map(|p| (p + 1).to_string()).collect::<Vec<_>>().join(",");
                    new.pages_mut().copy_pages_from_document(&d.doc, &list, 0).inspect_err(failed)?;
                    write_safely(&path, &new.save_to_bytes().inspect_err(failed)?, Some(&d.path)).inspect_err(shorui_problems::not_saved).map_err(PdfiumError::IoError)
                })();
                let count = pages.len();
                self.send(match result {
                    Ok(()) => Resp::Notice {
                        text: words::count("Extracted {n} pages.", count, &[]),
                        error: false,
                    },
                    Err(e) => Resp::Notice { text: fill("Can't extract. {why}", &[("why", &explain(&e))]), error: true },
                });
                self.send(Resp::JobDone);
            }
            #[cfg(windows)]
            Req::Print { id, job } => {
                let pages = self.docs.get(&id).map(|d| d.doc.pages().len() as u32).unwrap_or(0);
                let result = crate::print::run(job, pages, |index, dc, w, h| {
                    let Some(page) = self.page(id, index) else { return false };
                    // Fit the page inside the printable area, centred, turned if it lies the other way.
                    let (mut pw, mut ph) = (page.width().value.max(1.0), page.height().value.max(1.0));
                    let turn = (pw > ph) != (w > h) && pw != ph;
                    if turn {
                        (pw, ph) = (ph, pw);
                    }
                    let scale = (w as f32 / pw).min(h as f32 / ph);
                    let (sx, sy) = ((pw * scale) as c_int, (ph * scale) as c_int);
                    let b = page.bindings();
                    // 0x01 draws annotations, 0x800 tells PDFium the target is a printer.
                    unsafe {
                        b.FPDF_RenderPage(dc, b.get_handle_from_page(page), (w - sx) / 2, (h - sy) / 2, sx, sy, turn as c_int, 0x801)
                    };
                    true
                });
                self.send(match result {
                    Ok(n) => Resp::Notice { text: count("Sent {n} pages to the printer.", n as usize, &[]), error: false },
                    Err(e) => Resp::Notice { text: fill("Can't print. {why}", &[("why", &e)]), error: true },
                });
                self.send(Resp::JobDone);
            }
            Req::Call(f) => f.run(self),
            Req::Cover { path, width } => {
                let tx = self.self_tx.clone();
                std::thread::spawn(move || {
                    let file = File::open(&path).ok();
                    let _ = tx.send(Req::CoverFile { path, width, file });
                });
            }
            Req::OcrEngine(kind) => {
                // Also when it is the same one: it may have been installed only now, after another had to stand in.
                self.ocr_kind = kind;
                self.ocr_old = self.ocr_busy;
                let _ = self.ocr_tx.send(ocr::Msg::Use(kind));
                // Everything read by the old engine goes; pages are read again on demand.
                for d in self.docs.values_mut() {
                    d.ocr.clear();
                    d.forget_letters();
                    d.cache_loaded = false;
                }
                self.texts.clear();
                self.ocr_queue.clear();
                self.text_waiters.clear();
                self.copying = None;
            }
            // Taken by the loop.
            Req::Tile { .. } | Req::Thumb { .. } | Req::Text { .. } | Req::Search { .. } | Req::Ocr { .. } | Req::CoverFile { .. } | Req::Cropped { .. } => {}
        }
    }

    /// Writes the document to a file. The whole PDF is made first and then swapped in, so a
    /// failed save never leaves half of one. False if it would break a signature and wasn't done (see `over`).
    fn save(&mut self, id: DocId, path: &Path, over: bool) -> Result<bool, String> {
        let d = self.docs.get(&id).ok_or(tr("It isn't open any more."))?;
        let own = path == d.path;
        if own && std::fs::metadata(path).is_ok_and(|m| stamp_of(&m) != d.stamp) {
            return Err(tr("Another program changed this file after you opened it. Save as keeps both.").into());
        }
        if own && d.signed && !over {
            return Ok(false);
        }
        d.whole().map_err(|e| explain(&e))?;
        let failed = |_: &PdfiumError| shorui_problems::not_made();
        let bytes = d.doc.save_to_bytes().inspect_err(failed).map_err(|e| explain(&e))?;
        let from = d.path.clone();
        // What was read on scanned pages is kept for the next time: not if some of it is gone from the file now.
        let read = (d.redacted > 0 && own).then(|| ocr::file_key(path)).flatten();
        let mut result = write_safely(path, &bytes, Some(&from));
        if result.is_err() && own && d.file.is_some() {
            // Some drives can't replace a file that is open. Work from memory and let go of it.
            self.drop_pages(id);
            let doc = self.load(bytes.clone(), id).inspect_err(failed).map_err(|e| explain(&e))?;
            if let Some(d) = self.docs.get_mut(&id) {
                d.doc = doc;
                d.file = None;
            }
            result = write_safely(path, &bytes, Some(&from));
        }
        result.inspect_err(shorui_problems::not_saved).map_err(|e| explain_io(&e))?;
        if let Some(d) = self.docs.get_mut(&id) {
            d.path = path.to_path_buf();
            d.stamp = std::fs::metadata(path).map(|m| stamp_of(&m)).unwrap_or_default();
            // Its signature doesn't count any more, so there is nothing left to ask about.
            d.signed = false;
            if std::mem::take(&mut d.redacted) > 0 {
                // Undo would bring back what was to be gone.
                d.undo.clear();
                d.redo.clear();
                read.iter().for_each(|k| ocr::cache_forget(k));
                self.send(Resp::Final { id });
            }
        }
        Ok(true)
    }

    /// Opens a document's own saved bytes.
    fn load(&self, bytes: Vec<u8>, id: DocId) -> Result<PdfDocument<'static>, PdfiumError> {
        match self.docs.get(&id).and_then(|d| d.password.as_deref()) {
            // A saved copy may no longer be encrypted.
            Some(p) => self.pdfium.load_pdf_from_byte_vec(bytes.clone(), Some(p)).or_else(|_| self.pdfium.load_pdf_from_byte_vec(bytes, None)),
            None => self.pdfium.load_pdf_from_byte_vec(bytes, None),
        }
    }

    /// After an edit with a snapshot: its undo step or, if it failed halfway, the document as it was.
    fn or_back(&mut self, id: DocId, before: Vec<u8>, result: Result<Shift, PdfiumError>) -> Outcome {
        match result {
            Ok(shift) => Ok((Step::Restore(Snapshot::of(&before), shift.clone().back()), Changed::All(shift))),
            Err(e) => {
                if let Ok(doc) = self.load(before, id) {
                    if let Some(d) = self.docs.get_mut(&id) {
                        d.doc = doc;
                        d.file = None;
                    }
                }
                Err(e)
            }
        }
    }

    /// The whole document as bytes, for an undo point.
    fn snapshot(&self, id: DocId) -> Result<Vec<u8>, PdfiumError> {
        let d = self.docs.get(&id).ok_or(PdfiumError::PageIndexOutOfBounds)?;
        d.whole()?;
        d.doc.save_to_bytes()
    }

    /// A page someone saw in epoch `seen`: its number now, and how it lay then. Points in it were meant that way.
    fn place(&mut self, id: DocId, seen: u64, page: u32) -> Result<(u32, Lie), &'static str> {
        let (page, lay) = self.docs.get(&id).and_then(|d| d.since(seen, page)).ok_or(NOT_THERE)?;
        match lay {
            Some(lay) => Ok((page, lay)),
            None => self.page(id, page).and_then(|p| Lie::of(p).ok()).map(|lie| (page, lie)).ok_or(UNREADABLE),
        }
    }

    /// The numbers these pages have now, without those that are gone.
    fn still(&self, id: DocId, seen: u64, pages: Vec<u32>) -> Vec<u32> {
        let Some(d) = self.docs.get(&id) else { return Vec::new() };
        let mut pages: Vec<u32> = pages.into_iter().filter_map(|p| d.since(seen, p)).map(|p| p.0).filter(|p| *p < d.doc.pages().len() as u32).collect();
        pages.sort_unstable();
        pages.dedup();
        pages
    }

    /// Those of these pages that have hidden edges.
    fn cropped(&self, id: DocId, pages: &[u32]) -> Vec<u32> {
        let Some(d) = self.docs.get(&id) else { return Vec::new() };
        pages.iter().copied().filter(|p| d.doc.pages().get(*p as PdfPageIndex).is_ok_and(|mut p| whole(&mut p).is_some())).collect()
    }

    /// What is to be visible of these pages when they are cropped to a frame drawn on `page`, and how many pages would
    /// have too little left. The frame is cut to each page.
    fn cut(&mut self, id: DocId, seen: u64, page: u32, frame: [f32; 4], pages: &[u32]) -> Result<(Vec<(u32, [f32; 4])>, usize), String> {
        let (page, then) = self.place(id, seen, page).map_err(tr)?;
        let d = self.docs.get(&id).ok_or(tr(NOT_THERE))?;
        let lie = |p: u32| d.doc.pages().get(p as PdfPageIndex).and_then(|p| Lie::of(&p)).map_err(|e| explain(&e));
        // As it would be drawn now, if the page was turned meanwhile.
        let now = lie(page)?;
        let corner = |x, y| now.to_view(then.to_page([x, y]));
        let frame = between(corner(frame[0], frame[1]), corner(frame[2], frame[3]));
        let (mut out, mut small) = (Vec::new(), 0);
        for &p in pages {
            let lie = lie(p)?;
            let [w, h] = lie.size();
            let f = [frame[0].max(0.0), frame[1].max(0.0), frame[2].min(w), frame[3].min(h)];
            if f == [0.0, 0.0, w, h] {
                continue;
            }
            // Not a hair's breadth less because of rounding.
            if f[2] - f[0] > LEAST - 0.05 && f[3] - f[1] > LEAST - 0.05 {
                out.push((p, between(lie.to_page([f[0], f[1]]), lie.to_page([f[2], f[3]]))));
            } else {
                small += 1;
            }
        }
        Ok((out, small))
    }

    /// Applies a user edit and records how to undo it. `seen`: see [`Req::Edit`].
    fn edit(&mut self, id: DocId, edit: Edit, seen: u64) {
        let pages_len = self.docs.get(&id).map(|d| d.doc.pages().len() as u32).unwrap_or(0);
        let mut said = None;
        let gone = |me: &Self| me.send(Resp::EditFailed { error: tr(NOT_THERE).into() });
        let (note, outcome): (&'static str, Outcome) = match edit {
            Edit::Rotate { pages, clockwise } => {
                let pages = self.still(id, seen, pages);
                if pages.is_empty() {
                    return gone(self);
                }
                ("", self.run_step(id, Step::Rotate { pages, clockwise }))
            }
            Edit::Move { mut pages, before } => {
                pages.sort_unstable();
                pages.dedup();
                pages.retain(|p| *p < pages_len);
                // Work out one move per page by simulating the list.
                let mut order: Vec<u32> = (0..pages_len).collect();
                let start = before.min(pages_len) - pages.iter().filter(|p| **p < before).count() as u32;
                let mut moves = Vec::new();
                for (t, page) in pages.iter().enumerate() {
                    let target = start as usize + t;
                    let Some(from) = order.iter().position(|p| p == page) else { continue };
                    if from != target && target < order.len() {
                        let p = order.remove(from);
                        order.insert(target, p);
                        moves.push((from as u32, target as u32));
                    }
                }
                if moves.is_empty() {
                    return;
                }
                (key("Moved."), self.run_step(id, Step::Moves(moves)))
            }
            Edit::Markup { kind, from, to, color } => {
                // Line rectangles come from the cached page text, converted to page space.
                let (mut specs, mut unread) = (Vec::new(), 0);
                for page in from.0..=to.0.min(pages_len.saturating_sub(1)) {
                    let text = match self.page_text(id, page, false) {
                        Some(Text::Ready(text)) => text,
                        Some(Text::Reading) => {
                            unread += 1;
                            continue;
                        }
                        None => continue,
                    };
                    if text.boxes.is_empty() {
                        continue;
                    }
                    let a = if page == from.0 { from.1 as usize } else { 0 };
                    let b = (if page == to.0 { to.1 as usize } else { usize::MAX }).min(text.boxes.len() - 1);
                    if a > b {
                        continue;
                    }
                    let rects: Vec<[f32; 4]> =
                        line_rects(&text.boxes[a..=b]).iter().map(|r| text.rect_to_page(r)).collect();
                    if !rects.is_empty() {
                        specs.push(AnnotSpec::Markup { page, kind, rects, color });
                    }
                }
                if unread > 0 {
                    // A part of it would look like all of it.
                    let text = count("Nothing was marked, as {n} of these pages are still being read. Try again in a moment.", unread, &[]);
                    return self.send(Resp::Notice { text, error: true });
                }
                if specs.is_empty() {
                    return;
                }
                let note = match kind {
                    Markup::Highlight => key("Highlighted."),
                    Markup::Underline => key("Underlined."),
                    Markup::Strikeout => key("Struck out."),
                };
                (note, self.run_step(id, Step::AddAnnots(specs)))
            }
            Edit::Note { page, at, text } => {
                let (page, lie) = match self.place(id, seen, page) {
                    Ok(p) => p,
                    Err(e) => return self.send(Resp::EditFailed { error: tr(e).into() }),
                };
                (key("Note added."), self.run_step(id, Step::AddAnnots(vec![AnnotSpec::Note { page, at: lie.to_page(at), text }])))
            }
            Edit::Ink { page, points, color, width } => {
                let (page, lie) = match self.place(id, seen, page) {
                    Ok(p) => p,
                    Err(e) => return self.send(Resp::EditFailed { error: tr(e).into() }),
                };
                let points: Vec<[f32; 2]> = points.into_iter().map(|p| lie.to_page(p)).collect();
                if points.len() < 2 {
                    return;
                }
                ("", self.run_step(id, Step::AddAnnots(vec![AnnotSpec::Mark { page, mark: marks::Mark::Pen { lines: vec![points], color, width } }])))
            }
            Edit::Mark(change) => match self.mark(id, seen, change) {
                Ok(Some(done)) => done,
                Ok(None) => return,
                Err(e) => return self.send(Resp::EditFailed { error: tr(e).into() }),
            },
            Edit::Crop { page, frame, pages } => {
                let pages = self.still(id, seen, pages);
                let (boxes, small) = match self.cut(id, seen, page, frame, &pages) {
                    Ok(c) => c,
                    Err(error) => return self.send(Resp::EditFailed { error }),
                };
                let left = match small {
                    0 => String::new(),
                    n => count("{n} pages stay as they are, because less than 1 cm of them would be left.", n, &[]),
                };
                if boxes.is_empty() {
                    let text = if small > 0 { left } else { tr("Nothing is outside the frame, so nothing was cropped.").into() };
                    return self.send(Resp::Notice { text, error: false });
                }
                said = (small > 0).then(|| words::sentences(&[tr("Cropped."), &left]));
                (key("Cropped."), self.run_step(id, Step::Show(boxes)))
            }
            Edit::Uncrop { pages } => {
                let pages = self.still(id, seen, pages);
                let Some(d) = self.docs.get(&id) else { return };
                let all = |p: u32| d.doc.pages().get(p as PdfPageIndex).ok().and_then(|mut p| whole(&mut p));
                let boxes: Vec<_> = pages.into_iter().filter_map(|p| Some((p, all(p)?))).collect();
                if boxes.is_empty() {
                    return;
                }
                let note = if boxes.len() == 1 { key("The whole page is shown again.") } else { key("The whole pages are shown again.") };
                (note, self.run_step(id, Step::Show(boxes)))
            }
            Edit::Blank { page, after } => {
                let beside = self.place(id, seen, page).and_then(|(page, _)| {
                    let d = self.docs.get(&id).ok_or(NOT_THERE)?;
                    let lie = d.doc.pages().get(page as PdfPageIndex).and_then(|p| Lie::of(&p)).map_err(|_| NOT_THERE)?;
                    Ok((page + after as u32, lie.size()))
                });
                match beside {
                    Ok((at, size)) => (key("Blank page added."), self.run_step(id, Step::Blank(at, size))),
                    Err(e) => return self.send(Resp::EditFailed { error: tr(e).into() }),
                }
            }
            // The remaining edits have no cheap inverse: keep the document as it was.
            Edit::Delete { pages } => {
                let mut pages = self.still(id, seen, pages);
                if pages.is_empty() {
                    return gone(self);
                }
                pages.sort_unstable_by(|a, b| b.cmp(a));
                pages.dedup();
                if pages.len() as u32 >= pages_len {
                    return;
                }
                self.drop_pages(id);
                let result = self.snapshot(id).and_then(|bytes| {
                    let result = (|| {
                        let d = self.docs.get(&id).ok_or(PdfiumError::PageIndexOutOfBounds)?;
                        for &i in &pages {
                            d.doc.pages().get(i as PdfPageIndex)?.delete()?;
                        }
                        Ok(Shift::Out(pages.iter().rev().copied().collect()))
                    })();
                    self.or_back(id, bytes, result)
                });
                ("", result)
            }
            Edit::Insert { path, at } => {
                let file = crate::books::files::open(&path).map_err(PdfiumError::IoError);
                let src = match file.and_then(|f| self.pdfium.load_pdf_from_reader(f, None)) {
                    Ok(src) => src,
                    Err(e) => {
                        // Nothing has changed yet.
                        note_unopened(&e);
                        self.send(Resp::Notice { text: fill("Can't insert that file. {why}", &[("why", &explain(&e))]), error: true });
                        return;
                    }
                };
                self.drop_pages(id);
                let result = self.snapshot(id).and_then(|bytes| {
                    let count = src.pages().len();
                    let result = self.docs.get_mut(&id).ok_or(PdfiumError::PageIndexOutOfBounds).and_then(|d| {
                        let at = at.min(pages_len);
                        d.doc.pages_mut().copy_pages_from_document(&src, &format!("1-{count}"), at as PdfPageIndex)?;
                        Ok(Shift::In((at..at + count as u32).collect()))
                    });
                    self.or_back(id, bytes, result)
                });
                (key("Inserted."), result)
            }
            Edit::RemoveAnnot { page, at } => {
                let Ok((page, lie)) = self.place(id, seen, page) else { return };
                let [x, y] = lie.to_page(at);
                let Some(p) = self.page(id, page) else { return };
                let target = annots(p)
                    .into_iter()
                    .rev()
                    .find(|a| a.rects.iter().any(|r| x >= r[0] - 2.0 && x <= r[2] + 2.0 && y >= r[1] - 2.0 && y <= r[3] + 2.0));
                let Some(target) = target else { return };
                let snapshot = self.snapshot(id);
                self.drop_pages(id);
                let result = snapshot.and_then(|bytes| {
                    let d = self.docs.get(&id).ok_or(PdfiumError::PageIndexOutOfBounds)?;
                    let p = d.doc.pages().get(page as PdfPageIndex)?;
                    let b = p.bindings();
                    unsafe { b.FPDFPage_RemoveAnnot(b.get_handle_from_page(&p), target.index) };
                    Ok((Step::Restore(Snapshot::of(&bytes), Shift::In(Vec::new())), Changed::Pages(vec![page])))
                });
                (key("Removed."), result)
            }
            Edit::Fill { page, index, name, value } => {
                let filled = match self.place(id, seen, page) {
                    Ok((page, _)) => self.fill(id, page, index, Some(&name), value),
                    Err(e) => return self.send(Resp::EditFailed { error: tr(e).into() }),
                };
                match filled {
                    // It says that already.
                    Ok(None) => return,
                    Ok(Some(done)) => ("", Ok(done)),
                    Err(e) => ("", Err(e)),
                }
            }
            Edit::Redact { marks, keep_maker } => match self.redact(id, seen, marks, keep_maker) {
                Ok((step, changed, pictures)) => {
                    said = (pictures > 0).then(|| words::sentences(&[tr("Redacted."), &count("{n} pages became pictures, because what is marked couldn't be cut out of them alone. Their text can't be selected any more.", pictures, &[])]));
                    (key("Redacted."), Ok((step, changed)))
                }
                // Nothing has changed.
                Err(e) => {
                    shorui_problems::not_made();
                    return self.send(Resp::Notice { text: fill("Can't redact. {why}", &[("why", &explain(&e))]), error: true });
                }
            },
        };
        match outcome {
            Ok((inverse, changed)) => {
                if let Some(d) = self.docs.get_mut(&id) {
                    d.redo.clear();
                    d.undo.push(inverse);
                    // Keep the history within its step and memory limits, dropping the oldest.
                    while d.undo.len() > UNDO_STEPS || Snapshot::together(d.undo.iter().filter_map(Step::whole)) > UNDO_BYTES {
                        d.undo.remove(0);
                    }
                }
                self.changed(id, changed, note);
                if let Some(text) = said {
                    self.send(Resp::Notice { text, error: false });
                }
            }
            Err(e) => {
                shorui_problems::not_made();
                self.send(Resp::EditFailed { error: explain(&e) });
                // Some pages may already have changed, so lay everything out again.
                self.changed(id, Changed::All(Shift::In(Vec::new())), "");
            }
        }
    }

    /// Undo or redo: runs the newest step of one stack and files its inverse on the other.
    fn history(&mut self, id: DocId, undo: bool) {
        let Some(d) = self.docs.get_mut(&id) else { return };
        let Some(step) = (if undo { d.undo.pop() } else { d.redo.pop() }) else { return };
        match self.run_step(id, step) {
            Ok((inverse, changed)) => {
                if let Some(d) = self.docs.get_mut(&id) {
                    if undo { d.redo.push(inverse) } else { d.undo.push(inverse) }
                }
                self.changed(id, changed, if undo { key("Undone.") } else { key("Redone.") });
            }
            Err(e) => {
                shorui_problems::not_made();
                self.send(Resp::EditFailed { error: explain(&e) });
                self.changed(id, Changed::All(Shift::In(Vec::new())), "");
            }
        }
    }

    /// Runs one step and returns the step that reverses it.
    fn run_step(&mut self, id: DocId, step: Step) -> Outcome {
        self.drop_pages(id);
        let missing = PdfiumError::PageIndexOutOfBounds;
        match step {
            Step::Rotate { pages, clockwise } => {
                let d = self.docs.get(&id).ok_or(missing)?;
                let mut before = Vec::new();
                for &i in &pages {
                    let mut p = d.doc.pages().get(i as PdfPageIndex)?;
                    before.push((i, Lie::of(&p)?));
                    use PdfPageRenderRotation::*;
                    let next = match (p.rotation()?, clockwise) {
                        (None, true) | (Degrees180, false) => Degrees90,
                        (Degrees90, true) | (Degrees270, false) => Degrees180,
                        (Degrees180, true) | (None, false) => Degrees270,
                        (Degrees270, true) | (Degrees90, false) => None,
                    };
                    p.set_rotation(next);
                }
                Ok((Step::Rotate { pages, clockwise: !clockwise }, Changed::Turned(before)))
            }
            Step::Show(boxes) => {
                let d = self.docs.get(&id).ok_or(missing)?;
                let mut before = Vec::new();
                for &(i, all) in &boxes {
                    let done = d.doc.pages().get(i as PdfPageIndex).and_then(|mut p| {
                        before.push((i, Lie::of(&p)?));
                        show_only(&mut p, all)
                    });
                    if let Err(e) = done {
                        // All of them or none.
                        for &(i, lie) in &before {
                            let _ = d.doc.pages().get(i as PdfPageIndex).and_then(|mut p| show_only(&mut p, lie.seen));
                        }
                        return Err(e);
                    }
                }
                Ok((Step::Show(before.iter().map(|b| (b.0, b.1.seen)).collect()), Changed::Turned(before)))
            }
            Step::Blank(at, [w, h]) => {
                let d = self.docs.get_mut(&id).ok_or(missing)?;
                let size = PdfPagePaperSize::Custom(PdfPoints::new(w), PdfPoints::new(h));
                let mut page = d.doc.pages_mut().create_page_at_index(size, at as PdfPageIndex)?;
                // What all pages of the file show may be another part of a page.
                let fits = Lie::of(&page).is_ok_and(|l| l.seen.iter().zip([0.0, 0.0, w, h]).all(|(a, b)| (a - b).abs() < 0.1));
                if !fits && let Err(e) = show_only(&mut page, [0.0, 0.0, w, h]) {
                    let _ = page.delete();
                    return Err(e);
                }
                Ok((Step::Unblank(at, [w, h]), Changed::All(Shift::In(vec![at]))))
            }
            Step::Unblank(at, size) => {
                let d = self.docs.get(&id).ok_or(missing)?;
                d.doc.pages().get(at as PdfPageIndex)?.delete()?;
                Ok((Step::Blank(at, size), Changed::All(Shift::Out(vec![at]))))
            }
            Step::Moves(moves) => {
                let d = self.docs.get(&id).ok_or(missing)?;
                let b = d.doc.bindings();
                let handle = b.get_handle_from_document(&d.doc);
                for &(from, to) in &moves {
                    let index = [from as c_int];
                    if !b.is_true(unsafe { b.FPDF_MovePages(handle, index.as_ptr(), 1, to as c_int) }) {
                        return Err(PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::Unknown));
                    }
                }
                Ok((Step::Moves(back(&moves)), Changed::All(Shift::Moves(moves))))
            }
            Step::AddAnnots(specs) => {
                let d = self.docs.get(&id).ok_or(missing)?;
                for spec in &specs {
                    let mut p = d.doc.pages().get(spec.page() as PdfPageIndex)?;
                    // Annotations live outside the page content, so leave the content alone.
                    p.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
                    create_annot(&p, spec)?;
                }
                let pages = specs.iter().map(AnnotSpec::page).collect();
                Ok((Step::PopAnnots(specs), Changed::Pages(pages)))
            }
            Step::PopAnnots(specs) => {
                let d = self.docs.get(&id).ok_or(missing)?;
                for spec in specs.iter().rev() {
                    let mut p = d.doc.pages().get(spec.page() as PdfPageIndex)?;
                    p.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
                    let b = p.bindings();
                    let handle = b.get_handle_from_page(&p);
                    unsafe {
                        let count = b.FPDFPage_GetAnnotCount(handle);
                        if count > 0 {
                            b.FPDFPage_RemoveAnnot(handle, count - 1);
                        }
                    }
                }
                let pages = specs.iter().map(AnnotSpec::page).collect();
                Ok((Step::AddAnnots(specs), Changed::Pages(pages)))
            }
            Step::Mark { page, index, state } => self.put_mark(id, page, index, state),
            Step::Restore(before, shift) => Ok((Step::Restore(self.restore(id, &before)?, shift.clone().back()), Changed::All(shift))),
            Step::Unredact(before) => {
                let now = self.restore(id, &before)?;
                self.docs.get_mut(&id).into_iter().for_each(|d| d.redacted -= 1);
                Ok((Step::Redact(now), Changed::All(Shift::In(Vec::new()))))
            }
            Step::Redact(after) => {
                let now = self.restore(id, &after)?;
                self.docs.get_mut(&id).into_iter().for_each(|d| d.redacted += 1);
                Ok((Step::Unredact(now), Changed::All(Shift::In(Vec::new()))))
            }
            // Filled in and back again: there is always something to change.
            Step::Fill { page, index, value } => self.fill(id, page, index, None, value)?.ok_or(missing),
        }
    }

    /// Puts another state of the document in place of this one, which it gives back.
    fn restore(&mut self, id: DocId, other: &Snapshot) -> Result<Snapshot, PdfiumError> {
        let current = Snapshot::of(&self.snapshot(id)?);
        let doc = self.load(other.bytes(), id)?;
        if let Some(d) = self.docs.get_mut(&id) {
            d.doc = doc;
            d.file = None;
            d.ocr.clear();
            d.layout += 1;
            d.pristine = false;
        }
        Ok(current)
    }

    /// Tells the UI what changed and what it can now undo and redo.
    fn changed(&mut self, id: DocId, changed: Changed, note: &'static str) {
        self.drop_pages(id);
        let Some(d) = self.docs.get_mut(&id) else { return };
        d.epoch += 1;
        let all = !matches!(changed, Changed::Pages(_));
        if all {
            // Pages may have moved, so recognised text no longer lines up with page numbers.
            d.ocr.clear();
            d.forget_letters();
            d.layout += 1;
            d.pristine = false;
            self.copying.take_if(|c| c.id == id);
        }
        let resp = Resp::Edited {
            id,
            epoch: d.epoch,
            sizes: if all { sizes_of(&d.doc) } else { Vec::new() },
            outline: if all { outline_of(&d.doc) } else { Vec::new() },
            moved: matches!(changed, Changed::All(_)),
            pages: if let Changed::Pages(p) = &changed { Some(p.clone()) } else { None },
            note,
            can_undo: !d.undo.is_empty(),
            can_redo: !d.redo.is_empty(),
        };
        d.past.push_back((d.epoch, changed));
        if d.past.len() > 100 {
            d.past.pop_front();
        }
        self.send(resp);
    }

    fn tile(&mut self, j: TileJob) {
        let Some(epoch) = self.docs.get(&j.id).map(|d| d.epoch) else { return };
        let night = self.gens.night.load(Ordering::Relaxed);
        let photos = self.photos_at(j.id, j.page, night);
        let Some(page) = self.page(j.id, j.page) else { return };
        let pw = (page.width().value * j.scale).round().max(1.0) as i32;
        let ph = (page.height().value * j.scale).round().max(1.0) as i32;
        let (x0, y0) = ((j.tx * TILE) as i32, (j.ty * TILE) as i32);
        if x0 >= pw || y0 >= ph {
            return;
        }
        let (w, h) = ((pw - x0).min(TILE as i32), (ph - y0).min(TILE as i32));
        let Some(image) = render(page, pw, ph, x0, y0, w, h, photos.as_ref().map(|p| &p[..])) else { return };
        let bytes = (w * h * 4) as usize;
        let tex = self.ctx.load_texture("tile", image, TextureOptions::LINEAR);
        self.send(Resp::Tile { id: j.id, epoch, night, page: j.page, scale: j.scale, tx: j.tx, ty: j.ty, tex, bytes });
    }

    fn thumb(&mut self, j: ThumbJob) {
        let Some(epoch) = self.docs.get(&j.id).map(|d| d.epoch) else { return };
        let night = self.gens.night.load(Ordering::Relaxed);
        let photos = self.photos_at(j.id, j.page, night);
        let Some(page) = self.page(j.id, j.page) else { return };
        let scale = j.width as f32 / page.width().value.max(1.0);
        let pw = j.width.max(1) as i32;
        let ph = (page.height().value * scale).round().clamp(1.0, 4096.0) as i32;
        let Some(image) = render(page, pw, ph, 0, 0, pw, ph, photos.as_ref().map(|p| &p[..])) else { return };
        let tex = self.ctx.load_texture("thumb", image, TextureOptions::LINEAR);
        self.send(Resp::Thumb { id: j.id, epoch, night, page: j.page, tex });
    }
}

/// Where the photographs of a page are, in points from its top left.
type Photos = Arc<Vec<[f32; 4]>>;

/// The photographs of a page, which night reading leaves alone.
fn photos(page: &PdfPage<'static>) -> Vec<[f32; 4]> {
    let pictures = pictures(page);
    if pictures.is_empty() {
        return Vec::new();
    }
    let points = [page.width().value.max(1.0), page.height().value.max(1.0)];
    let wide = (night::LOOK as f32 * points[0] / points[1]).round().clamp(16.0, 4096.0) as i32;
    let Some(image) = render(page, wide, night::LOOK, 0, 0, wide, night::LOOK, None) else { return Vec::new() };
    night::Look::new(image.size[0], image.size[1], image.pixels.iter().map(|p| [p.r(), p.g(), p.b()])).photos_in(&pictures, points)
}

/// Where a page has pictures, in points from its top left, also those inside of forms.
fn pictures(page: &PdfPage<'static>) -> Vec<[f32; 4]> {
    const S: f32 = 8.0;
    const PICTURE: i32 = 3;
    const FORM: i32 = 5;
    let b = page.bindings();
    let config = PdfRenderConfig::new().set_target_size((page.width().value * S).round() as i32, (page.height().value * S).round() as i32);
    let view = |x: f32, y: f32| page.points_to_pixels(PdfPoints::new(x), PdfPoints::new(y), &config).ok().map(|(a, b)| [a as f32 / S, b as f32 / S]);
    let mut out = Vec::new();
    // SAFETY: the page is open, and lets go of none of its things meanwhile. A form's are only asked for by their number.
    unsafe {
        let handle = b.get_handle_from_page(page);
        // Each with the way from its form to the page.
        let mut todo: Vec<_> = (0..b.FPDFPage_CountObjects(handle).min(20_000)).map(|k| (b.FPDFPage_GetObject(handle, k), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0f32], 0)).collect();
        let mut seen = 0;
        while let Some((object, m, depth)) = todo.pop() {
            seen += 1;
            if object.is_null() || seen > 40_000 || out.len() >= 400 {
                continue;
            }
            match b.FPDFPageObj_GetType(object) {
                PICTURE => {
                    let mut r = [0.0f32; 4];
                    let [x0, y0, x1, y1] = &mut r;
                    if b.FPDFPageObj_GetBounds(object, x0, y0, x1, y1) == 0 {
                        continue;
                    }
                    let corners = [(r[0], r[1]), (r[2], r[1]), (r[0], r[3]), (r[2], r[3])].map(|(x, y)| view(m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]));
                    let [Some(a), Some(b), Some(c), Some(d)] = corners else { continue };
                    let least = |i: usize| a[i].min(b[i]).min(c[i]).min(d[i]);
                    let most = |i: usize| a[i].max(b[i]).max(c[i]).max(d[i]);
                    out.push([least(0), least(1), most(0), most(1)]);
                }
                FORM if depth < 4 => {
                    let mut f = FS_MATRIX { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
                    if b.FPDFPageObj_GetMatrix(object, &mut f) == 0 {
                        continue;
                    }
                    let to = [
                        f.a * m[0] + f.b * m[2],
                        f.a * m[1] + f.b * m[3],
                        f.c * m[0] + f.d * m[2],
                        f.c * m[1] + f.d * m[3],
                        f.e * m[0] + f.f * m[2] + m[4],
                        f.e * m[1] + f.f * m[3] + m[5],
                    ];
                    for k in 0..b.FPDFFormObj_CountObjects(object).clamp(0, 20_000) {
                        todo.push((b.FPDFFormObj_GetObject(object, k as _), to, depth + 1));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Renders the `w`×`h` window at (`x0`, `y0`) of a page drawn `pw`×`ph` pixels large. `night`: light on dark, but for
/// these photographs.
#[allow(clippy::too_many_arguments)]
fn render(page: &PdfPage<'static>, pw: i32, ph: i32, x0: i32, y0: i32, w: i32, h: i32, night: Option<&[[f32; 4]]>) -> Option<ColorImage> {
    let mut bitmap = PdfBitmap::empty(w, h, PdfBitmapFormat::BGRA).ok()?;
    let config = PdfRenderConfig::new()
        .set_target_size(pw, ph)
        .set_origin(-x0, -y0)
        .set_format(PdfBitmapFormat::BGRA)
        .set_reverse_byte_order(true)
        .set_clear_color(PdfColor::new(255, 255, 255, 255))
        .render_annotations(true)
        .render_form_data(true);
    page.render_into_bitmap_with_config(&mut bitmap, &config).ok()?;
    let mut raw = bitmap.as_raw_bytes();
    let (w, h) = (w as usize, h as usize);
    let stride = raw.len() / h;
    if stride < w * 4 {
        return None;
    }
    if stride != w * 4 {
        let mut packed = Vec::with_capacity(w * h * 4);
        for row in raw.chunks_exact(stride) {
            packed.extend_from_slice(&row[..w * 4]);
        }
        raw = packed;
    }
    if let Some(photos) = night {
        night::turn(&mut raw, w, [x0, y0], [pw, ph], [page.width().value, page.height().value], photos);
    }
    Some(ColorImage::from_rgba_premultiplied([w, h], &raw))
}

#[cfg(all(test, windows))]
pub mod tests {
    use super::*;
    use crate::testing::{self, Page};
    #[path = "../../render_scans_tests.rs"]
    mod scans_tests;
    use std::{
        sync::{Mutex, MutexGuard, atomic::AtomicU64},
        time::Duration,
    };

    mod marks;

    /// One worker for all tests, which take turns: PDFium can't do two things at once.
    pub struct Desk {
        pub turn: MutexGuard<'static, (Sender<Req>, Receiver<Resp>, Arc<Gens>)>,
        pub id: DocId,
        _pdfium: MutexGuard<'static, ()>,
    }

    /// The next one may use PDFium when the worker is done with it.
    impl Drop for Desk {
        fn drop(&mut self) {
            let _ = self.turn.0.send(Req::Close { id: self.id });
            let _ = self.turn.0.send(Req::Undo { id: self.id });
            while self.turn.1.recv_timeout(Duration::from_secs(60)).is_ok_and(|r| !matches!(r, Resp::EditDone { .. })) {}
        }
    }

    impl Desk {
        /// With this file open.
        pub fn open(path: &Path) -> Self {
            type Worker = (Sender<Req>, Receiver<Resp>, Arc<Gens>);
            static WORKER: OnceLock<Mutex<Worker>> = OnceLock::new();
            static ID: AtomicU64 = AtomicU64::new(1);
            testing::folder();
            let pdfium = testing::turn();
            let worker = WORKER.get_or_init(|| {
                let gens = Arc::new(Gens::default());
                let (req, resp) = spawn(egui::Context::default(), gens.clone(), Kind::Windows);
                Mutex::new((req, resp, gens))
            });
            let desk = Self { turn: worker.lock().unwrap_or_else(|e| e.into_inner()), id: ID.fetch_add(1, Ordering::Relaxed), _pdfium: pdfium };
            desk.turn.1.try_iter().for_each(drop);
            desk.turn.2.ocr.store(false, Ordering::Relaxed);
            // Whatever engine the test before it used.
            desk.ask(Req::OcrEngine(Kind::Windows));
            desk.ask(Req::Open { id: desk.id, path: path.into(), password: None });
            desk.until(|r| matches!(r, Resp::Opened { .. }));
            desk
        }

        pub fn ask(&self, req: Req) {
            self.turn.0.send(req).unwrap();
        }

        /// The answers up to this one.
        pub fn until(&self, last: impl Fn(&Resp) -> bool) -> Vec<Resp> {
            let mut all = Vec::new();
            loop {
                let r = self.turn.1.recv_timeout(Duration::from_secs(60)).expect("the worker doesn't answer");
                if let Resp::OpenFailed { error, .. } | Resp::Fatal(error) = &r {
                    panic!("{error}");
                }
                all.push(r);
                if last(all.last().unwrap()) {
                    return all;
                }
            }
        }

        pub fn edit(&self, edit: Edit) -> Vec<Resp> {
            self.ask(Req::Edit { id: self.id, edit, seen: NOW });
            self.until(|r| matches!(r, Resp::EditDone { .. }))
        }
    }

    pub fn failure(all: &[Resp]) -> Option<&str> {
        all.iter().find_map(|r| match r {
            Resp::EditFailed { error } | Resp::SaveFailed { error, .. } | Resp::Notice { text: error, error: true } => Some(error.as_str()),
            _ => None,
        })
    }

    #[test]
    fn every_change_is_answered_once() {
        let file = testing::file("answers.pdf", &[Page::Text("one"), Page::Text("two")], false, 0);
        let d = Desk::open(&file);
        let color = [1, 2, 3];
        // Each of them has nothing to change, or can't be done.
        let nothing = [
            Edit::Move { pages: vec![0], before: 0 },
            Edit::Markup { kind: Markup::Highlight, from: (0, 90), to: (0, 95), color },
            Edit::Ink { page: 0, points: vec![[1.0, 1.0]], color, width: 1.0 },
            Edit::Delete { pages: vec![0, 1] },
            Edit::Insert { path: "Z:\\made-up\\gone.pdf".into(), at: 0 },
            Edit::RemoveAnnot { page: 0, at: [1.0, 1.0] },
            Edit::Note { page: 9, at: [1.0, 1.0], text: "lost".into() },
        ];
        let count = nothing.len();
        nothing.into_iter().for_each(|edit| d.ask(Req::Edit { id: d.id, edit, seen: NOW }));
        d.ask(Req::Undo { id: d.id });
        d.ask(Req::Redo { id: d.id });
        // For one that isn't open any more, too.
        d.ask(Req::Edit { id: d.id + 1000, edit: Edit::Rotate { pages: vec![0], clockwise: true }, seen: NOW });
        d.ask(Req::Copy { id: d.id, from: (0, 0), to: (0, 2) });
        let all = d.until(|r| matches!(r, Resp::Copied(_)));
        assert_eq!(all.iter().filter(|r| matches!(r, Resp::EditDone { .. })).count(), count + 3);
        // A note that can't be put there is said to be lost.
        assert!(failure(&all).is_some());

        let done = d.edit(Edit::Rotate { pages: vec![0], clockwise: true });
        assert!(matches!(done[..], [Resp::Edited { can_undo: true, moved: false, .. }, Resp::EditDone { .. }]));
        let done = d.edit(Edit::Delete { pages: vec![0] });
        assert!(matches!(done[..], [Resp::Edited { moved: true, .. }, Resp::EditDone { .. }]));
    }

    /// What each page says and the notes on it, as the pages are now.
    fn sheets(d: &Desk) -> Vec<(String, usize)> {
        let id = d.id;
        let count = pages::call(move |w| w.docs[&id].doc.pages().len() as u32).unwrap();
        (0..count).map(|p| pages::text(id, p).unwrap()).map(|t| (t.chars.iter().collect(), t.notes.len())).collect()
    }

    /// A list the pages are kept in beside the PDF says the same, whatever is done and undone.
    #[test]
    fn page_numbers_are_followed_through_changes() {
        let mut seed = 7u32;
        let mut some = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % below
        };
        let start: Vec<u32> = (0..12).collect();
        for _ in 0..200 {
            let (mut list, mut done, mut new) = (start.clone(), Vec::new(), 100);
            for _ in 0..8 {
                let n = list.len() as u32;
                let shift = match some(3) {
                    0 => {
                        let at = some(n + 1);
                        Shift::In((at..=at + some(3)).collect())
                    }
                    1 if n > 4 => {
                        let mut out = vec![some(n), some(n), some(n)];
                        out.sort();
                        out.dedup();
                        Shift::Out(out)
                    }
                    _ => Shift::Moves(vec![(some(n), some(n)), (some(n), some(n))]),
                };
                match &shift {
                    Shift::In(p) => p.iter().for_each(|p| {
                        new += 1;
                        list.insert(*p as usize, new);
                    }),
                    Shift::Out(p) => p.iter().rev().for_each(|p| _ = list.remove(*p as usize)),
                    Shift::Moves(m) => m.iter().for_each(|&(from, to)| {
                        let page = list.remove(from as usize);
                        list.insert(to as usize, page);
                    }),
                }
                done.push(shift);
                for page in &start {
                    let now = done.iter().try_fold(*page, |p, s| s.now(p));
                    assert_eq!(now, list.iter().position(|p| p == page).map(|p| p as u32));
                }
            }
            // Undone, every page that stayed has its old number.
            for page in start.iter().filter(|p| list.contains(p)) {
                let mut now = list.iter().position(|p| p == page).unwrap() as u32;
                for s in done.iter().rev() {
                    now = s.clone().back().now(now).unwrap();
                }
                assert_eq!(now, *page);
            }
        }
    }

    /// Something begun on a page goes there, whatever was done to the pages meanwhile.
    #[test]
    fn a_note_begun_before_a_change_lands_on_its_page() {
        let four = [Page::Text("one"), Page::Text("two"), Page::Text("three"), Page::Text("four")];
        let file = testing::file("begun.pdf", &four, false, 0);
        let other = testing::file("begun-other.pdf", &[Page::Text("new"), Page::Text("new")], false, 0);
        let d = Desk::open(&file);
        // On "two", as the pages were at first.
        let note = || Edit::Note { page: 1, at: [50.0, 60.0], text: "mine".into() };
        let begun = |edit| {
            d.ask(Req::Edit { id: d.id, edit, seen: 0 });
            d.until(|r| matches!(r, Resp::EditDone { .. }))
        };
        let noted = || sheets(&d).into_iter().filter(|s| s.1 > 0).collect::<Vec<_>>();
        let undo = || {
            d.ask(Req::Undo { id: d.id });
            d.until(|r| matches!(r, Resp::EditDone { .. }));
        };
        let two = [("two".to_string(), 1)];
        d.edit(Edit::Insert { path: other, at: 0 });
        begun(note());
        assert_eq!(noted(), two);
        undo();
        d.edit(Edit::Move { pages: vec![3], before: 6 });
        d.edit(Edit::Move { pages: vec![5], before: 0 });
        d.edit(Edit::Delete { pages: vec![1] });
        begun(note());
        assert_eq!(noted(), two);
        undo();
        // Undone, too: the deleted page, both moves and the insert.
        (0..4).for_each(|_| undo());
        assert_eq!(sheets(&d).len(), 4);
        begun(note());
        assert_eq!(noted(), two);
        undo();

        // Blank pages, and one beside the page it was meant for.
        d.edit(Edit::Blank { page: 0, after: false });
        begun(note());
        assert_eq!(noted(), two);
        begun(Edit::Blank { page: 1, after: true });
        assert_eq!(sheets(&d).iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["", "one", "two", "", "three", "four"]);
        (0..3).for_each(|_| undo());

        // A pen line, and removing a mark.
        d.edit(Edit::Move { pages: vec![1], before: 4 });
        begun(Edit::Ink { page: 1, points: vec![[50.0, 60.0], [90.0, 80.0]], color: [1, 2, 3], width: 2.0 });
        assert_eq!(pages::text(d.id, 3).unwrap().marks.len(), 1);
        begun(Edit::RemoveAnnot { page: 1, at: [70.0, 70.0] });
        assert_eq!(pages::text(d.id, 3).unwrap().marks.len(), 0);

        // The place on a page that was turned meanwhile: the same words as before.
        d.edit(Edit::Rotate { pages: vec![3], clockwise: true });
        begun(note());
        let at = pages::text(d.id, 3).unwrap().notes[0].0;
        assert!((at[0] - 520.0).abs() < 1.0 && (at[1] - 50.0).abs() < 1.0, "{at:?}");

        // Its page is gone: it is said, and nothing lands elsewhere. A page isn't deleted twice.
        undo();
        begun(Edit::Delete { pages: vec![1] });
        let before = sheets(&d);
        assert!(failure(&begun(note())).is_some_and(|e| e == NOT_THERE));
        assert!(failure(&begun(Edit::Delete { pages: vec![1] })).is_some_and(|e| e == NOT_THERE));
        assert_eq!(sheets(&d), before);
    }

    /// A page with four words, 100 points from each corner of its 400 by 600 points.
    const CORNERS: Page = Page::Raw("BT /F 20 Tf 100 500 Td (topleft) Tj ET BT /F 20 Tf 250 500 Td (topright) Tj ET BT /F 20 Tf 100 100 Td (lowleft) Tj ET BT /F 20 Tf 250 100 Td (lowright) Tj ET");

    fn size(d: &Desk, page: u32) -> [f32; 2] {
        let id = d.id;
        pages::call(move |w| w.docs.get(&id).map(|d| sizes_of(&d.doc)[page as usize])).unwrap().unwrap()
    }

    pub fn words(d: &Desk, page: u32) -> String {
        pages::text(d.id, page).unwrap().chars.iter().collect::<String>().replace("\r\n", " ")
    }

    fn cropped(d: &Desk) -> Vec<u32> {
        let id = d.id;
        pages::call(move |w| w.cropped(id, &(0..w.docs[&id].doc.pages().len() as u32).collect::<Vec<_>>())).unwrap()
    }

    /// The boxes in the file: what is visible, and all of the page.
    fn boxes(path: &Path, page: i32) -> ([f32; 4], [f32; 4]) {
        let path = path.to_path_buf();
        pages::call(move |w| {
            let doc = w.pdfium.load_pdf_from_byte_vec(std::fs::read(path).unwrap(), None).unwrap();
            let p = doc.pages().get(page).unwrap();
            (sides(&p.boundaries().crop().unwrap().bounds), sides(&p.boundaries().media().unwrap().bounds))
        })
        .unwrap()
    }

    pub fn save(d: &Desk, name: &str) -> PathBuf {
        let to = testing::folder().join(name);
        d.ask(Req::Save { id: d.id, path: to.clone(), over: false });
        assert!(d.until(|r| matches!(r, Resp::JobDone)).iter().any(|r| matches!(r, Resp::Saved { .. })));
        to
    }

    /// A page as night reading shows it, one dot to a point.
    pub fn at_night(d: &Desk, page: u32) -> ColorImage {
        let id = d.id;
        pages::call(move |w| {
            let p = w.page(id, page).unwrap();
            let (wide, high) = (p.width().value as i32, p.height().value as i32);
            render(p, wide, high, 0, 0, wide, high, Some(&photos(p))).unwrap()
        })
        .unwrap()
    }

    pub fn step(d: &Desk, undo: bool) -> Vec<Resp> {
        d.ask(if undo { Req::Undo { id: d.id } } else { Req::Redo { id: d.id } });
        d.until(|r| matches!(r, Resp::EditDone { .. }))
    }

    fn close_to(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.1)
    }

    /// Whatever is changed in a PDF with a password, its copy asks for it too. (Pages taken out into a new PDF don't.)
    #[test]
    fn a_password_stays_with_the_copy() {
        let file = testing::folder().join("locked.pdf");
        std::fs::write(&file, include_bytes!("test-files/locked.pdf")).unwrap();
        // (Starts the engine, and keeps other tests out of it.)
        let _desk = Desk::open(&testing::file("beside-locked.pdf", &[Page::Text("open")], false, 0));
        assert_eq!(pages::open(&file, None).err().as_deref(), Some("password"));
        let edits = [
            Edit::Rotate { pages: vec![0], clockwise: true },
            Edit::Note { page: 0, at: [50.0, 50.0], text: "a".into() },
            Edit::Crop { page: 0, frame: [10.0, 10.0, 200.0, 300.0], pages: vec![0] },
            Edit::Blank { page: 1, after: true },
            Edit::Delete { pages: vec![1] },
            Edit::Move { pages: vec![2], before: 0 },
        ];
        for (n, e) in edits.into_iter().enumerate() {
            let (id, _) = pages::open(&file, Some("paper boat".into())).unwrap();
            pages::edit(id, e, None).unwrap();
            assert!(!pages::bytes(id).unwrap().1, "edit {n}");
            pages::history(id, true).unwrap();
            assert!(!pages::bytes(id).unwrap().1, "edit {n} undone");
            pages::close(id);
        }
    }

    /// The same frame as it is seen, on a page turned each way: what is inside it stays, wherever it is in the file.
    #[test]
    fn a_crop_keeps_what_is_in_the_frame_however_the_page_is_turned() {
        // The page begins at -50, 20, as some do.
        let page = |k: usize| format!("/MediaBox[-50 20 350 620]/Rotate {}", 90 * k);
        let raw = Page::Raw("BT /F 20 Tf 50 520 Td (topleft) Tj ET BT /F 20 Tf 200 520 Td (topright) Tj ET BT /F 20 Tf 50 120 Td (lowleft) Tj ET BT /F 20 Tf 200 120 Td (lowright) Tj ET");
        let file = testing::folder().join("turned.pdf");
        std::fs::write(&file, testing::pdf_with(&[raw; 4], false, 0, &testing::With { page: &page, ..Default::default() })).unwrap();
        let d = Desk::open(&file);
        // Where a word is on the page as it is seen now, by the way the engine itself puts letters there.
        let find = |page: u32, word: &str| {
            let t = pages::text(d.id, page).unwrap();
            let s: String = t.chars.iter().collect();
            let at = s.find(word).unwrap();
            t.boxes[at..at + word.len()].iter().fold([f32::MAX, f32::MAX, 0.0, 0.0], |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
        };
        for page in 0..4 {
            let [w, h] = size(&d, page);
            assert_eq!([w, h], if page % 2 == 0 { [400.0, 600.0] } else { [600.0, 400.0] });
            let b = find(page, "topright");
            let frame = [b[0] - 20.0, b[1] - 10.0, b[2] + 30.0, b[3] + 40.0];
            assert!(matches!(d.edit(Edit::Crop { page, frame, pages: vec![page] })[..], [Resp::Edited { moved: false, pages: None, .. }, Resp::EditDone { .. }]));
            assert!(close_to(&size(&d, page), &[frame[2] - frame[0], frame[3] - frame[1]]), "{page}");
            assert_eq!(words(&d, page), "topright");
            // It lies where it was in the frame.
            let now = find(page, "topright");
            assert!((now[0] - 20.0).abs() < 0.3 && (now[1] - 10.0).abs() < 0.3, "{page}: {now:?}");
        }
        assert_eq!(cropped(&d), [0, 1, 2, 3]);
        // Turned after it, and cropped again inside of it.
        d.edit(Edit::Rotate { pages: vec![0, 1, 2, 3], clockwise: true });
        assert_eq!(words(&d, 0), "topright");
        let [w, h] = size(&d, 2);
        d.edit(Edit::Crop { page: 2, frame: [0.0, 0.0, w, h / 2.0], pages: vec![2] });
        assert!(close_to(&size(&d, 2), &[w, h / 2.0]));
        (0..6).for_each(|_| drop(step(&d, true)));
        assert!(cropped(&d).is_empty());
        for p in 0..4 {
            let all = words(&d, p);
            assert!(["topleft", "topright", "lowleft", "lowright"].iter().all(|w| all.contains(w)), "{all}");
        }
        (0..6).for_each(|_| drop(step(&d, false)));
        assert!(close_to(&size(&d, 2), &[w, h / 2.0]));
        // All of them again, turned as they are.
        d.edit(Edit::Uncrop { pages: vec![0, 1, 2, 3] });
        assert!(cropped(&d).is_empty());
        assert_eq!(size(&d, 0), [600.0, 400.0]);
        let saved = save(&d, "turned-saved.pdf");
        assert_eq!(boxes(&saved, 1), ([-50.0, 20.0, 350.0, 620.0], [-50.0, 20.0, 350.0, 620.0]));
    }

    /// One frame for all pages, where they differ: another size, a size that comes from the file, a crop box already.
    #[test]
    fn a_frame_is_cut_to_each_page() {
        let page = |k: usize| match k {
            0 => String::new(),
            1 => "/MediaBox[0 0 200 300]".into(),
            // Only a little of this one would be left, and nothing of the next.
            2 => "/MediaBox[0 0 120 600]".into(),
            3 => "/MediaBox[0 0 90 90]".into(),
            4 => "/CropBox[100 0 400 600]".into(),
            // A box larger than the page, and one that is all of it.
            5 => "/CropBox[-100 -100 900 900]".into(),
            _ => "/MediaBox[0 0 400 600]/CropBox[0 0 400 600]".into(),
        };
        let file = testing::folder().join("sizes.pdf");
        let with = testing::With { page: &page, all_pages: "/MediaBox[0 0 400 600]", ..Default::default() };
        std::fs::write(&file, testing::pdf_with(&[CORNERS; 7], false, 0, &with)).unwrap();
        let d = Desk::open(&file);
        assert_eq!(size(&d, 4), [300.0, 600.0]);
        assert_eq!(cropped(&d), [4]);
        let all = || (0..7).collect::<Vec<u32>>();
        let sizes = || all().into_iter().map(|p| size(&d, p)).collect::<Vec<_>>();
        let before = sizes();

        let said = d.edit(Edit::Crop { page: 0, frame: [100.0, 50.0, 380.0, 400.0], pages: all() });
        assert!(said.iter().any(|r| matches!(r, Resp::Notice { text, error: false } if text == "Cropped. 2 pages stay as they are, because less than 1 cm of them would be left.")));
        let after = [[280.0, 350.0], [100.0, 250.0], [120.0, 600.0], [90.0, 90.0], [200.0, 350.0], [280.0, 350.0], [280.0, 350.0]];
        assert!(sizes().iter().zip(after).all(|(a, b)| close_to(a, &b)), "{:?}", sizes());
        assert_eq!(words(&d, 0), "topleft topright");
        assert_eq!(cropped(&d), [0, 1, 4, 5, 6]);
        // One step back, and all of it is there.
        assert!(matches!(step(&d, true)[..], [Resp::Edited { can_undo: false, can_redo: true, .. }, Resp::EditDone { .. }]));
        assert_eq!(sizes(), before);
        assert_eq!(cropped(&d), [4]);
        step(&d, false);

        // Saved for others, opened again, and whole again.
        let saved = save(&d, "sizes-saved.pdf");
        assert_eq!(boxes(&saved, 1), ([100.0, 0.0, 200.0, 250.0], [0.0, 0.0, 200.0, 300.0]));
        assert!(close_to(&boxes(&saved, 6).0, &[100.0, 200.0, 380.0, 550.0]) && boxes(&saved, 6).1 == [0.0, 0.0, 400.0, 600.0]);
        drop(d);
        let d = Desk::open(&saved);
        assert_eq!(cropped(&d), [0, 1, 4, 5, 6]);
        assert!(close_to(&size(&d, 0), &[280.0, 350.0]));
        // Asked about, nothing changed.
        assert!(close_to(&size(&d, 5), &[280.0, 350.0]));
        d.edit(Edit::Uncrop { pages: vec![1, 0] });
        assert_eq!(cropped(&d), [4, 5, 6]);
        d.edit(Edit::Uncrop { pages: all() });
        assert!(cropped(&d).is_empty());
        assert_eq!((size(&d, 0), size(&d, 1), size(&d, 4), size(&d, 5)), ([400.0, 600.0], [200.0, 300.0], [400.0, 600.0], [400.0, 600.0]));
        assert_eq!(words(&d, 4), "topleft topright lowleft lowright");
        // With nothing hidden there is nothing to do, and no step.
        assert!(matches!(d.edit(Edit::Uncrop { pages: all() })[..], [Resp::EditDone { .. }]));
        step(&d, true);
        assert_eq!(cropped(&d), [4, 5, 6]);
    }

    #[test]
    fn a_crop_that_hides_nothing_or_too_much_changes_nothing() {
        let file = testing::file("nothing.pdf", &[CORNERS, CORNERS], false, 0);
        let d = Desk::open(&file);
        let said = |frame| match &d.edit(Edit::Crop { page: 0, frame, pages: vec![0, 1, 1] })[..] {
            [Resp::Notice { text, error: false }, Resp::EditDone { .. }] => text.clone(),
            _ => panic!("something else was said"),
        };
        assert!(said([-5.0, 0.0, 400.0, 700.0]).starts_with("Nothing is outside the frame"));
        assert!(said([100.0, 100.0, 120.0, 500.0]).starts_with("2 pages stay"));
        assert!(said([f32::NAN, 100.0, 300.0, 500.0]).starts_with("2 pages stay") || size(&d, 0) == [400.0, 600.0]);
        assert!(said([500.0, 700.0, 900.0, 900.0]).starts_with("2 pages stay"));
        // An engine that says "fine" and did nothing is found out, and what was done is taken back.
        let id = d.id;
        let failed = pages::call(move |w| w.run_step(id, Step::Show(vec![(0, [10.0, 10.0, 200.0, 200.0]), (1, [-900.0, 0.0, 50.0, 50.0])])).is_err());
        assert!(failed.unwrap());
        assert_eq!((size(&d, 0), size(&d, 1)), ([400.0, 600.0], [400.0, 600.0]));
    }

    /// Nothing leads to, marks or copies what isn't seen.
    #[test]
    fn hidden_text_is_left_alone() {
        let page = |_| "/MediaBox[0 0 400 600]/Annots[<</Type/Annot/Subtype/Link/Rect[100 95 180 120]/A<</S/URI/URI(https://example.org)>>>>]".to_string();
        let file = testing::folder().join("hidden.pdf");
        std::fs::write(&file, testing::pdf_with(&[CORNERS, CORNERS], false, 0, &testing::With { page: &page, ..Default::default() })).unwrap();
        let d = Desk::open(&file);
        d.edit(Edit::Note { page: 0, at: [300.0, 520.0], text: "low".into() });
        let hits = |text: &str| {
            d.ask(Req::Search { id: d.id, query: text.into(), stamp: u64::MAX, case: false, whole: false });
            let all = d.until(|r| matches!(r, Resp::SearchDone { .. }));
            all.iter().filter_map(|r| if let Resp::Hits { page, hits, .. } = r { Some((*page, hits.len())) } else { None }).collect::<Vec<_>>()
        };
        assert_eq!(hits("low"), [(0, 2), (1, 2)]);
        assert_eq!(pages::text(d.id, 0).unwrap().links.len(), 1);
        // Only the left half of the first page, without its foot.
        d.edit(Edit::Crop { page: 0, frame: [0.0, 0.0, 220.0, 400.0], pages: vec![0] });
        assert_eq!(hits("low"), [(1, 2)]);
        assert_eq!(hits("top"), [(0, 1), (1, 2)]);
        assert_eq!(hits("topright"), [(1, 1)]);
        let t = pages::text(d.id, 0).unwrap();
        assert_eq!((t.links.len(), t.notes.len(), t.marks.len(), t.chars.len(), t.boxes.len()), (0, 0, 0, 7, 7));
        d.ask(Req::Copy { id: d.id, from: (0, 0), to: (1, 6) });
        assert!(matches!(d.until(|r| matches!(r, Resp::Copied(_))).last(), Some(Resp::Copied(t)) if t == "topleft\r\ntopleft"));
        // Marked from here to the next page: on this one only what is seen.
        d.edit(Edit::Markup { kind: Markup::Highlight, from: (0, 0), to: (1, 6), color: [1, 2, 3] });
        d.edit(Edit::Uncrop { pages: vec![0] });
        let t = pages::text(d.id, 0).unwrap();
        assert_eq!((t.links.len(), t.notes.len(), t.marks.len()), (1, 1, 2));
        let mark = t.marks[1];
        assert!(mark[2] < 220.0 && mark[3] < 200.0, "{mark:?}");
        assert_eq!(hits("low"), [(0, 2), (1, 2)]);
    }

    /// Between words that are left, the hidden ones leave a space or a line end.
    #[test]
    fn hidden_letters_leave_a_gap() {
        let said = |text: &str, wide: f32| {
            let of = page_of(text);
            let mut out = page_of("");
            let mut hidden = Hidden::default();
            of.chars.iter().zip(&of.boxes).for_each(|(c, b)| {
                let b = if c.is_whitespace() { [0.0; 4] } else { *b };
                hidden.next(&mut out, *c, b, [wide, 100.0]);
            });
            hidden.end(&mut out);
            assert_eq!(out.chars.len(), out.boxes.len());
            out.chars.iter().collect::<String>()
        };
        assert_eq!(said("one two", 1000.0), "one two");
        assert_eq!(said("one two", 32.0), "one");
        // Letters in the middle, by their place: 40 to 70 is outside.
        let mut out = page_of("");
        let mut hidden = Hidden::default();
        for (c, x) in [('a', 1.0), (' ', 0.0), ('x', 90.0), ('\r', 0.0), ('\n', 0.0), ('y', 90.0), ('\r', 0.0), ('\n', 0.0), ('b', 1.0), ('z', 90.0), (' ', 0.0), ('c', 1.0), ('z', 90.0), ('d', 1.0)] {
            let b = if c.is_whitespace() { [0.0; 4] } else { [x, 0.0, x + 9.0, 10.0] };
            hidden.next(&mut out, c, b, [50.0, 100.0]);
        }
        assert_eq!(out.chars.iter().collect::<String>(), "a \r\nb cd");
    }

    /// Crops between other changes, all undone and done again.
    #[test]
    fn crops_are_undone_among_other_changes() {
        let four = [Page::Text("one"), Page::Text("two"), Page::Text("three"), Page::Text("four")];
        let file = testing::file("mixed-crop.pdf", &four, false, 0);
        let other = testing::file("mixed-crop-other.pdf", &[Page::Text("new")], false, 0);
        let d = Desk::open(&file);
        let look = || (0..sheets(&d).len() as u32).map(|p| (words(&d, p), size(&d, p).map(|s| s.round() as i32))).collect::<Vec<_>>();
        let mut states = vec![look()];
        let edits = [
            Edit::Crop { page: 1, frame: [20.0, 50.0, 300.0, 300.0], pages: vec![0, 1] },
            Edit::Move { pages: vec![0], before: 4 },
            Edit::Rotate { pages: vec![0, 1], clockwise: true },
            Edit::Crop { page: 0, frame: [20.0, 30.0, 200.0, 250.0], pages: vec![0, 1, 2, 3] },
            Edit::Delete { pages: vec![0] },
            Edit::Uncrop { pages: vec![0, 1, 2] },
            Edit::Insert { path: other, at: 1 },
            Edit::Crop { page: 1, frame: [0.0, 0.0, 100.0, 300.0], pages: vec![1] },
            Edit::Blank { page: 1, after: false },
            Edit::Move { pages: vec![1], before: 0 },
            Edit::Blank { page: 3, after: true },
            Edit::Delete { pages: vec![0, 2] },
            Edit::Rotate { pages: vec![2], clockwise: false },
            Edit::Note { page: 2, at: [20.0, 20.0], text: "mine".into() },
        ];
        let count = edits.len();
        for edit in edits {
            assert!(failure(&d.edit(edit)).is_none());
            states.push(look());
            assert!(states.len() == count + 1 || states[states.len() - 1] != states[states.len() - 2]);
        }
        for _ in 0..2 {
            for k in (0..count).rev() {
                step(&d, true);
                assert_eq!(look(), states[k], "undo to {k}");
            }
            for k in 1..=count {
                step(&d, false);
                assert_eq!(look(), states[k], "redo to {k}");
            }
        }
        // Saved with all of it.
        let saved = save(&d, "mixed-crop-saved.pdf");
        drop(d);
        let d = Desk::open(&saved);
        let again = (0..sheets(&d).len() as u32).map(|p| (words(&d, p), size(&d, p).map(|s| s.round() as i32))).collect::<Vec<_>>();
        assert_eq!(again, states[count]);
        // No copy of the file for a crop.
        d.edit(Edit::Crop { page: 0, frame: [0.0, 0.0, 100.0, 100.0], pages: vec![0] });
        let id = d.id;
        assert_eq!(pages::call(move |w| w.docs[&id].undo.iter().map(Step::bytes).sum::<usize>()), Ok(0));
        // Taking pages out keeps what is hidden, and keeps it hidden.
        let to = testing::folder().join("mixed-crop-part.pdf");
        d.ask(Req::Extract { id: d.id, pages: vec![0], path: to.clone() });
        d.until(|r| matches!(r, Resp::JobDone));
        let (seen, all) = boxes(&to, 0);
        assert!(close_to(&[seen[2] - seen[0], seen[3] - seen[1]], &[100.0, 100.0]) && all[2] - all[0] > 300.0);
    }

    /// As large as the page beside it is seen, and light to undo.
    #[test]
    fn a_blank_page_is_like_the_one_beside_it() {
        let page = |k: usize| match k {
            0 => String::new(),
            1 => "/Rotate 90".into(),
            2 => "/CropBox[50 50 250 350]/Rotate 270".into(),
            _ => "/MediaBox[-10 -10 90 190]".into(),
        };
        let file = testing::folder().join("blank.pdf");
        // Every page of the file is turned and cropped, unless it says something else.
        let with = testing::With { page: &page, all_pages: "/MediaBox[0 0 400 600]/CropBox[0 100 400 600]/Rotate 180", ..Default::default() };
        std::fs::write(&file, testing::pdf_with(&[Page::Text("one"), Page::Text("two"), Page::Text("three"), Page::Text("four")], false, 0, &with)).unwrap();
        let d = Desk::open(&file);
        let look = || (0..sheets(&d).len() as u32).map(|p| (words(&d, p), size(&d, p))).collect::<Vec<_>>();
        let before = look();
        assert_eq!(before.iter().map(|b| b.1).collect::<Vec<_>>(), [[400.0, 500.0], [500.0, 400.0], [300.0, 200.0], [90.0, 90.0]]);
        for (p, (_, s)) in before.iter().enumerate() {
            for after in [false, true] {
                let said = d.edit(Edit::Blank { page: p as u32, after });
                assert!(matches!(&said[..], [Resp::Edited { moved: true, sizes, note, .. }, Resp::EditDone { .. }] if sizes.len() == 5 && *note == key("Blank page added.")));
                let mut now = look();
                assert_eq!(now.remove(p + after as usize), (String::new(), *s), "{p} {after}");
                assert_eq!(now, before);
                step(&d, true);
                assert_eq!(look(), before);
                step(&d, false);
                assert_eq!(look()[p + after as usize].1, *s);
                step(&d, true);
            }
        }
        let id = d.id;
        assert_eq!(pages::call(move |w| w.docs[&id].redo.iter().map(Step::bytes).sum::<usize>()), Ok(0));
        // One after the other, written on, saved and opened again.
        d.edit(Edit::Blank { page: 3, after: true });
        d.edit(Edit::Blank { page: 4, after: true });
        d.edit(Edit::Note { page: 5, at: [30.0, 30.0], text: "mine".into() });
        let now = look();
        assert_eq!((now.len(), now[5].1), (6, [90.0, 90.0]));
        assert!(cropped(&d).iter().all(|p| *p < 4));
        let saved = save(&d, "blank-saved.pdf");
        drop(d);
        let d = Desk::open(&saved);
        assert_eq!((0..6).map(|p| (words(&d, p), size(&d, p))).collect::<Vec<_>>(), now);
        assert_eq!(pages::text(d.id, 5).unwrap().notes.len(), 1);
    }

    /// Bookmarks and links lead to the same pages as before, and so after undo, redo and saving.
    #[test]
    fn links_and_bookmarks_follow_their_pages() {
        let page = |k: usize| {
            let to = if k == 0 { "/Annots[<</Type/Annot/Subtype/Link/Rect[10 10 90 40]/Dest[13 0 R/Fit]>>]" } else { "" };
            format!("/MediaBox[0 0 400 600]{to}")
        };
        // Four pages are the objects up to 18.
        let parts = ["<</Type/Outlines/First 20 0 R/Last 21 0 R/Count 2>>", "<</Title(Second)/Parent 19 0 R/Next 21 0 R/Dest[10 0 R/Fit]>>", "<</Title(Fourth)/Parent 19 0 R/Prev 20 0 R/Dest[16 0 R/Fit]>>"];
        let with = testing::With { page: &page, root: "/Outlines 19 0 R", parts: &parts, ..Default::default() };
        let file = testing::folder().join("led.pdf");
        std::fs::write(&file, testing::pdf_with(&[Page::Text("one"), Page::Text("two"), Page::Text("three"), Page::Text("four")], false, 0, &with)).unwrap();
        // What the link and the bookmarks lead to, by what is written there.
        let led = |d: &Desk| {
            let id = d.id;
            let outline = pages::call(move |w| outline_of(&w.docs[&id].doc)).unwrap();
            let mut to: Vec<_> = outline.iter().map(|o| words(d, o.page.unwrap())).collect();
            let all = sheets(d);
            let from = all.iter().position(|s| s.0 == "one").unwrap() as u32;
            let Link::Page(p) = pages::text(id, from).unwrap().links[0].1 else { panic!("another link") };
            to.push(words(d, p));
            to
        };
        let d = Desk::open(&file);
        let right = ["two", "four", "three"];
        assert_eq!(led(&d), right);
        d.edit(Edit::Blank { page: 0, after: false });
        assert_eq!((led(&d), sheets(&d).len()), (right.map(String::from).to_vec(), 5));
        d.edit(Edit::Blank { page: 2, after: true });
        d.edit(Edit::Crop { page: 4, frame: [5.0, 5.0, 395.0, 595.0], pages: vec![0, 1, 2, 3, 4, 5] });
        assert_eq!(led(&d), right);
        step(&d, true);
        step(&d, true);
        assert_eq!(led(&d), right);
        step(&d, false);
        assert_eq!(led(&d), right);
        let saved = save(&d, "led-saved.pdf");
        drop(d);
        assert_eq!(led(&Desk::open(&saved)), right);
    }

    /// Someone turned or cropped the page while the frame was sent: it still means the same part.
    #[test]
    fn a_frame_drawn_before_a_change_means_the_same_part() {
        let file = testing::file("late-frame.pdf", &[Page::Text("one"), CORNERS], false, 0);
        let d = Desk::open(&file);
        d.edit(Edit::Rotate { pages: vec![1], clockwise: true });
        d.edit(Edit::Move { pages: vec![1], before: 0 });
        d.ask(Req::Edit { id: d.id, edit: Edit::Crop { page: 1, frame: [80.0, 60.0, 220.0, 140.0], pages: vec![1] }, seen: 0 });
        d.until(|r| matches!(r, Resp::EditDone { .. }));
        assert_eq!(words(&d, 0), "topleft");
        assert!(close_to(&size(&d, 0), &[80.0, 140.0]));
        assert_eq!(cropped(&d), [0]);
    }

    /// The window asks which pages have hidden edges, and hears of them a few at a time.
    #[test]
    fn hidden_edges_are_found_in_a_long_file() {
        let file = testing::file("long.pdf", &[Page::Text("x"); 30], false, 0);
        let d = Desk::open(&file);
        d.edit(Edit::Crop { page: 0, frame: [0.0, 0.0, 200.0, 200.0], pages: vec![3, 17, 29] });
        d.ask(Req::Cropped { id: d.id, pages: (0..40).collect() });
        let mut found = Vec::new();
        while found.len() < 3 {
            let all = d.until(|r| matches!(r, Resp::Cropped { epoch: 1, .. }));
            found.extend(all.into_iter().filter_map(|r| if let Resp::Cropped { pages, .. } = r { Some(pages) } else { None }).flatten());
        }
        assert_eq!(found, [3, 17, 29]);
        // For a file that was closed meanwhile, nothing.
        d.ask(Req::Cropped { id: d.id + 1000, pages: vec![0] });
        assert!(step(&d, true).iter().all(|r| !matches!(r, Resp::Cropped { .. })));
    }

    #[test]
    fn a_signed_pdf_is_saved_over_only_when_asked() {
        let file = testing::file("signed.pdf", &[Page::Text("agreed")], true, 0);
        let before = std::fs::read(&file).unwrap();
        let d = Desk::open(&file);
        let save = |path: &Path, over| {
            d.ask(Req::Save { id: d.id, path: path.into(), over });
            d.until(|r| matches!(r, Resp::JobDone)).swap_remove(0)
        };
        d.edit(Edit::Note { page: 0, at: [10.0, 10.0], text: "mine".into() });
        assert!(matches!(save(&file, false), Resp::Signed { .. }));
        assert_eq!(std::fs::read(&file).unwrap(), before);
        // Another file isn't the signed one, and is asked about no more than an unsigned one.
        let copy = testing::folder().join("signed-copy.pdf");
        assert!(matches!(save(&copy, false), Resp::Saved { .. }));
        assert!(matches!(save(&copy, false), Resp::Saved { .. }));
        assert_eq!(std::fs::read(&file).unwrap(), before);

        drop(d);
        let d = Desk::open(&file);
        d.ask(Req::Save { id: d.id, path: file.clone(), over: true });
        assert!(d.until(|r| matches!(r, Resp::JobDone)).iter().any(|r| matches!(r, Resp::Saved { .. })));
    }

    /// Row 34 of known-faults.md: another program saved over it.
    #[test]
    fn a_file_changed_meanwhile_isn_t_written_over() {
        let file = testing::file("meanwhile.pdf", &[Page::Text("old")], false, 0);
        let d = Desk::open(&file);
        d.edit(Edit::Rotate { pages: vec![0], clockwise: true });
        let theirs = testing::pdf(&[Page::Text("theirs")], false, 100);
        std::fs::write(&file, &theirs).unwrap();
        d.ask(Req::Save { id: d.id, path: file.clone(), over: false });
        let all = d.until(|r| matches!(r, Resp::JobDone));
        assert!(failure(&all).is_some_and(|e| e.contains("Another program changed this file")));
        assert_eq!(std::fs::read(&file).unwrap(), theirs);
    }

    /// Row 71: a big PDF is read from the disk as needed, so it has to be there and be the same.
    #[test]
    fn a_big_file_that_changed_makes_no_copy_with_holes() {
        let pages = [Page::Text("one"), Page::Text("two"), Page::Text("three")];
        let file = testing::file("big.pdf", &pages, false, IN_MEMORY as usize + 1);
        let d = Desk::open(&file);
        d.edit(Edit::Note { page: 0, at: [10.0, 10.0], text: "mine".into() });
        let to = testing::folder().join("big-part.pdf");
        let extract = || {
            d.ask(Req::Extract { id: d.id, pages: vec![0], path: to.clone() });
            failure(&d.until(|r| matches!(r, Resp::JobDone))).map(str::to_string)
        };
        assert_eq!(extract(), None);
        std::fs::write(&to, b"before").unwrap();
        // Cut short, as when the drive is pulled out while it is read.
        std::fs::File::options().write(true).open(&file).unwrap().set_len(1 << 20).unwrap();
        let holes = |e: Option<&str>| e.is_some_and(|e| e.contains("would have holes"));
        assert!(holes(extract().as_deref()));
        assert_eq!(std::fs::read(&to).unwrap(), b"before");
        d.ask(Req::Save { id: d.id, path: to.clone(), over: false });
        assert!(holes(failure(&d.until(|r| matches!(r, Resp::JobDone)))));
        assert_eq!(std::fs::read(&to).unwrap(), b"before");
        // Edits that keep the whole file for their undo.
        for edit in [Edit::Delete { pages: vec![1] }, Edit::RemoveAnnot { page: 0, at: [15.0, 15.0] }] {
            assert!(holes(failure(&d.edit(edit))));
        }
        assert!(pages::extract(d.id, vec![0]).is_err_and(|e| e.contains("would have holes")));
        assert!(pages::bytes(d.id).is_err_and(|e| e.contains("would have holes")));
        d.ask(Req::Close { id: d.id });
    }

    /// A page with these letters, each in a box of its own on one line.
    pub fn page_of(text: &str) -> PageText {
        let chars: Vec<char> = text.chars().collect();
        let boxes = (0..chars.len()).map(|k| [k as f32 * 10.0, 0.0, k as f32 * 10.0 + 9.0, 10.0]).collect();
        PageText { chars, boxes, marks: Vec::new(), notes: Vec::new(), links: Vec::new(), ocr: false, ocr_checked: true, m: [0.0, 0.0, 1.0, 0.0, 0.0, 1.0] }
    }

    #[test]
    fn find_ignores_line_ends() {
        let hits = |text: &str, query: &str, whole: bool| {
            let query = normalise(query.chars(), false).into_iter().map(|c| c.0).collect();
            find(&page_of(text), &SearchJob { id: 0, query, stamp: 0, next: 0, case: false, whole, waiting: false }).len()
        };
        assert_eq!(hits("日本\r\n語の本", "日本語", false), 1);
        assert_eq!(hits("これは、\r\n本です", "は、本", false), 1);
        for sign in ['\u{2}', '\u{ad}', '\u{fffe}', '\u{ffff}'] {
            assert_eq!(hits(&format!("an Exam{sign}\r\nple of it"), "example", true), 1, "{sign:?}");
            assert_eq!(hits(&format!("an exam{sign}ple of it"), "example", true), 1, "{sign:?}");
        }
        // Between other words a line end is a space, as before, and a space in Japanese text stays one.
        assert_eq!(hits("one\r\ntwo", "one two", true), 1);
        assert_eq!(hits("one\r\ntwo", "onetwo", false), 0);
        assert_eq!(hits("日本 語", "日本語", false), 0);
        assert_eq!(hits("日本\r\nabc", "日本 abc", false), 1);
    }

    /// Somebody who redacts relies on it: letters with wide gaps are the word too, and words beside each other aren't.
    #[test]
    fn find_knows_words_with_wide_gaps() {
        // Letters 10 high and 6 wide. `_` moves on by 1.4, a space by 2.6, as in most fonts. PDFium says a space for both.
        let page = |text: &str| {
            let (mut x, mut chars, mut boxes) = (0.0, Vec::new(), Vec::new());
            for c in text.chars() {
                let wide = match c { '_' => 1.4, ' ' => 2.6, _ => 6.0 };
                if !matches!((c, chars.last()), ('_' | ' ', Some(' '))) {
                    chars.push(if c == '_' { ' ' } else { c });
                    boxes.push(if c == '\r' || c == '\n' { [0.0; 4] } else { [x, 0.0, x + wide, 10.0] });
                }
                x += wide;
            }
            PageText { chars, boxes, ..page_of("") }
        };
        let hits = |text: &str, query: &str, whole: bool| {
            let query = normalise(query.chars(), false).into_iter().map(|c| c.0).collect();
            find(&page(text), &SearchJob { id: 0, query, stamp: 0, next: 0, case: false, whole, waiting: false }).iter().map(|f| f.matched.clone()).collect::<Vec<_>>()
        };
        let wide = "k_e_e_p_ _G_e_h_e_i_m_ _n_o_w";
        assert_eq!(hits(wide, "geheim", false), ["G e h e i m"]);
        assert_eq!(hits(wide, "geheim", true), ["G e h e i m"]);
        assert_eq!(hits(wide, "Geheim now", true), ["G e h e i m n o w"]);
        assert_eq!(hits(wide, "eheim", false).len(), 1);
        assert_eq!(hits(wide, "eheim", true).len(), 0);
        // Not over the gap between two words.
        assert_eq!(hits(wide, "pgeheim", false).len(), 0);
        // Set with real spaces, a wide word among others, beside the same word as usual, and names of two letters.
        assert_eq!(hits("a G e h e i m b", "geheim", false).len(), 1);
        assert_eq!(hits("the G_e_h_e_i_m of geheim", "geheim", true), ["G e h e i m", "geheim"]);
        assert_eq!(hits("は 田 中 です", "田中", false).len(), 1);
        // Words beside each other stay words.
        for (text, query) in [("an other", "another"), ("ab c de", "bcd"), ("ab cd", "bc"), ("I am here", "iam"), ("go to a town", "toat"), ("日本 語", "日本語"), ("a\r\nb\r\nc", "abc")] {
            assert_eq!(hits(text, query, false).len(), 0, "{text}");
        }
    }

    pub static EXTRACTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Every page is read once, however often it is searched, until the pages change.
    #[test]
    fn find_reads_each_page_once() {
        let words: Vec<String> = (0..100).map(|k| format!("Page number{k}")).collect();
        let mut pages: Vec<_> = words.iter().map(|w| Page::Text(w)).collect();
        pages[50] = Page::Scan(64);
        let file = testing::file("find.pdf", &pages, false, 0);
        let d = Desk::open(&file);
        d.turn.2.ocr.store(true, Ordering::Relaxed);
        let result = Some((vec!['O', 'l', 'd'], vec![[0.0, 0.0, 5.0, 5.0]; 3]));
        d.ask(Req::Ocr { id: d.id, page: 50, epoch: 0, kind: Kind::Windows, stand_in: false, result });
        // The pages with a hit, and how many were read for it.
        let search = |text: &str, case| {
            let before = EXTRACTED.load(Ordering::Relaxed);
            d.ask(Req::Search { id: d.id, query: text.into(), stamp: u64::MAX, case, whole: false });
            let all = d.until(|r| matches!(r, Resp::SearchDone { .. }));
            let hits: Vec<u32> = all.iter().filter_map(|r| if let Resp::Hits { page, .. } = r { Some(*page) } else { None }).collect();
            (hits, EXTRACTED.load(Ordering::Relaxed) - before)
        };
        assert_eq!(search("nowhere", false), (vec![], 100));
        assert_eq!(search("not there", false), (vec![], 0));
        assert_eq!(search("NUMBER42", false).0, [42]);
        assert_eq!(search("NUMBER42", true), (vec![], 0));
        assert_eq!(search("old", false).0, [50]);
        // Marks change no letters. Moved pages do.
        d.edit(Edit::Note { page: 3, at: [10.0, 10.0], text: "mine".into() });
        assert_eq!(search("not there", false), (vec![], 0));
        d.edit(Edit::Delete { pages: vec![0] });
        d.turn.2.ocr.store(false, Ordering::Relaxed);
        assert_eq!(search("number42", false).0, [41]);
        // Another engine may read other letters.
        d.ask(Req::OcrEngine(Kind::Neural(0)));
        d.ask(Req::OcrEngine(Kind::Windows));
        assert_eq!(search("not there", false), (vec![], 99));
    }

    /// Also on a page that was read before, which is only opened again if it can have the word.
    #[test]
    fn find_knows_wide_words_the_second_time_too() {
        let d = Desk::open(&testing::file("wide.pdf", &[Page::Text("Okapi"), Page::Text("Big Z e b r a here")], false, 0));
        for _ in 0..2 {
            d.ask(Req::Search { id: d.id, query: "Zebra".into(), stamp: u64::MAX, case: false, whole: false });
            let all = d.until(|r| matches!(r, Resp::SearchDone { .. }));
            assert_eq!(all.iter().filter_map(|r| if let Resp::Hits { page, hits, .. } = r { Some((*page, hits.len())) } else { None }).collect::<Vec<_>>(), [(1, 1)]);
        }
    }

    /// Pages of text all stay open, and only the last few scans.
    #[test]
    fn few_scans_stay_open() {
        let mut kinds = vec![Page::Text("words"); 12];
        kinds.extend([Page::Scan(1500); 12]);
        let file = testing::file("mixed.pdf", &kinds, false, 0);
        let d = Desk::open(&file);
        let open = || {
            let id = d.id;
            let mut all: Vec<u32> = pages::call(move |w| w.pages.iter().filter(|(k, _)| k.0 == id).map(|(k, _)| k.1).collect()).unwrap();
            all.sort();
            all
        };
        for page in 0..24 {
            d.ask(Req::Tile { id: d.id, page, scale: 0.2, tx: 0, ty: 0, stamp: u64::MAX });
            d.until(|r| matches!(r, Resp::Tile { .. }));
        }
        assert_eq!(open(), (0..12).chain(24 - SCAN_CACHE as u32..24).collect::<Vec<_>>());
        // A search leaves them open, and none of its own.
        d.ask(Req::Search { id: d.id, query: "words".into(), stamp: u64::MAX, case: false, whole: false });
        d.until(|r| matches!(r, Resp::SearchDone { .. }));
        assert_eq!(open().len(), 12 + SCAN_CACHE - 1);
    }

    #[test]
    fn copied_words_are_whole() {
        let chars = |t: &str| t.chars().collect::<Vec<_>>();
        assert_eq!(copied(&chars("an exam\u{2}\r\nple\r\nof it")), "an example\r\nof it");
        assert_eq!(copied(&chars("exam\u{fffe}ple")), "example");
        assert!(!copied(&chars("a\u{2}\u{ffff}\r\nb\u{2}")).contains(|c: char| c.is_control() && c != '\r' && c != '\n'));
    }

    #[test]
    fn a_highlight_waits_for_scans_to_be_read() {
        let file = testing::file("scans.pdf", &[Page::Text("read"), Page::Scan(64), Page::Scan(64)], false, 0);
        let d = Desk::open(&file);
        d.turn.2.ocr.store(true, Ordering::Relaxed);
        let mark = || d.edit(Edit::Markup { kind: Markup::Highlight, from: (0, 0), to: (2, u32::MAX), color: [1, 2, 3] });
        // As the OCR thread says it. The first page is read already.
        let read = |page| {
            let result = Some((vec!['o', 'l', 'd'], vec![[0.0, 0.0, 5.0, 5.0]; 3]));
            d.ask(Req::Ocr { id: d.id, page, epoch: 0, kind: Kind::Windows, stand_in: false, result });
        };
        read(1);
        let all = mark();
        assert!(failure(&all).is_some_and(|e| e.contains("1 of these pages is still being read")));
        assert!(!all.iter().any(|r| matches!(r, Resp::Edited { .. })));
        read(2);
        assert!(matches!(&mark()[..], [Resp::Edited { pages: Some(p), .. }, Resp::EditDone { .. }] if *p == [0, 1, 2]));
    }

    /// The text of a scan is kept for the file it was read from, not for the one another program put there.
    #[test]
    fn a_changed_file_gets_no_kept_text() {
        let file = testing::file("scan.pdf", &[Page::Scan(64)], false, 0);
        let kept = |path: &Path| ocr::cache_load(&ocr::file_key(path).unwrap(), Kind::Windows).len();
        let read = |d: &Desk| {
            // As the OCR thread says it.
            let result = Some((vec!['o', 'l', 'd'], vec![[0.0, 0.0, 5.0, 5.0]; 3]));
            d.ask(Req::Ocr { id: d.id, page: 0, epoch: 0, kind: Kind::Windows, stand_in: false, result });
            d.ask(Req::Copy { id: d.id, from: (0, 0), to: (0, 2) });
            d.until(|r| matches!(r, Resp::Copied(_)));
        };
        let d = Desk::open(&file);
        std::fs::write(&file, testing::pdf(&[Page::Scan(80)], false, 0)).unwrap();
        read(&d);
        assert_eq!(kept(&file), 0);
        drop(d);
        let d = Desk::open(&file);
        read(&d);
        assert_eq!(kept(&file), 1);
    }

    /// Windows' engine reads for a chosen one that has lost its files. Once that is there again it reads the page anew.
    #[test]
    fn what_a_stand_in_read_does_not_stay() {
        let file = testing::file("stand-in.pdf", &[Page::Scan(64)], false, 0);
        let kind = Kind::from_key("korean").unwrap();
        let kept = || ocr::cache_load(&ocr::file_key(&file).unwrap(), kind).len();
        let d = Desk::open(&file);
        d.turn.2.ocr.store(true, Ordering::Relaxed);
        d.ask(Req::OcrEngine(kind));
        let read = |text: &str, stand_in| {
            let result = Some((text.chars().collect(), vec![[0.0, 0.0, 5.0, 5.0]; text.len()]));
            d.ask(Req::Ocr { id: d.id, page: 0, epoch: 0, kind, stand_in, result });
        };
        let copied = || {
            d.ask(Req::Copy { id: d.id, from: (0, 0), to: (0, 2) });
            d.until(|r| matches!(r, Resp::Copied(_))).into_iter().find_map(|r| if let Resp::Copied(t) = r { Some(t) } else { None }).unwrap()
        };
        read("old", true);
        let first = (copied(), kept());
        d.ask(Req::OcrEngine(kind));
        read("new", false);
        let then = (copied(), kept());
        // (The other tests want it as it was, also if this one fails.)
        d.ask(Req::OcrEngine(Kind::Windows));
        d.turn.2.ocr.store(false, Ordering::Relaxed);
        assert_eq!((first, then), (("old".into(), 0), ("new".into(), 1)));
    }

    #[test]
    fn every_job_is_answered_once() {
        let file = testing::file("jobs.pdf", &[Page::Text("one"), Page::Text("two")], false, 0);
        let d = Desk::open(&file);
        let to = |name: &str| testing::folder().join(name);
        d.ask(Req::Save { id: d.id, path: to("jobs-copy.pdf"), over: false });
        d.ask(Req::Save { id: d.id, path: to("no-such-folder").join("copy.pdf"), over: false });
        d.ask(Req::Extract { id: d.id, pages: vec![1], path: to("jobs-pages.pdf") });
        d.ask(Req::Print { id: d.id + 1000, job: crate::print::Job::File { printer: "none".into(), output: to("none"), pages: 1 } });
        d.ask(Req::Copy { id: d.id, from: (0, 0), to: (0, 2) });
        let all = d.until(|r| matches!(r, Resp::Copied(_)));
        assert_eq!(all.iter().filter(|r| matches!(r, Resp::JobDone)).count(), 4);
        assert!(all.iter().any(|r| matches!(r, Resp::Copied(t) if t == "one")));
        assert_eq!(std::fs::read(to("jobs-pages.pdf")).unwrap()[..5], *b"%PDF-");
    }

    /// The page as it is drawn: a photograph and a drawing on it, in a form as well.
    #[test]
    fn a_pdf_keeps_its_photographs() {
        let hex = |f: &dyn Fn(usize, usize) -> u8| (0..64 * 64).map(|i| format!("{:02x}", f(i % 64, i / 64))).collect::<String>();
        let picture = |at: &str, f: &dyn Fn(usize, usize) -> u8| format!("q {at} cm BI /W 64 /H 64 /CS /G /BPC 8 /F /AHx ID {}> EI Q ", hex(f));
        let photo = |x: usize, y: usize| night::tests::hills(x * 6, y * 6);
        let drawing = |x: usize, y: usize| if x % 16 < 2 || y % 16 < 2 { 0 } else { 255 };
        // From the top: 100 to 300 the photograph, 350 to 550 the drawing.
        let both = picture("200 0 0 200 100 300", &photo) + &picture("200 0 0 200 100 50", &drawing);
        let file = testing::file("night.pdf", &[Page::Raw(&both), Page::Form(&both), Page::Text("Words")], false, 0);
        let _worker = Desk::open(&file);
        let id = pages::open(&file, None).unwrap().0;
        let draw = |page: u32, night: bool| image::load_from_memory(&pages::picture(id, page, 1.0, None, night).unwrap()).unwrap().to_luma8();
        for (page, k, right) in [(0, 1.0, 0.0), (1, 0.5, 50.0)] {
            let (day, night) = (draw(page, false), draw(page, true));
            // In the form it is half as large, and its lower left corner stays.
            let at = |x: f32, y: f32| ((x * k + right) as u32, (600.0 - (600.0 - y) * k) as u32);
            for (x, y) in [(110.0, 110.0), (200.0, 200.0), (290.0, 290.0)].map(|(x, y)| at(x, y)) {
                assert!(day[(x, y)].0[0].abs_diff(night[(x, y)].0[0]) < 6, "page {page}, {x} {y}: {:?} {:?}", day[(x, y)], night[(x, y)]);
            }
            let ((x, y), (px, py)) = (at(125.0, 375.0), at(50.0, 50.0));
            assert!(day[(x, y)].0[0] > 240 && night[(x, y)].0[0] < 40, "page {page}: {:?}", night[(x, y)]);
            assert!(night[(px, py)].0[0] < 40);
        }
        // A part of it is the same.
        let part = image::load_from_memory(&pages::picture(id, 0, 1.0, Some([90, 90, 60, 60]), true).unwrap()).unwrap().to_luma8();
        let (day, night) = (draw(0, false), draw(0, true));
        assert!(part[(5, 5)].0[0] < 40 && part[(40, 40)].0[0].abs_diff(day[(130, 130)].0[0]) < 8 && part[(40, 40)].0[0].abs_diff(night[(130, 130)].0[0]) < 8);
        pages::close(id);
    }
}
