//! A copy of a PDF whose scanned pages can be searched: the recognised letters lie over the picture, invisible, where
//! they were read. Any reader can then find and copy them.
//!
//! The worker does it in small turns, after everything someone is waiting to see. Pages are read on the OCR thread.
//! The open document is never touched: the letters go into a second one, made from its bytes.

use super::*;
use crate::{columns, settings};

/// How far a copy has come.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    /// Looking at this page, the first is 0, and reading it if it is a scan.
    Reading(u32),
    Writing,
}

/// Pages that get their letters in one turn.
const TURN: usize = 4;
/// How letters are drawn that nobody sees, as PDF numbers it.
const UNSEEN: c_int = 3;
/// Font units to the em. Letters are as wide as the next one is away, in steps of `STEP`.
const EM: f32 = 1000.0;
const STEP: f32 = 50.0;
/// The widest a letter or space gets, in steps. A line with a wider gap goes on as another one.
const WIDEST: u32 = 80;
/// How much of a line's height is below what it stands on.
const BELOW: f32 = 0.2;
/// After so many different letters the next page begins another font. One can have 65535.
const FULL: usize = 40_000;

/// One copy being made.
pub(super) struct Making {
    pub(super) id: DocId,
    path: PathBuf,
    /// The order the pages had when their reading began.
    layout: u64,
    next: u32,
    /// The page the window was told about last.
    told: Option<u32>,
    read: Vec<(u32, Arc<Recognised>)>,
    copy: Option<Second>,
}

/// The second document. Fields are dropped in this order: the fonts belong to the document.
struct Second {
    fonts: Vec<Font>,
    doc: PdfDocument<'static>,
    left: VecDeque<(u32, usize, Vec<Run>)>,
    changed: Vec<u32>,
    from: PathBuf,
}

struct Font {
    pdfium: &'static Pdfium,
    handle: FPDF_FONT,
}

impl Drop for Font {
    fn drop(&mut self) {
        // SAFETY: it was loaded by `font` and is closed once. What is written with it keeps it.
        unsafe { bindings(self.pdfium).FPDFFont_Close(self.handle) };
    }
}

fn bindings(pdfium: &'static Pdfium) -> &'static dyn PdfiumLibraryBindings {
    PdfiumLibraryBindingsAccessor::bindings(pdfium)
}

/// Letters in a row that are written at once.
#[derive(Debug, PartialEq)]
pub(super) struct Run {
    codes: Vec<u32>,
    /// Where it begins, on the line the letters stand on, and the way it goes, on the page as it is seen.
    at: [f32; 2],
    way: [f32; 2],
    size: f32,
}

/// The letters of one font: each letter in each width it has somewhere. Its place in the list, and one, is its code.
#[derive(Default)]
struct Letters {
    all: Vec<(char, u32)>,
    codes: HashMap<(char, u32), u32>,
}

impl Letters {
    fn code(&mut self, c: char, steps: u32) -> u32 {
        *self.codes.entry((c, steps)).or_insert_with(|| {
            self.all.push((c, steps));
            self.all.len() as u32
        })
    }
}

impl Worker {
    /// Begins a copy. Only one is made at a time.
    pub(super) fn searchable(&mut self, id: DocId, path: PathBuf) {
        let why = match self.docs.get(&id) {
            None => Some("It isn't open any more."),
            Some(_) if self.making.is_some() => Some(key("Another one is being made.")),
            Some(d) if same_file(&d.path, &path) => Some(key("Choose another name: the original stays as it is.")),
            Some(_) => None,
        };
        if let Some(why) = why {
            self.send(Resp::Notice { text: fill("Can't make the searchable copy. {why}", &[("why", &tr(why))]), error: true });
            self.send(Resp::JobDone);
            return;
        }
        let layout = self.docs[&id].layout;
        self.making = Some(Making { id, path, layout, next: 0, told: None, read: Vec::new(), copy: None });
    }

    /// Ends the copy without writing anything.
    pub(super) fn stop_searchable(&mut self, id: DocId) {
        if self.making.take_if(|m| m.id == id).is_some() {
            self.send(Resp::Searchable { step: None });
            self.send(Resp::Notice { text: tr("Stopped. No copy was made.").into(), error: false });
            self.send(Resp::JobDone);
        }
    }

    /// Whether the next turn has something to do: not while its page is with the OCR thread.
    pub(super) fn making_ready(&self) -> bool {
        self.making.as_ref().is_some_and(|m| {
            let page = (m.id, m.next);
            m.copy.is_some() || !(self.ocr_busy == Some(page) || self.ocr_queue.contains(&page))
        })
    }

    /// Goes on with the copy, a little.
    pub(super) fn make_on(&mut self) {
        let Some(mut m) = self.making.take() else { return };
        let done = match self.make_turn(&mut m) {
            Ok(None) => {
                self.making = Some(m);
                return;
            }
            Ok(Some(pages)) => Resp::Notice { text: count("Saved. {n} scanned pages can be searched in the copy.", pages, &[]), error: false },
            Err(why) => Resp::Notice { text: fill("Can't make the searchable copy. {why}", &[("why", &why)]), error: true },
        };
        self.send(Resp::Searchable { step: None });
        self.send(done);
        self.send(Resp::JobDone);
    }

    /// How many pages got letters, once the copy is there.
    fn make_turn(&mut self, m: &mut Making) -> Result<Option<usize>, String> {
        if let Some(copy) = &mut m.copy {
            for _ in 0..TURN {
                let Some((page, font, runs)) = copy.left.pop_front() else { return self.finish(m).map(Some) };
                write_page(self.pdfium, copy, page, font, &runs).inspect_err(|_| shorui_problems::not_made()).map_err(|e| explain(&e))?;
            }
            return Ok(None);
        }
        let d = self.docs.get(&m.id).ok_or(tr("It isn't open any more."))?;
        if d.layout != m.layout {
            // The pages have moved: from the start again. What was read of unmoved ones comes from the disk cache.
            (m.layout, m.next, m.told) = (d.layout, 0, None);
            m.read.clear();
        }
        if m.next < d.doc.pages().len() as u32 {
            if m.told != Some(m.next) {
                m.told = Some(m.next);
                self.send(Resp::Searchable { step: Some((m.id, Step::Reading(m.next))) });
            }
            if let Some(read) = self.scanned(m.id, m.next) {
                if read.0.iter().zip(&read.1).any(|(c, b)| !c.is_whitespace() && b[2] > b[0]) {
                    m.read.push((m.next, read));
                }
                m.next += 1;
            }
            return Ok(None);
        }
        if m.read.is_empty() {
            return Err(tr("No scanned page with readable text was found.").into());
        }
        self.send(Resp::Searchable { step: Some((m.id, Step::Writing)) });
        m.copy = Some(self.second(m)?);
        Ok(None)
    }

    /// What OCR read on a page, nothing if it has text of its own or is empty. None while it is still being read.
    fn scanned(&mut self, id: DocId, page: u32) -> Option<Arc<Recognised>> {
        let nothing = Some(Arc::default());
        if !self.docs.get(&id)?.ocr.contains_key(&page) {
            self.load_cache(id);
        }
        let open = self.pages.iter().any(|(k, _)| *k == (id, page));
        let bare = self.page(id, page).is_some_and(|p| !has_text(p) && !p.objects().is_empty());
        let read = self.docs.get(&id)?.ocr.get(&page).cloned();
        if bare && read.is_none() {
            self.queue_ocr(id, page, false);
            return None;
        }
        if !open {
            // Looked at only for this, so it doesn't push out what someone is reading.
            self.pages.retain(|(k, _)| *k != (id, page));
        }
        if bare { read } else { nothing }
    }

    /// The second document, with its fonts, and what each page is to get.
    fn second(&mut self, m: &mut Making) -> Result<Second, String> {
        let failed = |e: PdfiumError| {
            shorui_problems::not_made();
            explain(&e)
        };
        let bytes = self.snapshot(m.id).map_err(failed)?;
        let doc = self.load(bytes, m.id).map_err(failed)?;
        let mut all = vec![Letters::default()];
        let mut left = VecDeque::new();
        for (page, read) in std::mem::take(&mut m.read) {
            if all.last().is_some_and(|l| l.all.len() > FULL) {
                all.push(Letters::default());
            }
            let font = all.len() - 1;
            left.push_back((page, font, columns::lines(&read).iter().flat_map(|l| runs(l, |c, w| all[font].code(c, w))).collect()));
        }
        let fonts = all.iter().map(|l| font(self.pdfium, &doc, l)).collect::<Option<_>>().ok_or_else(|| {
            shorui_problems::not_made();
            tr(UNREADABLE)
        })?;
        Ok(Second { fonts, doc, left, changed: Vec::new(), from: self.docs[&m.id].path.clone() })
    }

    /// Looks whether the copy is whole, and only then writes it.
    fn finish(&mut self, m: &mut Making) -> Result<usize, String> {
        let Some(copy) = m.copy.take() else { return Ok(0) };
        let failed = |e: PdfiumError| {
            shorui_problems::not_made();
            explain(&e)
        };
        let pages = copy.doc.pages().len();
        let bytes = copy.doc.save_to_bytes().map_err(failed)?;
        let Second { fonts, doc, changed, from, .. } = copy;
        drop((fonts, doc));
        let password = self.docs.get(&m.id).and_then(|d| d.password.as_deref());
        let check = self.pdfium.load_pdf_from_byte_slice(&bytes, password).or_else(|_| self.pdfium.load_pdf_from_byte_slice(&bytes, None)).map_err(failed)?;
        let some = [changed.first(), changed.get(changed.len() / 2), changed.last()];
        let whole = check.pages().len() == pages && some.into_iter().flatten().all(|&p| check.pages().get(p as PdfPageIndex).is_ok_and(|p| has_text(&p)));
        drop(check);
        if !whole {
            shorui_problems::not_made();
            return Err(tr("The copy wasn't whole, so it wasn't saved.").into());
        }
        settings::write_safely(&m.path, &bytes, Some(&from)).inspect_err(shorui_problems::not_saved).map_err(|e| explain_io(&e))?;
        Ok(changed.len())
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Any letter, also one that is hidden by a crop: such a page isn't a bare picture.
fn has_text(page: &PdfPage) -> bool {
    page.text().is_ok_and(|t| t.chars().iter().any(|c| c.unicode_char().is_some_and(|c| !c.is_whitespace() && !c.is_control())))
}

fn dot(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

/// A recognised line as it is to be written. `code` gives a letter of a width in steps its number.
pub(super) fn runs(line: &[(char, [f32; 4])], mut code: impl FnMut(char, u32) -> u32) -> Vec<Run> {
    let shaped = |b: &[f32; 4]| b.iter().all(|v| v.is_finite()) && b[2] > b[0] && b[3] > b[1];
    let seen: Vec<(usize, char, [f32; 4])> =
        line.iter().enumerate().filter(|(_, (c, b))| !c.is_whitespace() && !c.is_control() && shaped(b)).map(|(k, (c, b))| (k, *c, *b)).collect();
    let (Some(first), Some(last)) = (seen.first(), seen.last()) else { return Vec::new() };
    let centre = |b: &[f32; 4]| [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
    let (a, z) = (centre(&first.2), centre(&last.2));
    let (dx, dy) = (z[0] - a[0], z[1] - a[1]);
    let mut heights: Vec<f32> = seen.iter().map(|s| s.2[3] - s.2[1]).collect();
    heights.sort_by(f32::total_cmp);
    let high = heights[heights.len() / 2];
    // Along the line, and down from it: it may lean with the page, or run down it.
    let upright = seen.len() > 2 && dy > 2.0 * dx.abs();
    let way = if upright {
        [0.0, 1.0]
    } else if dx > 5.0 * high {
        // The slope that fits all letters best.
        let n = seen.len() as f32;
        let (mx, my) = seen.iter().map(|s| centre(&s.2)).fold((0.0, 0.0), |m, c| (m.0 + c[0] / n, m.1 + c[1] / n));
        let (xy, xx) = seen.iter().map(|s| centre(&s.2)).fold((0.0, 0.0), |m, c| (m.0 + (c[0] - mx) * (c[1] - my), m.1 + (c[0] - mx).powi(2)));
        let slope = xy / xx;
        // Less is only how high the letters are.
        if slope.abs() > 0.01 && slope.abs() < 1.0 { [1.0 / slope.hypot(1.0), slope / slope.hypot(1.0)] } else { [1.0, 0.0] }
    } else {
        [1.0, 0.0]
    };
    let down = [-way[1], way[0]];
    // From where to where a letter is, along the line and across it.
    let along = |b: &[f32; 4]| {
        let (c, half) = (dot(centre(b), way), if upright { b[3] - b[1] } else { (b[2] - b[0]) / way[0] } / 2.0);
        (c - half, c + half)
    };
    let across = |b: &[f32; 4]| {
        let (c, half) = (dot(centre(b), down), if upright { b[2] - b[0] } else { b[3] - b[1] } / 2.0);
        (c - half, c + half)
    };
    let (top, bottom) = seen.iter().map(|s| across(&s.2)).fold((f32::MAX, f32::MIN), |m, a| (m.0.min(a.0), m.1.max(a.1)));
    let size = (bottom - top).max(0.5);
    let step = size * STEP / EM;
    let foot = bottom - BELOW * size;
    let begin = |x: f32| Run { codes: Vec::new(), at: [x * way[0] + foot * down[0], x * way[1] + foot * down[1]], way, size };
    let steps = |from: f32, to: f32| ((to - from) / step).round().clamp(1.0, WIDEST as f32) as u32;

    let mut out = Vec::new();
    let mut run = begin(along(&first.2).0);
    // Where the pen is: each width makes up for what the ones before were too wide or narrow.
    let mut pen = along(&first.2).0;
    for (n, (k, c, b)) in seen.iter().enumerate() {
        let end = along(b).1;
        let next = seen.get(n + 1).map(|s| (s.0, along(&s.2).0));
        let space = next.is_some_and(|(at, _)| line[*k..at].iter().any(|l| l.0.is_whitespace()));
        let to = match next {
            Some((_, start)) if !space => start,
            // The space gets a step at least.
            Some((_, start)) => end.min(start - step),
            None => end,
        };
        let w = steps(pen, if to - pen > WIDEST as f32 * step { end } else { to });
        run.codes.push(code(*c, w));
        pen += w as f32 * step;
        let Some((_, start)) = next else { break };
        if start - pen > WIDEST as f32 * step {
            // Far away, or back again: another run begins there.
            out.push(std::mem::replace(&mut run, begin(start)));
            pen = start;
        } else if pen - start > size {
            out.push(std::mem::replace(&mut run, begin(start)));
            pen = start;
        } else if space {
            let w = steps(pen, start);
            run.codes.push(code(' ', w));
            pen += w as f32 * step;
        }
    }
    out.push(run);
    out
}

/// Writes these letters on a page of the copy.
fn write_page(pdfium: &'static Pdfium, copy: &mut Second, index: u32, font: usize, runs: &[Run]) -> Result<(), PdfiumError> {
    let internal = || PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::Unknown);
    let page = copy.doc.pages().get(index as PdfPageIndex)?;
    let lie = Lie::of(&page)?;
    let b = bindings(pdfium);
    let (doc, page_handle) = (b.get_handle_from_document(&copy.doc), b.get_handle_from_page(&page));
    let mut any = false;
    for r in runs.iter().filter(|r| !r.codes.is_empty()) {
        // One step along the line and one up from it, as they lie in the file.
        let at = lie.to_page(r.at);
        let x = lie.to_page([r.at[0] + r.way[0], r.at[1] + r.way[1]]);
        let y = lie.to_page([r.at[0] + r.way[1], r.at[1] - r.way[0]]);
        // Letters without a shape that run exactly up or down the page have no width at all, and PDFium (so Chrome
        // too) leaves out what has none. A tenth of a degree is enough of one.
        let lean = if (x[0] - at[0]).abs() < 0.002 { 0.002 } else { 0.0 };
        let m = FS_MATRIX { a: x[0] - at[0] + lean, b: x[1] - at[1], c: y[0] - at[0], d: y[1] - at[1], e: at[0], f: at[1] };
        // SAFETY: the document, page and font are open. The page takes the text once it is put in; before that it is let go of here.
        unsafe {
            let text = b.FPDFPageObj_CreateTextObj(doc, copy.fonts[font].handle, r.size);
            if text.is_null() {
                return Err(internal());
            }
            let ready = b.FPDFText_SetCharcodes(text, r.codes.as_ptr(), r.codes.len() as _) != 0
                && b.FPDFTextObj_SetTextRenderMode(text, UNSEEN) != 0
                && b.FPDFPageObj_SetMatrix(text, &m) != 0;
            if !ready {
                b.FPDFPageObj_Destroy(text);
                return Err(internal());
            }
            b.FPDFPage_InsertObject(page_handle, text);
        }
        any = true;
    }
    // SAFETY: the page is open.
    if any && unsafe { b.FPDFPage_GenerateContent(page_handle) } == 0 {
        return Err(internal());
    }
    if any {
        copy.changed.push(index);
    }
    Ok(())
}

fn font(pdfium: &'static Pdfium, doc: &PdfDocument<'static>, letters: &Letters) -> Option<Font> {
    let (file, map) = (font_file(letters), to_unicode(letters));
    // Every letter's code is its shape's number too.
    let same: Vec<u8> = (0..=letters.all.len() as u16).flat_map(u16::to_be_bytes).collect();
    let b = bindings(pdfium);
    // SAFETY: the document is open, and PDFium copies what it is given.
    let handle = unsafe { b.FPDFText_LoadCidType2Font(b.get_handle_from_document(doc), file.as_ptr(), file.len() as u32, &map, same.as_ptr(), same.len() as u32) };
    (!handle.is_null()).then_some(Font { pdfium, handle })
}

/// Which letter each code means, as a PDF says it.
fn to_unicode(letters: &Letters) -> String {
    use std::fmt::Write;
    let mut out = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo <</Registry (Adobe) /Ordering (UCS) /Supplement 0>> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    for (n, part) in letters.all.chunks(100).enumerate() {
        let _ = writeln!(out, "{} beginbfchar", part.len());
        for (k, (c, _)) in part.iter().enumerate() {
            let _ = write!(out, "<{:04X}> <", n * 100 + k + 1);
            c.encode_utf16(&mut [0; 2]).iter().for_each(|u| { let _ = write!(out, "{u:04X}"); });
            out.push_str(">\n");
        }
        out.push_str("endbfchar\n");
    }
    out + "endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n"
}

/// A TrueType font without a single drawn shape, only widths. Shape `n` is what character `n` shows.
fn font_file(letters: &Letters) -> Vec<u8> {
    let count = letters.all.len() as u16 + 1;
    let be = |all: &[i32]| all.iter().flat_map(|v| (*v as i16).to_be_bytes()).collect::<Vec<u8>>();
    let (up, below) = ((EM * (1.0 - BELOW)) as i32, (EM * BELOW) as i32);
    let widest = WIDEST as i32 * STEP as i32;
    let last = i32::from(count) - 1;
    let words = |text: &str| text.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    let name = words("Unseen");
    let len = name.len() as i32;
    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        // Characters 1 to the last one, and the end that has to be there.
        (b"cmap", be(&[0, 1, 3, 1, 0, 12, 4, 32, 0, 4, 4, 1, 0, last, -1, 0, 1, -1, 0, 1, 0, 0])),
        (b"glyf", vec![0; 4]),
        (b"head", [be(&[1, 0, 1, 0]), vec![0; 4], 0x5f0f_3cf5u32.to_be_bytes().to_vec(), be(&[0, EM as i32]), vec![0; 16], be(&[0, -below, EM as i32, up, 0, 8, 2, 0, 0])].concat()),
        (b"hhea", be(&[1, 0, up, -below, 0, widest, 0, 0, widest, 1, 0, 0, 0, 0, 0, 0, 0, i32::from(count)])),
        (b"hmtx", std::iter::once(0).chain(letters.all.iter().map(|l| l.1 as i32 * STEP as i32)).flat_map(|w| be(&[w, 0])).collect()),
        (b"loca", vec![0; (usize::from(count) + 1) * 2]),
        (b"maxp", be(&[1, 0, i32::from(count), 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])),
        (b"name", [be(&[0, 2, 30, 3, 1, 0x409, 1, len, 0, 3, 1, 0x409, 6, len, 0]), name].concat()),
        (b"post", [be(&[3, 0]), vec![0; 28]].concat()),
    ];
    let sum = |data: &[u8]| data.chunks(4).fold(0u32, |s, c| s.wrapping_add(u32::from_be_bytes([c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0), *c.get(3).unwrap_or(&0)])));
    let build = |tables: &[(&[u8; 4], Vec<u8>)]| {
        let n = tables.len() as i32;
        let mut out = be(&[1, 0, n, 128, 3, n * 16 - 128]);
        let mut at = 12 + 16 * tables.len();
        for (tag, data) in tables {
            out.extend_from_slice(*tag);
            [sum(data), at as u32, data.len() as u32].iter().for_each(|v| out.extend(v.to_be_bytes()));
            at += data.len().next_multiple_of(4);
        }
        for (_, data) in tables {
            out.extend_from_slice(data);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        out
    };
    let whole = 0xb1b0_afbau32.wrapping_sub(sum(&build(&tables)));
    tables[2].1[8..12].copy_from_slice(&whole.to_be_bytes());
    build(&tables)
}
