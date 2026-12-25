//! The worker's part of redaction: what is under the marks, pictures of pages that need one, and a second look at the
//! result with PDFium, which knows nothing of how it was made.

use std::collections::BTreeMap;

use super::{
    redact::{Fail, Mark, Picture, redact},
    *,
};

/// Dots of one page made into a picture: 300 to an inch, for pages up to about A3.
const FINE: f32 = 300.0 / 72.0;
const MOST: f32 = 18e6;

const REFUSED: &str = key("This PDF is built in a way Shorui can't cut safely, so nothing was changed.");

struct Dots {
    wide: usize,
    high: usize,
    rgb: Vec<u8>,
}

/// What a page draws itself, without notes and fields, and black where the marks are, `more` dots larger each way.
fn dots(page: &PdfPage<'static>, scale: f32, marks: &[Mark], more: f32) -> Option<Dots> {
    let lie = Lie::of(page).ok()?;
    let [w, h] = lie.size();
    let scale = scale.min((MOST / (w * h).max(1.0)).sqrt());
    let (pw, ph) = (((w * scale).round() as i32).clamp(1, 20_000), ((h * scale).round() as i32).clamp(1, 20_000));
    let mut bitmap = PdfBitmap::empty(pw, ph, PdfBitmapFormat::BGRA).ok()?;
    let config = PdfRenderConfig::new()
        .set_target_size(pw, ph)
        .set_format(PdfBitmapFormat::BGRA)
        .set_clear_color(PdfColor::new(255, 255, 255, 255))
        .render_annotations(false)
        .render_form_data(false);
    page.render_into_bitmap_with_config(&mut bitmap, &config).ok()?;
    let raw = bitmap.as_raw_bytes();
    let (wide, high) = (pw as usize, ph as usize);
    let row = raw.len() / high;
    if row < wide * 4 {
        return None;
    }
    let mut rgb: Vec<u8> = raw.chunks_exact(row).flat_map(|r| r[..wide * 4].chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]])).collect();
    for m in marks {
        let r = between(lie.to_view([m[0] as f32, m[1] as f32]), lie.to_view([m[2] as f32, m[3] as f32]));
        let at = |v: f32, size: f32, dots: i32, by: f32| (v / size * dots as f32 + by).clamp(0.0, dots as f32) as usize;
        let (x0, x1) = (at(r[0], w, pw, -more), at(r[2], w, pw, more + 0.999));
        for y in at(r[1], h, ph, -more)..at(r[3], h, ph, more + 0.999) {
            rgb[(y * wide + x0) * 3..(y * wide + x1) * 3].fill(0);
        }
    }
    Some(Dots { wide, high, rgb })
}

/// The letters of a page and the middles of their boxes, in the page's own directions.
fn letters(page: &PdfPage<'static>) -> Vec<(char, Option<[f64; 2]>)> {
    let Ok(text) = page.text() else { return Vec::new() };
    text.chars()
        .iter()
        .map(|c| {
            let r = c.tight_bounds().or_else(|_| c.loose_bounds()).ok().map(|r| sides(&r)).filter(|r| r[2] > r[0] || r[3] > r[1]);
            (c.unicode_char().unwrap_or('\u{fffd}'), r.map(|r| [f64::from(r[0] + r[2]) / 2.0, f64::from(r[1] + r[3]) / 2.0]))
        })
        .collect()
}

fn under(p: &[f64; 2], m: &Mark) -> bool {
    p[0] > m[0] && p[0] < m[2] && p[1] > m[1] && p[1] < m[3]
}

/// Whether nothing readable is left under the marks, and nothing around them has changed.
fn holds(before: &PdfPage<'static>, after: &PdfPage<'static>, marks: &[Mark], picture: bool) -> bool {
    if letters(after).iter().any(|(c, p)| !c.is_whitespace() && p.is_some_and(|p| marks.iter().any(|m| under(&p, m)))) {
        return false;
    }
    // Letters that are only partly under a mark go as a whole, so a little around it may change. A picture is
    // scaled again, which moves every edge a little: it was made from what the page looks like.
    if picture {
        return true;
    }
    let (Some(a), Some(b)) = (dots(before, 1.5, marks, 14.0), dots(after, 1.5, marks, 14.0)) else { return false };
    let other = a.rgb.chunks_exact(3).zip(b.rgb.chunks_exact(3)).filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 70)).count();
    (a.wide, a.high) == (b.wide, b.high) && other <= 40 + a.wide * a.high / 4000
}

/// Writes for PDFium into a list of bytes.
#[repr(C)]
struct Into {
    head: FPDF_FILEWRITE,
    bytes: Vec<u8>,
}

unsafe extern "C" fn take(to: *mut FPDF_FILEWRITE, data: *const std::ffi::c_void, len: std::os::raw::c_ulong) -> c_int {
    // SAFETY: PDFium gives back the pointer it was given, which is the beginning of an `Into`, and `len` bytes.
    unsafe { (*to.cast::<Into>()).bytes.extend_from_slice(std::slice::from_raw_parts(data.cast::<u8>(), len as usize)) };
    1
}

/// The whole document, without its password.
fn plain_bytes(doc: &PdfDocument<'static>) -> Result<Vec<u8>, PdfiumError> {
    const REMOVE_SECURITY: std::os::raw::c_ulong = 3;
    let b = doc.bindings();
    let mut to = Box::new(Into { head: FPDF_FILEWRITE { version: 1, WriteBlock: Some(take) }, bytes: Vec::new() });
    let to: *mut Into = &mut *to;
    // SAFETY: `to` lives until the call is over, and only `take` uses it meanwhile.
    let done = b.is_true(unsafe { b.FPDF_SaveAsCopy(b.get_handle_from_document(doc), to.cast(), REMOVE_SECURITY as _) });
    let bytes = std::mem::take(unsafe { &mut (*to).bytes });
    if done { Ok(bytes) } else { Err(PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::Unknown)) }
}

impl Worker {
    /// Takes what is under the marks out of the document. Also says how many pages had to become pictures.
    pub(super) fn redact(&mut self, id: DocId, seen: u64, marks: Vec<(u32, [f32; 4])>, keep_maker: bool) -> Result<(Step, Changed, usize), PdfiumError> {
        let other = |text: &'static str| PdfiumError::IoError(std::io::Error::other(tr(text)));
        let mut all: BTreeMap<usize, Vec<Mark>> = BTreeMap::new();
        for (page, r) in marks {
            let (page, lie) = self.place(id, seen, page).map_err(other)?;
            all.entry(page as usize).or_default().push(between(lie.to_page([r[0], r[1]]), lie.to_page([r[2], r[3]])).map(f64::from));
        }
        self.drop_pages(id);
        let before = Snapshot::of(&self.snapshot(id)?);
        let d = self.docs.get(&id).ok_or_else(|| other(NOT_THERE))?;
        let old = |k: usize| d.doc.pages().get(k as PdfPageIndex);
        let mut said: Vec<String> = Vec::new();
        for (&k, marks) in &all {
            let letters = letters(&old(k)?);
            for m in marks {
                let mut words = String::new();
                for (c, p) in &letters {
                    match p {
                        _ if matches!(c, '\r' | '\n') => said.push(std::mem::take(&mut words)),
                        Some(p) if !c.is_whitespace() => if under(p, m) { words.push(*c) },
                        _ => if !words.is_empty() { words.push(' ') },
                    }
                }
                said.push(words);
            }
        }
        let file = plain_bytes(&d.doc)?;
        let pdfium = self.pdfium;
        let widths = |name: &str| forms::known_widths(pdfium, name);
        let mut pictures: BTreeMap<usize, Picture> = BTreeMap::new();
        // Each time round, at least one more page is a picture.
        for _ in 0..=all.len() + 1 {
            let need = match redact(file.clone(), &all, &pictures, &said, &widths, keep_maker) {
                Err(Fail::Refused(_)) => return Err(other(REFUSED)),
                Err(Fail::Pictures(need)) => need.into_iter().map(|n| n.0).collect(),
                Ok(bytes) => {
                    let new = self.pdfium.load_pdf_from_byte_vec(bytes, None).map_err(|_| other(REFUSED))?;
                    if new.pages().len() != d.doc.pages().len() {
                        return Err(other(REFUSED));
                    }
                    let mut bad = Vec::new();
                    for (&k, marks) in &all {
                        let after = new.pages().get(k as PdfPageIndex).map_err(|_| other(REFUSED))?;
                        if !holds(&old(k)?, &after, marks, pictures.contains_key(&k)) {
                            bad.push(k);
                        }
                    }
                    if bad.is_empty() {
                        let d = self.docs.get_mut(&id).ok_or_else(|| other(NOT_THERE))?;
                        d.doc = new;
                        d.file = None;
                        d.redacted += 1;
                        return Ok((Step::Unredact(before), Changed::All(Shift::In(Vec::new())), pictures.len()));
                    }
                    bad
                }
            };
            for k in need {
                if pictures.contains_key(&k) {
                    return Err(other(REFUSED));
                }
                let page = old(k)?;
                let d = dots(&page, FINE, &all[&k], 0.0).ok_or_else(|| other(REFUSED))?;
                let lie = Lie::of(&page)?;
                let [w, h] = lie.size();
                let (o, x, y) = (lie.to_page([0.0, h]), lie.to_page([w, h]), lie.to_page([0.0, 0.0]));
                let place = [x[0] - o[0], x[1] - o[1], y[0] - o[0], y[1] - o[1], o[0], o[1]].map(f64::from);
                pictures.insert(k, Picture { wide: d.wide, high: d.high, rgb: d.rgb, place });
            }
        }
        Err(other(REFUSED))
    }
}
