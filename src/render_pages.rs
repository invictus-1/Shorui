//! PDFs on the bookshelf, where a page in a browser engine shows them (src/books/pdf.rs). The same
//! worker does it, because PDFium can only be used by one thread. Whoever calls here waits.

use std::time::Duration;

use super::*;

/// Something to do on the worker's thread.
pub struct Call(Box<dyn FnOnce(&mut Worker) + Send>);

impl Call {
    pub(super) fn run(self, w: &mut Worker) {
        // One damaged file doesn't stop the worker. `out` is put back by `apart`.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.0)(w)));
    }
}

const GONE: &str = if cfg!(windows) { key("The PDF engine isn't running.") } else { key("PDFs can't be opened on this device. They need Android 6 or newer.") };
const CLOSED: &str = key("This PDF isn't open any more.");
const EMPTY: &str = key("This PDF has no pages.");
/// Dots of one picture, whatever is asked for.
const MOST_DOTS: f32 = 24e6;

pub(super) fn call<T: Send + 'static>(f: impl FnOnce(&mut Worker) -> T + Send + 'static) -> Result<T, String> {
    let (tx, rx) = unbounded();
    let go = Call(Box::new(move |w| {
        let _ = tx.send(f(w));
    }));
    WORKER.get().and_then(|w| w.send(Req::Call(go)).ok()).ok_or(tr(GONE))?;
    rx.recv_timeout(Duration::from_secs(120)).map_err(|e| if e.is_timeout() { tr("This PDF takes too long.") } else { tr(GONE) }.to_string())
}

/// The window has documents of its own, with small numbers.
static NEXT: AtomicU64 = AtomicU64::new(1 << 48);

/// What the pages are like now.
pub struct Sheets {
    pub sizes: Vec<[f32; 2]>,
    pub outline: Vec<OutlineItem>,
}

/// After a change. `sheets`: the pages themselves are others now. Otherwise only those in `pages`
/// look different.
pub struct Changes {
    /// Which state of the pages this is. A later edit says for which one it was meant.
    pub seen: u64,
    pub sheets: Option<Sheets>,
    pub pages: Vec<u32>,
    pub note: &'static str,
    pub undo: bool,
    pub redo: bool,
}

impl Worker {
    /// Does something the window would hear of, and hears it instead.
    fn apart(&mut self, f: impl FnOnce(&mut Self)) -> Vec<Resp> {
        let (tx, rx) = unbounded();
        let out = std::mem::replace(&mut self.out, tx);
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.out = out;
        if let Err(e) = done {
            std::panic::resume_unwind(e);
        }
        rx.try_iter().collect()
    }
}

/// `Err("password")` if it needs one, or another one.
pub fn open(path: &Path, password: Option<String>) -> Result<(DocId, Sheets), String> {
    let source = read_source(path).map_err(|e| {
        let error = explain_io(&e);
        note_unopened(&PdfiumError::IoError(e));
        error
    })?;
    let (id, path) = (NEXT.fetch_add(1, Ordering::Relaxed), path.to_path_buf());
    let said = call(move |w| {
        w.apart(|w| {
            w.opening.insert(id);
            w.control(Req::Loaded { id, path, password, source: Ok(source) });
        })
    })?;
    for r in said {
        match r {
            Resp::Opened { sizes, .. } if sizes.is_empty() => {
                close(id);
                return Err(tr(EMPTY).into());
            }
            Resp::Opened { sizes, outline, .. } => return Ok((id, Sheets { sizes, outline })),
            Resp::OpenFailed { needs_password: true, .. } => return Err("password".into()),
            Resp::OpenFailed { error, .. } => return Err(error),
            _ => {}
        }
    }
    Err(tr(GONE).into())
}

/// A page as grey dots, for tests that make a scan of it.
#[cfg(all(test, windows))]
pub fn grey(id: DocId, page: u32, scale: f32) -> Option<(usize, usize, Vec<u8>)> {
    call(move |w| {
        let p = w.page(id, page)?;
        let (pw, ph) = ((p.width().value * scale).round() as i32, (p.height().value * scale).round() as i32);
        let i = render(p, pw, ph, 0, 0, pw, ph, None)?;
        Some((pw as usize, ph as usize, i.pixels.iter().map(|c| c.g()).collect()))
    })
    .ok()?
}

pub fn close(id: DocId) {
    if let Some(w) = WORKER.get() {
        let _ = w.send(Req::Close { id });
    }
}

fn jpeg(i: &ColorImage) -> Option<Vec<u8>> {
    let rgb: Vec<u8> = i.pixels.iter().flat_map(|p| { let [r, g, b, _] = p.to_array(); [r, g, b] }).collect();
    let mut out = Vec::new();
    let pic = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88);
    image::ImageEncoder::write_image(pic, &rgb, i.size[0] as u32, i.size[1] as u32, image::ExtendedColorType::Rgb8).ok()?;
    Some(out)
}

/// How many pages a file has, and the first one as a JPEG. Nothing of either if it has a password.
pub fn look(path: &Path) -> Result<(u32, Option<Vec<u8>>), String> {
    const WIDE: i32 = 480;
    let file = crate::books::files::open(path).map_err(|e| explain_io(&e))?;
    let (pages, first) = call(move |w| {
        let doc = match w.pdfium.load_pdf_from_reader(file, None) {
            Ok(d) => d,
            Err(PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)) => return Ok((0, None)),
            Err(e) => return Err(explain(&e)),
        };
        let first = doc.pages().get(0).map_err(|_| tr(EMPTY))?;
        let high = (first.height().value * WIDE as f32 / first.width().value.max(1.0)).round().clamp(1.0, WIDE as f32 * 2.0) as i32;
        Ok((doc.pages().len() as u32, render(&first, WIDE, high, 0, 0, WIDE, high, None)))
    })??;
    Ok((pages, first.as_ref().and_then(jpeg)))
}

/// A part of a page as a JPEG: `scale` dots per point, and x, y, width and height in dots. Without
/// a part, all of it.
pub fn picture(id: DocId, page: u32, scale: f32, part: Option<[u32; 4]>, night: bool) -> Option<Vec<u8>> {
    let scale = if scale.is_finite() { scale.clamp(0.02, 40.0) } else { 1.0 };
    let image = call(move |w| {
        let photos = w.photos_at(id, page, night);
        let page = w.page(id, page)?;
        let (wide, high) = (page.width().value.max(1.0), page.height().value.max(1.0));
        // A part can be of a very large page, but isn't large itself.
        let scale = if part.is_none() { scale.min((MOST_DOTS / (wide * high)).sqrt()) } else { scale.min(60_000.0 / wide.max(high)) };
        let (pw, ph) = ((wide * scale).round().max(1.0) as i32, (high * scale).round().max(1.0) as i32);
        let [x, y, w, h] = part.map_or([0, 0, pw, ph], |p| p.map(|n| n.min(60_000) as i32));
        let (w, h) = (w.min(pw - x), h.min(ph - y));
        if w < 1 || h < 1 || w as f32 * h as f32 > MOST_DOTS + 1e6 {
            return None;
        }
        render(page, pw, ph, x, y, w, h, photos.as_ref().map(|p| &p[..]))
    });
    jpeg(&image.ok()??)
}

/// Scanned pages may have no text at first: Windows reads them meanwhile.
pub fn text(id: DocId, page: u32) -> Option<Arc<PageText>> {
    call(move |w| w.text(id, page)).ok()?
}

/// Looks for something from page `next` on, for a moment. Also gives the page to go on from.
pub fn find_from(id: DocId, query: &str, case: bool, whole: bool, next: u32) -> Result<(Vec<(u32, Found)>, Option<u32>), String> {
    let query: Vec<char> = normalise(query.trim().chars(), case).into_iter().map(|c| c.0).collect();
    if query.is_empty() {
        return Ok((Vec::new(), None));
    }
    call(move |w| {
        let start = std::time::Instant::now();
        let pages = w.docs.get(&id).map(|d| d.doc.pages().len() as u32).ok_or(tr(CLOSED))?;
        let mut job = SearchJob { id, query, stamp: 0, next, case, whole, waiting: false };
        let mut out = Vec::new();
        while job.next < pages && start.elapsed() < Duration::from_millis(120) && out.len() < 200 {
            if !w.lacks(&job)
                && let Some(t) = w.searched(&job, |w| w.text(id, job.next))
            {
                out.extend(find(&t, &job).into_iter().map(|f| (job.next, f)));
            }
            job.next += 1;
        }
        Ok((out, (job.next < pages).then_some(job.next)))
    })?
}

/// What was changed, if anything, and what there is to say besides the note.
type Outcome = Result<(Option<Changes>, Option<String>), String>;

fn outcome(all: Vec<Resp>) -> Outcome {
    let (mut out, mut said, mut bad) = (None, None, None);
    for r in all {
        match r {
            Resp::Edited { epoch, sizes, outline, pages, note, can_undo, can_redo, .. } => {
                let sheets = pages.is_none().then_some(Sheets { sizes, outline });
                out = Some(Changes { seen: epoch, sheets, pages: pages.unwrap_or_default(), note, undo: can_undo, redo: can_redo });
            }
            Resp::EditFailed { error } | Resp::Notice { text: error, error: true } => bad = Some(error),
            Resp::Notice { text, .. } => said = Some(text),
            _ => {}
        }
    }
    bad.map_or(Ok((out, said)), Err)
}

/// `seen`: the state of the pages it was made for ([`Changes::seen`], 0 at first). `None`: as they are now.
pub fn edit(id: DocId, edit: Edit, seen: Option<u64>) -> Outcome {
    let seen = seen.unwrap_or(NOW);
    outcome(call(move |w| {
        // None of these pages exist, or not any more. The rest of the edits say so by themselves.
        let pages = match &edit {
            Edit::Crop { pages, .. } | Edit::Uncrop { pages } => Some(pages.clone()),
            _ => None,
        };
        if pages.is_some_and(|p| w.still(id, seen, p).is_empty()) {
            return vec![Resp::EditFailed { error: tr(NOT_THERE).into() }];
        }
        w.apart(|w| w.edit(id, edit, seen))
    })?)
}

pub fn history(id: DocId, undo: bool) -> Outcome {
    outcome(call(move |w| w.apart(|w| w.history(id, undo)))?)
}

/// Which of these pages have hidden edges. Each has to be read for it, so a long PDF is asked about in parts.
pub fn cropped(id: DocId, pages: Vec<u32>) -> Result<Vec<u32>, String> {
    call(move |w| w.cropped(id, &pages))
}

/// The whole PDF as it is now. The second one says whether anyone can open it: a copy of one with
/// a password may have lost it.
pub fn bytes(id: DocId) -> Result<(Vec<u8>, bool), String> {
    call(move |w| {
        let b = w.snapshot(id).map_err(|e| explain(&e))?;
        let open = w.docs.get(&id).is_some_and(|d| d.password.is_none()) || w.pdfium.load_pdf_from_byte_slice(&b, None).is_ok();
        Ok((b, open))
    })?
}

pub fn has_password(id: DocId) -> bool {
    call(move |w| w.docs.get(&id).is_some_and(|d| d.password.is_some())).unwrap_or(false)
}

/// Some of its pages as a new PDF.
pub fn extract(id: DocId, mut pages: Vec<u32>) -> Result<Vec<u8>, String> {
    pages.sort_unstable();
    pages.dedup();
    call(move |w| {
        let d = w.docs.get(&id).ok_or(tr(CLOSED))?;
        d.whole().map_err(|e| fill("Can't extract. {why}", &[("why", &explain(&e))]))?;
        let list = pages.iter().map(|p| (p + 1).to_string()).collect::<Vec<_>>().join(",");
        let make = || {
            let mut new = w.pdfium.create_new_pdf()?;
            new.pages_mut().copy_pages_from_document(&d.doc, &list, 0)?;
            new.save_to_bytes()
        };
        make().map_err(|e| fill("Can't extract. {why}", &[("why", &explain(&e))]))
    })?
}
