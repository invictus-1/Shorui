//! Marks on a page: drawings, shapes, text boxes and notes, all of them ordinary PDF annotations. They are made with
//! their own picture (an appearance stream), so that every reader shows them the same way.
//!
//! PDFium can't make "Line" annotations. A line or an arrow is a drawing of one or two strokes instead.

use serde::{Deserialize, Serialize};
use std::fmt::Write;

use super::*;

#[cfg(not(target_os = "android"))]
#[path = "letters.rs"]
mod letters;

const FREE_TEXT: c_int = 3;
const LINE: c_int = 4;
const SQUARE: c_int = 5;
const CIRCLE: c_int = 6;
const POLYGON: c_int = 7;
const POLYLINE: c_int = 8;
const STAMP: c_int = 13;
const CARET: c_int = 14;
/// Hidden, not to be seen, not to be touched, locked.
const FLAGS_AWAY: c_int = 2 | 32 | 64 | 128;
/// Where Shorui keeps what a mark was made of, to change it later.
const KEPT: &str = "ShoruiMark";
/// Room between a text and the edge of its box.
pub const PAD: f32 = 2.0;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Shape {
    Line,
    Arrow,
    Rectangle,
    Ellipse,
}

/// Something Shorui draws. Its points are either as the page is seen, from its top-left corner, or the page's own.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Mark {
    Pen { lines: Vec<Vec<[f32; 2]>>, color: [u8; 3], width: f32 },
    Shape { shape: Shape, from: [f32; 2], to: [f32; 2], color: [u8; 3], width: f32 },
    /// `at`: the corner its first line begins in. `wide`: how long a line may get. `quarters`: how far it is turned
    /// clockwise as it is seen. In the page's own points: how far the page has to be turned to make it upright.
    Text { at: [f32; 2], wide: f32, text: String, size: f32, color: [u8; 3], quarters: u8 },
}

/// What is left of a mark in the file besides what the PDF has places for.
#[derive(Serialize, Deserialize)]
struct Kept {
    mark: Mark,
    rect: [f32; 4],
    words: u64,
}

fn words_of(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)) >> 12
}

/// The smallest rectangle around these points.
pub fn around(points: impl IntoIterator<Item = [f32; 2]>) -> Option<[f32; 4]> {
    points.into_iter().fold(None, |r: Option<[f32; 4]>, [x, y]| {
        let r = r.unwrap_or([x, y, x, y]);
        Some([r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)])
    })
}

/// The strokes of a line or an arrow.
fn strokes(shape: Shape, from: [f32; 2], to: [f32; 2], width: f32) -> Vec<Vec<[f32; 2]>> {
    let mut out = vec![vec![from, to]];
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let long = dx.hypot(dy);
    if shape == Shape::Arrow && long > 0.0 {
        let head = (6.0 + 3.0 * width).min(long * 0.7);
        let (ux, uy) = (dx / long * head, dy / long * head);
        let wing = |s: f32| [to[0] - ux * 0.87 - uy * 0.5 * s, to[1] - uy * 0.87 + ux * 0.5 * s];
        out.push(vec![wing(1.0), to, wing(-1.0)]);
    }
    out
}

/// An ellipse as a line around it.
fn round([l, t, r, b]: [f32; 4]) -> Vec<[f32; 2]> {
    let (x, y, w, h) = ((l + r) / 2.0, (t + b) / 2.0, (r - l) / 2.0, (b - t) / 2.0);
    (0..=32).map(|k| (k as f32 * std::f32::consts::TAU / 32.0).sin_cos()).map(|(s, c)| [x + w * c, y + h * s]).collect()
}

fn frame([l, t, r, b]: [f32; 4]) -> Vec<[f32; 2]> {
    vec![[l, t], [r, t], [r, b], [l, b], [l, t]]
}

impl Mark {
    pub fn color(&mut self) -> &mut [u8; 3] {
        match self {
            Mark::Pen { color, .. } | Mark::Shape { color, .. } | Mark::Text { color, .. } => color,
        }
    }

    /// Its lines, as they are seen and touched. Of a text, none.
    pub fn lines(&self) -> Vec<Vec<[f32; 2]>> {
        match self {
            Mark::Pen { lines, .. } => lines.clone(),
            Mark::Shape { shape: Shape::Rectangle, from, to, .. } => vec![frame(between(*from, *to))],
            Mark::Shape { shape: Shape::Ellipse, from, to, .. } => vec![round(between(*from, *to))],
            Mark::Shape { shape, from, to, width, .. } => strokes(*shape, *from, *to, *width),
            Mark::Text { .. } => Vec::new(),
        }
    }

    /// The same with every point somewhere else.
    pub fn put(&self, f: impl Fn([f32; 2]) -> [f32; 2]) -> Self {
        let mut m = self.clone();
        match &mut m {
            Mark::Pen { lines, .. } => lines.iter_mut().flatten().for_each(|p| *p = f(*p)),
            Mark::Shape { from, to, .. } => (*from, *to) = (f(*from), f(*to)),
            Mark::Text { at, .. } => *at = f(*at),
        }
        m
    }

    /// From what is seen to the page's own points.
    fn to_page(&self, lie: &Lie) -> Self {
        let mut m = self.put(|p| lie.to_page(p));
        if let Mark::Text { quarters, .. } = &mut m {
            *quarters = (lie.quarters + 4 - *quarters % 4) % 4;
        }
        m
    }

    /// The way back.
    fn to_view(&self, lie: &Lie) -> Self {
        let mut m = self.put(|p| lie.to_view(p));
        if let Mark::Text { quarters, .. } = &mut m {
            *quarters = (lie.quarters + 4 - *quarters % 4) % 4;
        }
        m
    }

    /// Nothing that would make a broken file.
    fn sound(&self) -> bool {
        let far = |v: &f32| v.is_finite() && v.abs() < 1e6;
        let size = |v: &f32| (0.1..=1000.0).contains(v);
        match self {
            Mark::Pen { lines, width, .. } => size(width) && lines.iter().any(|l| l.len() > 1) && lines.iter().flatten().flatten().all(far),
            Mark::Shape { from, to, width, .. } => size(width) && from != to && from.iter().chain(to).all(far),
            Mark::Text { at, wide, text, size: s, .. } => size(s) && at.iter().all(far) && far(wide) && !text.trim().is_empty(),
        }
    }

    /// How it is drawn, and the rectangle it fills. In the page's own points.
    fn drawn(&self) -> Result<(String, [f32; 4]), &'static str> {
        let rgb = |c: &[u8; 3], how: &str| {
            let [r, g, b] = c.map(|v| f32::from(v) / 255.0);
            format!("{r:.3} {g:.3} {b:.3} {how}\n")
        };
        let (mut out, wide, around) = match self {
            Mark::Pen { color, width, .. } | Mark::Shape { color, width, .. } => {
                (rgb(color, "RG"), *width, around(self.lines().into_iter().flatten()).ok_or(UNREADABLE)?)
            }
            Mark::Text { at, wide, text, size, color, quarters } => {
                let (path, [w, h]) = laid(text, *size, *wide)?;
                // As if a page that lies like this had its top-left corner there.
                let lie = Lie { seen: [0.0; 4], quarters: *quarters };
                let p = |x: f32, y: f32| { let [px, py] = lie.to_page([x, y]); [at[0] + px, at[1] + py] };
                let ([ox, oy], x, y) = (p(PAD, PAD), lie.to_page([1.0, 0.0]), lie.to_page([0.0, -1.0]));
                let k = size / 1000.0;
                let mut out = rgb(color, "rg");
                let _ = writeln!(out, "{:.5} {:.5} {:.5} {:.5} {ox:.3} {oy:.3} cm", x[0] * k, x[1] * k, y[0] * k, y[1] * k);
                out += &path;
                out += "f";
                return Ok((out, between(p(0.0, 0.0), p(w + 2.0 * PAD, h + 2.0 * PAD))));
            }
        };
        let _ = writeln!(out, "{wide:.2} w 1 J 1 j");
        match self {
            Mark::Shape { shape: Shape::Rectangle, from, to, .. } => {
                let [l, b, r, t] = between(*from, *to);
                let _ = writeln!(out, "{l:.2} {b:.2} {:.2} {:.2} re", r - l, t - b);
            }
            Mark::Shape { shape: Shape::Ellipse, from, to, .. } => {
                let [l, b, r, t] = between(*from, *to);
                let (x, y, w, h) = ((l + r) / 2.0, (b + t) / 2.0, (r - l) / 2.0, (t - b) / 2.0);
                let (kw, kh) = (w * 0.5523, h * 0.5523);
                let _ = writeln!(out, "{r:.2} {y:.2} m");
                for [ax, ay, bx, by, px, py] in [[r, y + kh, x + kw, t, x, t], [x - kw, t, l, y + kh, l, y], [l, y - kh, x - kw, b, x, b], [x + kw, b, r, y - kh, r, y]] {
                    let _ = writeln!(out, "{ax:.2} {ay:.2} {bx:.2} {by:.2} {px:.2} {py:.2} c");
                }
                out += "h\n";
            }
            _ => {
                let smooth = matches!(self, Mark::Pen { .. });
                for l in self.lines().iter().filter(|l| l.len() > 1) {
                    let _ = writeln!(out, "{:.2} {:.2} m", l[0][0], l[0][1]);
                    let mut at = l[0];
                    for k in 1..l.len() {
                        let p = l[k];
                        if smooth && k + 1 < l.len() {
                            // A curve towards the middle between this point and the next, bent by this one.
                            let end = [(p[0] + l[k + 1][0]) / 2.0, (p[1] + l[k + 1][1]) / 2.0];
                            let near = |a: [f32; 2]| [a[0] + (p[0] - a[0]) * 2.0 / 3.0, a[1] + (p[1] - a[1]) * 2.0 / 3.0];
                            let (a, b) = (near(at), near(end));
                            let _ = writeln!(out, "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c", a[0], a[1], b[0], b[1], end[0], end[1]);
                            at = end;
                        } else {
                            let _ = writeln!(out, "{:.2} {:.2} l", p[0], p[1]);
                            at = p;
                        }
                    }
                }
            }
        }
        out += "S";
        let half = wide / 2.0 + 0.5;
        Ok((out, [around[0] - half, around[1] - half, around[2] + half, around[3] + half]))
    }

    fn subtype(&self) -> c_int {
        match self {
            Mark::Text { .. } => FREE_TEXT,
            Mark::Shape { shape: Shape::Rectangle, .. } => SQUARE,
            Mark::Shape { shape: Shape::Ellipse, .. } => CIRCLE,
            _ => ANNOT_INK,
        }
    }
}

#[cfg(not(target_os = "android"))]
fn laid(text: &str, size: f32, wide: f32) -> Result<(String, [f32; 2]), &'static str> {
    letters::lay(text, size, wide).map(|l| (l.path, l.size)).ok_or(key("No font for this text was found."))
}

/// The phone has no text boxes yet. It shows those that are there.
#[cfg(target_os = "android")]
fn laid(_: &str, _: f32, _: f32) -> Result<(String, [f32; 2]), &'static str> {
    Err(UNREADABLE)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    /// A highlight, an underline or the like.
    Words,
    Note,
    Text,
    /// Everything else: a drawing, a shape, a stamp.
    Drawn,
}

/// A mark that is on a page. Everything about where it is is as the page is seen.
#[derive(Clone, Debug)]
pub struct Item {
    pub what: What,
    /// Its number among the annotations of the page.
    pub index: c_int,
    pub rect: [f32; 4],
    /// Where it can be touched: near these lines, or in these rectangles.
    lines: Vec<Vec<[f32; 2]>>,
    areas: Vec<[f32; 4]>,
    half: f32,
    /// What it is made of, if Shorui can make it again.
    pub mark: Option<Mark>,
    /// Shorui made it, so nothing is lost when it is made again. Not so of another program's text box.
    pub own: bool,
    pub moves: bool,
    pub text: String,
}

/// Says which mark is meant: its number, unless others have come or gone meanwhile.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Target {
    pub what: What,
    pub index: c_int,
    pub rect: [f32; 4],
}

/// How close a line comes to another one.
fn apart(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> f32 {
    let cross = |o: [f32; 2], p: [f32; 2], q: [f32; 2]| (p[0] - o[0]) * (q[1] - o[1]) - (p[1] - o[1]) * (q[0] - o[0]);
    if cross(a, b, c) * cross(a, b, d) < 0.0 && cross(c, d, a) * cross(c, d, b) < 0.0 {
        return 0.0;
    }
    let to = |p: [f32; 2], a: [f32; 2], b: [f32; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let long = dx * dx + dy * dy;
        let t = if long > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / long).clamp(0.0, 1.0) } else { 0.0 };
        (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
    };
    to(a, c, d).min(to(b, c, d)).min(to(c, a, b)).min(to(d, a, b))
}

impl Item {
    /// One that Shorui made, for tests of the window.
    #[cfg(test)]
    pub fn made(index: c_int, mark: Mark, rect: [f32; 4]) -> Self {
        let what = if matches!(mark, Mark::Text { .. }) { What::Text } else { What::Drawn };
        let areas = if what == What::Text { vec![rect] } else { Vec::new() };
        Self { what, index, rect, lines: mark.lines(), areas, half: 1.0, mark: Some(mark), own: true, moves: true, text: String::new() }
    }

    pub fn target(&self) -> Target {
        Target { what: self.what, index: self.index, rect: self.rect }
    }

    /// Whether a movement along this path, or a click for one point, comes within `reach` of it.
    pub fn touched(&self, path: &[[f32; 2]], reach: f32) -> bool {
        let Some(p) = around(path.iter().copied()) else { return false };
        let far = reach + self.half;
        let beside = |r: &[f32; 4], far: f32| p[0] > r[2] + far || p[2] < r[0] - far || p[1] > r[3] + far || p[3] < r[1] - far;
        if beside(&self.rect, far) && self.areas.iter().all(|a| beside(a, far)) {
            return false;
        }
        let steps = || path.windows(2).map(|w| (w[0], w[1])).chain((path.len() == 1).then(|| (path[0], path[0])));
        steps().any(|(a, b)| {
            self.lines.iter().any(|l| l.windows(2).any(|w| apart(a, b, w[0], w[1]) <= far))
                || self.areas.iter().any(|r| {
                    let inside = |p: [f32; 2]| p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3];
                    inside(a) || inside(b) || frame(*r).windows(2).any(|w| apart(a, b, w[0], w[1]) <= reach)
                })
        })
    }
}

/// A change to the marks of a page. Points are as the page was seen when it was made.
#[derive(Debug)]
pub enum Change {
    Add { page: u32, mark: Mark },
    /// Another place, size, colour or text for one that Shorui can make again.
    Set { page: u32, target: Target, mark: Mark },
    Move { page: u32, target: Target, by: [f32; 2] },
    Rewrite { page: u32, target: Target, text: String },
    Remove { page: u32, target: Target },
    /// Takes away whatever these paths touch, on several pages perhaps.
    Erase { sweep: Vec<(u32, Vec<[f32; 2]>)>, reach: f32 },
}

/// What is put into a mark that stays, and what was there before is how to undo it.
pub(super) enum State {
    Own(Mark),
    Place([f32; 4], Vec<Vec<[f32; 2]>>),
    Words(String),
}

type Bindings<'a> = &'a dyn PdfiumLibraryBindings;

fn failed() -> PdfiumError {
    PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::Unknown)
}

/// An annotation that is open, and closed again when done.
struct Open<'a> {
    b: Bindings<'a>,
    a: FPDF_ANNOTATION,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        // SAFETY: opened once, by `at` or `new`, and closed only here.
        unsafe { self.b.FPDFPage_CloseAnnot(self.a) }
    }
}

// SAFETY of all of these: `a` is an annotation of a page that stays open meanwhile, and every buffer is as long as said.
impl<'a> Open<'a> {
    fn at(page: &'a PdfPage<'static>, index: c_int) -> Option<Self> {
        let b = page.bindings();
        let a = unsafe { b.FPDFPage_GetAnnot(b.get_handle_from_page(page), index) };
        (!a.is_null()).then_some(Self { b, a })
    }

    fn subtype(&self) -> c_int {
        unsafe { self.b.FPDFAnnot_GetSubtype(self.a) }
    }

    fn has(&self, key: &str) -> bool {
        self.b.is_true(unsafe { self.b.FPDFAnnot_HasKey(self.a, key) })
    }

    fn string(&self, key: &str) -> String {
        let len = unsafe { self.b.FPDFAnnot_GetStringValue(self.a, key, std::ptr::null_mut(), 0) } as usize;
        // Some files have megabytes there.
        if len > 8 << 20 {
            return String::new();
        }
        let mut buf = vec![0u16; len / 2 + 1];
        unsafe { self.b.FPDFAnnot_GetStringValue(self.a, key, buf.as_mut_ptr(), (buf.len() * 2) as _) };
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn set_string(&self, key: &str, text: &str) -> bool {
        self.b.is_true(unsafe { self.b.FPDFAnnot_SetStringValue_str(self.a, key, text) })
    }

    fn rect(&self) -> Option<[f32; 4]> {
        let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        let ok = self.b.is_true(unsafe { self.b.FPDFAnnot_GetRect(self.a, &mut r) });
        let r = between([r.left, r.bottom], [r.right, r.top]);
        (ok && r.iter().all(|v| v.is_finite())).then_some(r)
    }

    fn set_rect(&self, r: [f32; 4]) -> bool {
        let r = FS_RECTF { left: r[0], bottom: r[1], right: r[2], top: r[3] };
        self.b.is_true(unsafe { self.b.FPDFAnnot_SetRect(self.a, &r) })
    }

    fn drawn(&self) -> bool {
        (unsafe { self.b.FPDFAnnot_GetAP(self.a, 0, std::ptr::null_mut(), 0) }) > 2
    }

    fn ink(&self) -> Vec<Vec<[f32; 2]>> {
        let count = unsafe { self.b.FPDFAnnot_GetInkListCount(self.a) }.min(10_000);
        (0..count)
            .map(|k| {
                let n = unsafe { self.b.FPDFAnnot_GetInkListPath(self.a, k, std::ptr::null_mut(), 0) };
                let mut points = vec![FS_POINTF { x: 0.0, y: 0.0 }; n as usize];
                unsafe { self.b.FPDFAnnot_GetInkListPath(self.a, k, points.as_mut_ptr(), n) };
                points.iter().map(|p| [p.x, p.y]).collect()
            })
            .collect()
    }

    fn set_ink(&self, lines: &[Vec<[f32; 2]>]) -> bool {
        unsafe { self.b.FPDFAnnot_RemoveInkList(self.a) };
        lines.iter().all(|l| {
            let points: Vec<FS_POINTF> = l.iter().map(|p| FS_POINTF { x: p[0], y: p[1] }).collect();
            (unsafe { self.b.FPDFAnnot_AddInkStroke(self.a, points.as_ptr(), points.len() as _) }) >= 0
        })
    }

    /// Makes all of it what this mark is, given in the page's own points.
    fn write(&self, mark: &Mark) -> Result<(), PdfiumError> {
        let (picture, rect) = mark.drawn().map_err(|e| PdfiumError::IoError(std::io::Error::other(tr(e))))?;
        let mut kept = Kept { mark: mark.clone(), rect, words: 0 };
        let (mut color, mut width) = (*kept.mark.color(), 0.0);
        let mut ok = true;
        // The colour can't be changed while there is a picture, and the picture takes its size from the rectangle.
        unsafe { self.b.FPDFAnnot_SetAP(self.a, 0, std::ptr::null()) };
        ok &= self.set_rect(rect);
        match &mut kept.mark {
            Mark::Pen { lines, width: w, .. } => {
                width = *w;
                ok &= self.set_ink(lines);
                lines.clear();
            }
            Mark::Shape { shape, from, to, width: w, .. } => {
                width = *w;
                if matches!(shape, Shape::Line | Shape::Arrow) {
                    ok &= self.set_ink(&strokes(*shape, *from, *to, *w));
                }
            }
            Mark::Text { text, size, .. } => {
                let [r, g, b] = color.map(|v| f32::from(v) / 255.0);
                // For programs that write it anew: which letters, how large and in what colour.
                ok &= self.set_string("DA", &format!("/Helv {size:.1} Tf {r:.3} {g:.3} {b:.3} rg")) && self.set_string("Contents", text);
                kept.words = words_of(text);
                text.clear();
                // Its own colour would be the one behind the text.
                color = [255; 3];
            }
        }
        unsafe {
            if mark.subtype() != FREE_TEXT {
                ok &= self.b.is_true(self.b.FPDFAnnot_SetColor(self.a, 0, color[0].into(), color[1].into(), color[2].into(), 255));
            }
            ok &= self.b.is_true(self.b.FPDFAnnot_SetBorder(self.a, 0.0, 0.0, width));
            ok &= self.b.is_true(self.b.FPDFAnnot_SetFlags(self.a, ANNOT_FLAG_PRINT));
            ok &= self.set_string(KEPT, &serde_json::to_string(&kept).map_err(|_| failed())?);
            ok &= self.b.is_true(self.b.FPDFAnnot_SetAP_str(self.a, 0, &picture));
        }
        if ok { Ok(()) } else { Err(failed()) }
    }

    /// What it was made of, in the page's own points, and whether Shorui made it. Nothing if another program has
    /// changed it since, other than its place.
    fn read(&self, lie: &Lie) -> Option<(Mark, bool)> {
        let (subtype, rect) = (self.subtype(), self.rect()?);
        let kept = self.has(KEPT).then(|| serde_json::from_str::<Kept>(&self.string(KEPT)).ok()).flatten().filter(|_| !self.has("M"));
        if let Some(Kept { mut mark, rect: was, words }) = kept
            && mark.subtype() == subtype
        {
            let by = [rect[0] - was[0], rect[1] - was[1]];
            let same = (rect[2] - was[2] - by[0]).abs() < 0.5 && (rect[3] - was[3] - by[1]).abs() < 0.5;
            mark = mark.put(|p| [p[0] + by[0], p[1] + by[1]]);
            let whole = match &mut mark {
                Mark::Pen { lines, .. } => {
                    *lines = self.ink();
                    true
                }
                Mark::Text { text, .. } => {
                    *text = self.string("Contents");
                    words_of(text) == words
                }
                Mark::Shape { .. } => true,
            };
            if same && whole && mark.sound() {
                return Some((mark, true));
            }
        }
        match subtype {
            // One that is drawn from its points alone, as Shorui did before it gave them a picture.
            ANNOT_INK if !self.drawn() => {
                let (mut c, mut w) = ([0u32; 4], [0.0f32; 3]);
                let [r, g, b, a] = &mut c;
                let [h, v, width] = &mut w;
                let known = unsafe { self.b.is_true(self.b.FPDFAnnot_GetColor(self.a, 0, r, g, b, a)) && self.b.is_true(self.b.FPDFAnnot_GetBorder(self.a, h, v, width)) };
                let mark = Mark::Pen { lines: self.ink(), color: [c[0] as u8, c[1] as u8, c[2] as u8], width: w[2] };
                (known && c[3] == 255 && mark.sound()).then_some((mark, true))
            }
            // Another program's text can be written anew, in the size and colour it names. A callout would lose its line.
            FREE_TEXT if !self.has("CL") => {
                let (size, color) = named(&self.string("DA"));
                let at = Lie { seen: rect, quarters: lie.quarters }.to_page([0.0, 0.0]);
                let wide = Lie { seen: rect, quarters: lie.quarters }.size()[0] - 2.0 * PAD;
                let mark = Mark::Text { at, wide: wide.max(size), text: self.string("Contents"), size, color, quarters: lie.quarters };
                mark.sound().then_some((mark, false))
            }
            _ => None,
        }
    }

    fn put(&self, state: &State) -> Result<(), PdfiumError> {
        let ok = match state {
            State::Own(mark) => return self.write(mark),
            State::Place(rect, lines) => self.set_rect(*rect) && (lines.is_empty() || self.set_ink(lines)),
            State::Words(text) => {
                // The same text with its looks, where another program put it.
                let line = |l: &str| format!("<p>{}</p>", l.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
                let rich = format!("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\">{}</body>", text.lines().map(line).collect::<String>());
                self.set_string("Contents", text) && (!self.has("RC") || self.set_string("RC", &rich))
            }
        };
        if ok { Ok(()) } else { Err(failed()) }
    }
}

/// The size and colour of a text box as the PDF names them, like "/Helv 12 Tf 1 0 0 rg".
fn named(da: &str) -> (f32, [u8; 3]) {
    let words: Vec<&str> = da.split_whitespace().collect();
    let number = |end: usize, back: usize| end.checked_sub(back).and_then(|k| words[k].parse::<f32>().ok()).filter(|v| v.is_finite());
    let at = |what: &str| words.iter().rposition(|w| *w == what);
    let size = at("Tf").and_then(|k| number(k, 1)).filter(|s| *s >= 1.0).map_or(12.0, |s| s.min(300.0));
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let grey = at("g").and_then(|k| number(k, 1)).map(|v| [byte(v); 3]);
    let color = at("rg").and_then(|k| Some([byte(number(k, 3)?), byte(number(k, 2)?), byte(number(k, 1)?)]));
    (size, color.or(grey).unwrap_or([0; 3]))
}

/// The edges of another program's shape: only they are drawn, so only they are touched.
pub(super) fn edges(subtype: c_int, rect: [f32; 4]) -> Option<Vec<[f32; 4]>> {
    let line = match subtype {
        SQUARE => frame(rect),
        CIRCLE => round(rect),
        _ => return None,
    };
    Some(line.windows(2).map(|w| between(w[0], w[1])).collect())
}

/// Kinds that `annots` lists besides words, notes and drawings.
pub(super) fn others(subtype: c_int) -> bool {
    matches!(subtype, FREE_TEXT | SQUARE | CIRCLE | LINE | POLYGON | POLYLINE)
}

/// The marks on a page that somebody can see and take away, from the lowest to the topmost.
pub(super) fn items(page: &PdfPage<'static>) -> Vec<Item> {
    let Ok(lie) = Lie::of(page) else { return Vec::new() };
    let b = page.bindings();
    // SAFETY: the page is open.
    let count = unsafe { b.FPDFPage_GetAnnotCount(b.get_handle_from_page(page)) }.min(5000);
    let seen = |r: [f32; 4]| between(lie.to_view([r[0], r[1]]), lie.to_view([r[2], r[3]]));
    let words: HashMap<c_int, Vec<[f32; 4]>> = annots(page).into_iter().map(|a| (a.index, a.rects)).collect();
    let [wide, high] = lie.size();
    (0..count)
        .filter_map(|index| {
            let a = Open::at(page, index)?;
            let subtype = a.subtype();
            let what = match subtype {
                ANNOT_HIGHLIGHT | ANNOT_UNDERLINE | ANNOT_SQUIGGLY | ANNOT_STRIKEOUT => What::Words,
                ANNOT_TEXT => What::Note,
                FREE_TEXT => What::Text,
                ANNOT_INK | SQUARE | CIRCLE | LINE | POLYGON | POLYLINE | STAMP | CARET => What::Drawn,
                _ => return None,
            };
            // SAFETY: the annotation is open.
            if unsafe { b.FPDFAnnot_GetFlags(a.a) } & FLAGS_AWAY != 0 {
                return None;
            }
            let rect = seen(a.rect()?);
            // One that answers another isn't shown by itself.
            if rect[0] >= wide || rect[1] >= high || rect[2] <= 0.0 || rect[3] <= 0.0 || a.has("IRT") {
                return None;
            }
            let made = a.read(&lie);
            let mark = made.as_ref().map(|m| m.0.to_view(&lie));
            let mut half = match &mark {
                Some(Mark::Pen { width, .. } | Mark::Shape { width, .. }) => width / 2.0,
                _ => 0.0,
            };
            let (mut lines, mut areas) = (mark.as_ref().map(Mark::lines).unwrap_or_default(), Vec::new());
            if lines.is_empty() {
                match subtype {
                    ANNOT_INK => {
                        lines = a.ink().iter().map(|l| l.iter().map(|p| lie.to_view(*p)).collect()).collect();
                        half = 1.0;
                    }
                    SQUARE => (lines, half) = (vec![frame(rect)], 1.0),
                    CIRCLE => (lines, half) = (vec![round(rect)], 1.0),
                    _ => areas = words.get(&index).map_or_else(|| vec![rect], |w| w.iter().map(|r| seen(*r)).collect()),
                }
            }
            // Those that say where their points are would no longer agree with their picture.
            let moves = match subtype {
                ANNOT_TEXT => true,
                FREE_TEXT => a.drawn() && !a.has("CL"),
                ANNOT_INK | SQUARE | CIRCLE | STAMP | CARET => a.drawn() || mark.is_some(),
                _ => false,
            };
            let text = if what == What::Note { a.string("Contents") } else { String::new() };
            Some(Item { what, index, rect, lines, areas, half, own: made.is_some_and(|m| m.1), mark, moves, text })
        })
        .collect()
}

/// Puts a new mark, in the page's own points, on top of the others.
pub(super) fn create(page: &PdfPage<'static>, mark: &Mark) -> Result<(), PdfiumError> {
    let b = page.bindings();
    let handle = b.get_handle_from_page(page);
    // SAFETY: the page is open.
    let a = unsafe { b.FPDFPage_CreateAnnot(handle, mark.subtype()) };
    if a.is_null() {
        return Err(failed());
    }
    let made = Open { b, a }.write(mark);
    if made.is_err() {
        unsafe { b.FPDFPage_RemoveAnnot(handle, b.FPDFPage_GetAnnotCount(handle) - 1) };
    }
    made
}

/// Takes one away, and the window of its text that other programs put beside it.
fn remove(page: &PdfPage<'static>, all: &[c_int]) -> Result<(), PdfiumError> {
    let b = page.bindings();
    let handle = b.get_handle_from_page(page);
    let mut all: Vec<c_int> = all
        .iter()
        .flat_map(|&index| {
            let popup = Open::at(page, index).filter(|a| a.has("Popup")).and_then(|a| {
                // SAFETY: both annotations are open.
                let p = unsafe { b.FPDFAnnot_GetLinkedAnnot(a.a, "Popup") };
                (!p.is_null()).then(|| Open { b, a: p }).map(|p| unsafe { b.FPDFPage_GetAnnotIndex(handle, p.a) })
            });
            [Some(index), popup.filter(|p| *p >= 0)]
        })
        .flatten()
        .collect();
    // The last one first: the numbers of those after it change.
    all.sort_unstable_by(|a, b| b.cmp(a));
    all.dedup();
    // SAFETY: the page is open, and nothing of it is held.
    if all.iter().all(|k| b.is_true(unsafe { b.FPDFPage_RemoveAnnot(handle, *k) })) { Ok(()) } else { Err(failed()) }
}

impl Worker {
    pub(super) fn send_marks(&mut self, id: DocId, page: u32) {
        let Some(items) = self.page(id, page).map(items) else { return };
        let Some(epoch) = self.docs.get(&id).map(|d| d.epoch) else { return };
        self.send(Resp::Marks { id, epoch, page, items: Arc::new(items) });
    }

    /// The page a mark was seen on, how it lay then, and the mark's number now.
    fn aim(&mut self, id: DocId, seen: u64, page: u32, t: &Target) -> Result<(u32, Lie, Item), &'static str> {
        let (page, then) = self.place(id, seen, page)?;
        let p = self.page(id, page).ok_or(NOT_THERE)?;
        let now = Lie::of(p).map_err(|_| UNREADABLE)?;
        let turn = |x, y| now.to_view(then.to_page([x, y]));
        let rect = between(turn(t.rect[0], t.rect[1]), turn(t.rect[2], t.rect[3]));
        let same = |i: &Item| i.what == t.what && i.rect.iter().zip(rect).all(|(a, b)| (a - b).abs() < 1.0);
        let mut all = items(p);
        let at = all.iter().position(|i| i.index == t.index && same(i)).or_else(|| all.iter().rposition(same)).ok_or(NOT_THERE)?;
        Ok((page, then, all.swap_remove(at)))
    }

    /// The note and the step of a change. None if there is nothing to change.
    pub(super) fn mark(&mut self, id: DocId, seen: u64, change: Change) -> Result<Option<(&'static str, Outcome)>, &'static str> {
        let whole = |m: &Mark| if m.sound() { Ok(()) } else { Err(UNREADABLE) };
        Ok(Some(match change {
            Change::Add { page, mark } => {
                let (page, lie) = self.place(id, seen, page)?;
                let mark = mark.to_page(&lie);
                whole(&mark)?;
                ("", self.run_step(id, Step::AddAnnots(vec![AnnotSpec::Mark { page, mark }])))
            }
            Change::Set { page, target, mark } => {
                let (page, lie, item) = self.aim(id, seen, page, &target)?;
                let mark = mark.to_page(&lie);
                whole(&mark)?;
                if item.own {
                    return Ok(Some(("", self.run_step(id, Step::Mark { page, index: item.index, state: State::Own(mark) }))));
                }
                ("", self.without(id, vec![(page, vec![item.index])], Some(mark)))
            }
            Change::Move { page, target, by } => {
                let (page, lie, item) = self.aim(id, seen, page, &target)?;
                let (a, b) = (lie.to_page([0.0, 0.0]), lie.to_page(by));
                let by = [b[0] - a[0], b[1] - a[1]];
                if !item.moves || !by.iter().all(|v| v.is_finite()) {
                    return Err(NOT_THERE);
                }
                let p = self.page(id, page).ok_or(NOT_THERE)?;
                let open = Open::at(p, item.index).ok_or(NOT_THERE)?;
                let rect = open.rect().ok_or(UNREADABLE)?;
                let mut ink = open.ink();
                ink.iter_mut().flatten().for_each(|p| *p = [p[0] + by[0], p[1] + by[1]]);
                drop(open);
                let rect = [rect[0] + by[0], rect[1] + by[1], rect[2] + by[0], rect[3] + by[1]];
                ("", self.run_step(id, Step::Mark { page, index: item.index, state: State::Place(rect, ink) }))
            }
            Change::Rewrite { page, target, text } => {
                let (page, _, item) = self.aim(id, seen, page, &target)?;
                if item.what != What::Note || item.text == text {
                    return Ok(None);
                }
                ("", self.run_step(id, Step::Mark { page, index: item.index, state: State::Words(text) }))
            }
            Change::Remove { page, target } => {
                let (page, _, item) = self.aim(id, seen, page, &target)?;
                (key("Removed."), self.without(id, vec![(page, vec![item.index])], None))
            }
            Change::Erase { sweep, reach } => {
                let mut gone: Vec<(u32, Vec<c_int>)> = Vec::new();
                for (page, path) in sweep {
                    let (page, then) = self.place(id, seen, page)?;
                    let p = self.page(id, page).ok_or(NOT_THERE)?;
                    let now = Lie::of(p).map_err(|_| UNREADABLE)?;
                    let path: Vec<_> = path.into_iter().map(|p| now.to_view(then.to_page(p))).collect();
                    let hit: Vec<c_int> = items(p).iter().filter(|i| i.touched(&path, reach)).map(|i| i.index).collect();
                    match gone.iter_mut().find(|g| g.0 == page) {
                        Some(g) => g.1.extend(hit),
                        None => gone.push((page, hit)),
                    }
                }
                gone.retain(|g| !g.1.is_empty());
                if gone.is_empty() {
                    return Ok(None);
                }
                ("", self.without(id, gone, None))
            }
        }))
    }

    /// Takes marks away, and puts one in the place of the only one. Undone with the document as it was: what another
    /// program made can't be made again.
    fn without(&mut self, id: DocId, gone: Vec<(u32, Vec<c_int>)>, instead: Option<Mark>) -> Outcome {
        self.drop_pages(id);
        let before = self.snapshot(id)?;
        let done = (|| {
            let d = self.docs.get(&id).ok_or(PdfiumError::PageIndexOutOfBounds)?;
            for (page, all) in &gone {
                let mut p = d.doc.pages().get(*page as PdfPageIndex)?;
                p.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
                // The new one first: if it can't be made, nothing is lost.
                if let Some(mark) = &instead {
                    create(&p, mark)?;
                }
                remove(&p, all)?;
            }
            Ok(Shift::In(Vec::new()))
        })();
        let (step, _) = self.or_back(id, before, done)?;
        Ok((step, Changed::Pages(gone.into_iter().map(|g| g.0).collect())))
    }

    /// Puts something else into a mark that stays. Undone with what was there.
    pub(super) fn put_mark(&mut self, id: DocId, page: u32, index: c_int, state: State) -> Outcome {
        let d = self.docs.get(&id).ok_or(PdfiumError::PageIndexOutOfBounds)?;
        let mut p = d.doc.pages().get(page as PdfPageIndex)?;
        p.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
        let lie = Lie::of(&p)?;
        let a = Open::at(&p, index).ok_or_else(failed)?;
        let before = match &state {
            State::Own(_) => State::Own(a.read(&lie).ok_or_else(failed)?.0),
            State::Place(..) => State::Place(a.rect().ok_or_else(failed)?, a.ink()),
            State::Words(_) => State::Words(a.string("Contents")),
        };
        if let Err(e) = a.put(&state) {
            let _ = a.put(&before);
            return Err(e);
        }
        Ok((Step::Mark { page, index, state: before }, Changed::Pages(vec![page])))
    }
}
