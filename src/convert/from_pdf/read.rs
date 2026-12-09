//! What a page holds: its letters with their places and looks, lines, boxes, pictures and links.
//! Everything in points from the top left corner of the page as it is shown.

use std::{collections::HashMap, ptr::null_mut};

use pdfium_render::prelude::*;

pub type Rect = [f32; 4];
pub type Mat = [f32; 6];

/// Past these a page is cut short: it isn't a text any more.
const LETTERS: i32 = 150_000;
const PIECES: usize = 60_000;
const LINKS: usize = 5000;

const TEXT: i32 = 1;
const PATH: i32 = 2;
const IMAGE: i32 = 3;
const SHADING: i32 = 4;
const FORM: i32 = 5;

#[derive(Clone, Debug)]
pub struct Letter {
    pub c: char,
    /// Its place: as wide as the pen moves, as high as the font.
    pub b: Rect,
    /// Where it stands on its line.
    pub at: [f32; 2],
    pub base: f32,
    pub size: f32,
    pub face: u16,
    pub color: u32,
    /// Quarter turns clockwise, 9 for anything else.
    pub turn: u8,
    /// A space comes before it in the file.
    pub space: bool,
    /// One of `Page::links`, counted from 1.
    pub link: u16,
    pub under: bool,
    pub strike: bool,
    pub bold: bool,
}

#[derive(Default, Clone, Copy)]
pub struct Face {
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
}

/// The fonts of a whole document.
#[derive(Default)]
pub struct Faces {
    names: HashMap<(String, bool, bool), u16>,
    pub all: Vec<Face>,
}

/// A straight line along or down the page.
#[derive(Clone, Debug)]
pub struct Rule {
    pub flat: bool,
    pub at: f32,
    pub from: f32,
    pub to: f32,
}

#[derive(Clone, Debug)]
pub enum Target {
    Web(String),
    /// A page, and how far down it.
    Page(usize, f32),
}

pub struct Image {
    pub b: Rect,
    pub wide: u32,
    pub jpeg: Option<FPDF_PAGEOBJECT>,
}

#[derive(Default)]
pub struct Page {
    pub w: f32,
    pub h: f32,
    pub letters: Vec<Letter>,
    /// The letters are invisible: text someone's OCR put over a scan.
    pub hidden: bool,
    pub rules: Vec<Rule>,
    pub boxes: Vec<Rect>,
    /// Curves, slanted lines, shadings.
    pub shapes: Vec<Rect>,
    pub images: Vec<Image>,
    pub links: Vec<(Rect, Target)>,
}

fn mul(a: &Mat, b: &Mat) -> Mat {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn point(m: &Mat, x: f32, y: f32) -> [f32; 2] {
    [x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5]]
}

fn rect(m: &Mat, r: Rect) -> Rect {
    let p = [point(m, r[0], r[1]), point(m, r[2], r[1]), point(m, r[0], r[3]), point(m, r[2], r[3])];
    around(&p)
}

fn around(p: &[[f32; 2]]) -> Rect {
    p.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

pub fn cut(a: Rect, b: Rect) -> Rect {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

pub fn join(a: Rect, b: Rect) -> Rect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

pub fn area(r: Rect) -> f32 {
    (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0)
}

fn utf16(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())])
}

/// Text from the many PDFium functions that first want to be asked how long it is, in bytes.
pub fn text16(ask: impl Fn(*mut u16, u32) -> u32) -> String {
    let len = ask(null_mut(), 0) as usize;
    if !(3..=1 << 20).contains(&len) {
        return String::new();
    }
    let mut buf = vec![0u16; len.div_ceil(2)];
    ask(buf.as_mut_ptr(), (buf.len() * 2) as u32);
    utf16(&buf)
}

/// From the PDF's own coordinates to the page as it is shown, turned and cut.
pub fn view(page: &PdfPage) -> Option<Mat> {
    const S: f32 = 8.0;
    let (w, h) = ((page.width().value * S).round() as i32, (page.height().value * S).round() as i32);
    let b = page.bindings();
    let handle = b.get_handle_from_page(page);
    let probe = |x: f64, y: f64| {
        let (mut a, mut c) = (0, 0);
        let ok = unsafe { b.is_true(b.FPDF_PageToDevice(handle, 0, 0, w, h, 0, x, y, &mut a, &mut c)) };
        ok.then_some([a as f32 / S, c as f32 / S])
    };
    let (o, x, y) = (probe(0.0, 0.0)?, probe(1000.0, 0.0)?, probe(0.0, 1000.0)?);
    // PageToDevice rounds to whole pixels; the scale is always 1 here.
    let m = [x[0] - o[0], x[1] - o[1], y[0] - o[0], y[1] - o[1]].map(|v| (v / 1000.0).round());
    (m[0] * m[3] - m[1] * m[2] != 0.0).then_some([m[0], m[1], m[2], m[3], o[0], o[1]])
}

struct Walk<'a> {
    b: &'a dyn PdfiumLibraryBindings,
    out: &'a mut Page,
    left: usize,
}

impl Walk<'_> {
    fn clip(&self, obj: FPDF_PAGEOBJECT, m: &Mat) -> Option<Rect> {
        let b = self.b;
        let mut out: Option<Rect> = None;
        unsafe {
            let clip = b.FPDFPageObj_GetClipPath(obj);
            if clip.is_null() {
                return None;
            }
            for p in 0..b.FPDFClipPath_CountPaths(clip).min(8) {
                let mut points = Vec::new();
                for s in 0..b.FPDFClipPath_CountPathSegments(clip, p).min(200) {
                    let (mut x, mut y) = (0.0, 0.0);
                    if b.is_true(b.FPDFPathSegment_GetPoint(b.FPDFClipPath_GetPathSegment(clip, p, s), &mut x, &mut y)) {
                        points.push(point(m, x, y));
                    }
                }
                if points.len() > 1 {
                    let r = around(&points);
                    out = Some(out.map_or(r, |o| cut(o, r)));
                }
            }
        }
        out
    }

    fn object(&mut self, obj: FPDF_PAGEOBJECT, m: &Mat, seen: Rect, depth: u8) {
        if obj.is_null() || self.left == 0 {
            return;
        }
        self.left -= 1;
        let b = self.b;
        unsafe {
            let kind = b.FPDFPageObj_GetType(obj);
            if kind == TEXT {
                return;
            }
            let mut own = FS_MATRIX { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
            b.FPDFPageObj_GetMatrix(obj, &mut own);
            let m2 = mul(&[own.a, own.b, own.c, own.d, own.e, own.f], m);
            let seen = self.clip(obj, m).map_or(seen, |c| cut(c, seen));
            if area(seen) <= 0.0 {
                return;
            }
            match kind {
                PATH => self.path(obj, &m2, seen),
                IMAGE => {
                    let full = rect(&m2, [0.0, 0.0, 1.0, 1.0]);
                    let r = cut(full, seen);
                    let (mut w, mut h) = (0, 0);
                    b.FPDFImageObj_GetImagePixelSize(obj, &mut w, &mut h);
                    if area(r) > 0.0 && w > 0 {
                        let straight = m2[0] > 0.0 && m2[3] < 0.0 && m2[1].abs() + m2[2].abs() < 0.01 * m2[0];
                        let whole = area(r) > area(full) * 0.98;
                        // Shown smaller by its clip: as many dots per point as before.
                        let wide = (w as f32 * (r[2] - r[0]) / (full[2] - full[0]).max(0.1)) as u32;
                        let jpeg = (straight && whole && self.is_jpeg(obj)).then_some(obj);
                        self.out.images.push(Image { b: r, wide: wide.max(1), jpeg });
                    }
                }
                SHADING => {
                    let (mut x0, mut y0, mut x1, mut y1) = (0.0, 0.0, 0.0, 0.0);
                    if b.is_true(b.FPDFPageObj_GetBounds(obj, &mut x0, &mut y0, &mut x1, &mut y1)) {
                        self.out.shapes.push(cut(rect(m, [x0, y0, x1, y1]), seen));
                    }
                }
                FORM if depth < 8 => {
                    for i in 0..b.FPDFFormObj_CountObjects(obj).max(0) {
                        self.object(b.FPDFFormObj_GetObject(obj, i as _), &m2, seen, depth + 1);
                    }
                }
                _ => {}
            }
        }
    }

    fn is_jpeg(&self, obj: FPDF_PAGEOBJECT) -> bool {
        let mut name = [0u8; 16];
        unsafe {
            if self.b.FPDFImageObj_GetImageFilterCount(obj) != 1 {
                return false;
            }
            self.b.FPDFImageObj_GetImageFilter(obj, 0, name.as_mut_ptr().cast(), 16);
        }
        name.starts_with(b"DCT")
    }

    fn path(&mut self, obj: FPDF_PAGEOBJECT, m: &Mat, seen: Rect) {
        let b = self.b;
        let (mut fill, mut stroke) = (0, 0);
        let mut c = [0u32; 4];
        let mut points: Vec<[f32; 2]> = Vec::new();
        let mut curved = false;
        unsafe {
            b.FPDFPath_GetDrawMode(obj, &mut fill, &mut stroke);
            let stroke = b.is_true(stroke);
            let [r, g, bl, a] = &mut c;
            b.FPDFPageObj_GetFillColor(obj, r, g, bl, a);
            let fill = fill != 0 && c[3] > 8 && c[..3].iter().any(|&v| v < 250);
            if !fill && !stroke {
                return;
            }
            for i in 0..b.FPDFPath_CountSegments(obj).min(20_000) {
                let s = b.FPDFPath_GetPathSegment(obj, i);
                let (mut x, mut y) = (0.0, 0.0);
                if self.left == 0 || !b.is_true(b.FPDFPathSegment_GetPoint(s, &mut x, &mut y)) {
                    break;
                }
                // 0 is a line, 1 a curve, 2 a new start.
                let kind = b.FPDFPathSegment_GetType(s);
                if kind == 2 && !points.is_empty() {
                    self.piece(&points, curved, fill, stroke, seen);
                    points.clear();
                    curved = false;
                }
                curved |= kind == 1;
                points.push(point(m, x, y));
                if b.is_true(b.FPDFPathSegment_GetClose(s)) {
                    points.push(points[0]);
                }
            }
            self.piece(&points, curved, fill, stroke, seen);
        }
    }

    fn piece(&mut self, p: &[[f32; 2]], curved: bool, fill: bool, stroke: bool, seen: Rect) {
        self.left = self.left.saturating_sub(1);
        if p.len() < 2 || p.iter().flatten().any(|v| !v.is_finite()) {
            return;
        }
        let full = around(p);
        let r = [full[0].max(seen[0]), full[1].max(seen[1]), full[2].min(seen[2]), full[3].min(seen[3])];
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        if w < 0.0 || h < 0.0 {
            return;
        }
        let out = &mut *self.out;
        let flat = |at, from, to| Rule { flat: true, at, from, to };
        let tall = |at, from, to| Rule { flat: false, at, from, to };
        if h <= 3.0 && w > 3.0 && w > h * 3.0 {
            return out.rules.push(flat((r[1] + r[3]) / 2.0, r[0], r[2]));
        }
        if w <= 3.0 && h > 3.0 && h > w * 3.0 {
            return out.rules.push(tall((r[0] + r[2]) / 2.0, r[1], r[3]));
        }
        let straight = !curved && p.windows(2).all(|s| (s[0][0] - s[1][0]).abs() < 0.7 || (s[0][1] - s[1][1]).abs() < 0.7);
        if !straight {
            return out.shapes.push(r);
        }
        if w < 3.0 || h < 3.0 {
            return;
        }
        if fill {
            out.boxes.push(r);
        } else if stroke {
            for s in p.windows(2) {
                let (a, b) = (s[0], s[1]);
                if (a[1] - b[1]).abs() < 0.7 && (a[0] - b[0]).abs() > 3.0 {
                    out.rules.push(flat(a[1], a[0].min(b[0]), a[0].max(b[0])));
                } else if (a[0] - b[0]).abs() < 0.7 && (a[1] - b[1]).abs() > 3.0 {
                    out.rules.push(tall(a[0], a[1].min(b[1]), a[1].max(b[1])));
                }
            }
        }
    }
}

/// Marked by the program that made the PDF as a running head or page number.
unsafe fn running(b: &dyn PdfiumLibraryBindings, obj: FPDF_PAGEOBJECT) -> bool {
    unsafe {
        (0..b.FPDFPageObj_CountMarks(obj).clamp(0, 8)).any(|i| {
            let mark = b.FPDFPageObj_GetMark(obj, i as _);
            let (mut buf, mut len) = ([0u16; 32], 0);
            b.FPDFPageObjMark_GetName(mark, buf.as_mut_ptr(), 64, &mut len);
            if utf16(&buf) != "Artifact" {
                return false;
            }
            let mut buf = [0u16; 32];
            b.FPDFPageObjMark_GetParamStringValue(mark, "Type", buf.as_mut_ptr(), 64, &mut len);
            utf16(&buf) == "Pagination"
        })
    }
}

impl Faces {
    unsafe fn of(&mut self, b: &dyn PdfiumLibraryBindings, obj: FPDF_PAGEOBJECT, slant: bool, outlined: bool) -> u16 {
        let (mut buf, mut flags, mut weight) = ([0u8; 200], 0, 0);
        unsafe {
            let font = b.FPDFTextObj_GetFont(obj);
            if !font.is_null() {
                b.FPDFFont_GetBaseFontName(font, buf.as_mut_ptr().cast(), buf.len());
                flags = b.FPDFFont_GetFlags(font);
                weight = b.FPDFFont_GetWeight(font);
            }
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let name = String::from_utf8_lossy(&buf[..end]).into_owned();
        let key = (name, slant, outlined);
        if let Some(i) = self.names.get(&key) {
            return *i;
        }
        let face = face(&key.0, flags, weight, slant, outlined);
        if self.all.len() >= u16::MAX as usize {
            return 0;
        }
        self.all.push(face);
        self.names.insert(key, self.all.len() as u16 - 1);
        self.all.len() as u16 - 1
    }
}

pub fn face(name: &str, flags: i32, weight: i32, slant: bool, outlined: bool) -> Face {
    // "ABCDEF+Name": part of a font.
    let name = name.split_once('+').map_or(name, |(a, n)| if a.len() == 6 { n } else { name });
    let low = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    let tex = |words: &[&str]| words.iter().any(|w| low.starts_with(w));
    let nameless = low.len() < 4 || has(&["cidfont"]);
    Face {
        bold: outlined
            || has(&["bold", "black", "heavy", "demi", "-medi", "extrabd", "semibd", "gothicb"])
            || tex(&["cmbx", "sfbx", "cmb1", "ecbx"])
            || low.ends_with("-w6")
            || low.ends_with("-w7")
            || low.ends_with("-w8")
            || flags & 1 << 18 != 0
            || nameless && weight >= 700,
        italic: slant || flags & 1 << 6 != 0 || has(&["italic", "oblique", "-ital", "slanted"]) || tex(&["cmti", "sfti", "cmsl", "cmmi", "ecti"]),
        mono: (flags & 1 != 0 || has(&["courier", "consol", "mono", "menlo", "typewriter", "sourcecode", "firacode"]) || tex(&["cmtt", "sftt", "ectt"]))
            && !has(&["gothic", "mincho", "ming", "song", "hei", "kai", "batang", "gulim", "dotum", "ゴシック", "明朝", "monotype"])
            && low.is_ascii(),
    }
}

/// One letter for another that only looks different, and several for a ligature.
pub fn clean(c: char, out: &mut impl FnMut(char)) {
    const KANGXI: &str = "一丨丶丿乙亅二亠人儿入八冂冖冫几凵刀力勹匕匚匸十卜卩厂厶又口囗土士夂夊夕大女子宀寸小尢尸屮山巛工己巾干幺广廴廾弋弓彐彡彳心戈戶手支攴文斗斤方无日曰月木欠止歹殳毋比毛氏气水火爪父爻爿片牙牛犬玄玉瓜瓦甘生用田疋疒癶白皮皿目矛矢石示禸禾穴立竹米糸缶网羊羽老而耒耳聿肉臣自至臼舌舛舟艮色艸虍虫血行衣襾見角言谷豆豕豸貝赤走足身車辛辰辵邑酉釆里金長門阜隶隹雨靑非面革韋韭音頁風飛食首香馬骨高髟鬥鬯鬲鬼魚鳥鹵鹿麥麻黃黍黑黹黽鼎鼓鼠鼻齊齒龍龜龠";
    const RADICALS: &str = "⺟母⺠民⺡氵⺢水⺩王⺫目⺬示⺮竹⺯糸⺲罒⺼月⺾艹⻁虎⻂衣⻄西⻆角⻑長⻘青⻝食⻟飠⻣骨⻤鬼⻨麦⻩黄⻫斉⻭歯⻯竜⻲亀⻍辶⻌辶";
    const UPRIGHT: &str = "︐，︑、︒。︓：︔；︕！︖？︗〖︘〗︙…︰‥︱―︲–︳＿︵（︶）︷｛︸｝︹〔︺〕︻【︼】︽《︾》︿〈﹀〉﹁「﹂」﹃『﹄』﹇［﹈］";
    let pair = |list: &str| {
        let mut it = list.chars();
        while let (Some(a), Some(b)) = (it.next(), it.next()) {
            if a == c {
                return b;
            }
        }
        c
    };
    match c {
        'ﬀ' => "ff".chars().for_each(out),
        'ﬁ' => "fi".chars().for_each(out),
        'ﬂ' => "fl".chars().for_each(out),
        'ﬃ' => "ffi".chars().for_each(out),
        'ﬄ' => "ffl".chars().for_each(out),
        'ﬅ' | 'ﬆ' => "st".chars().for_each(out),
        '\u{2f00}'..='\u{2fd5}' => out(KANGXI.chars().nth(c as usize - 0x2f00).unwrap_or(c)),
        '\u{2e80}'..='\u{2eff}' => out(pair(RADICALS)),
        '\u{fe10}'..='\u{fe48}' => out(pair(UPRIGHT)),
        // Symbol and Wingdings put their signs here.
        '\u{f0b7}' | '\u{f0a8}' | '\u{f06c}' | '\u{f09f}' => out('•'),
        '\u{f0a7}' | '\u{f06e}' | '\u{f0a0}' => out('▪'),
        '\u{f0d8}' | '\u{f0e0}' => out('➢'),
        '\u{f0fc}' => out('✓'),
        '\u{f076}' => out('❖'),
        '\u{f02d}' => out('-'),
        '\u{e000}'..='\u{f8ff}' => {}
        // PDFium's sign for a word split at the end of a line.
        '\u{2}' => out('-'),
        // A soft hyphen that is drawn is a hyphen. Some programs mix these up.
        '\u{ad}' | '\u{2010}' | '\u{2011}' => out('-'),
        '\u{37e}' => out(';'),
        c if c.is_control() => {}
        '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{feff}' | '\u{fffc}'..='\u{ffff}' => {}
        c => out(c),
    }
}

/// Reads a page. The second answer is the share of letters that couldn't be told.
pub fn page(page: &PdfPage, m: &Mat, links: Vec<(Rect, Target)>, faces: &mut Faces) -> Option<(Page, f32)> {
    let b = page.bindings();
    let handle = b.get_handle_from_page(page);
    let mut out = Page { w: page.width().value.max(1.0), h: page.height().value.max(1.0), links, ..Default::default() };
    if !(out.w < 100_000.0 && out.h < 100_000.0) {
        return None;
    }
    let sheet = [0.0, 0.0, out.w, out.h];
    unsafe {
        let mut walk = Walk { b, out: &mut out, left: PIECES };
        for i in 0..b.FPDFPage_CountObjects(handle).max(0) {
            walk.object(b.FPDFPage_GetObject(handle, i), m, sheet, 0);
        }
    }
    let bad = letters(b, handle, m, &mut out, faces);
    Some((out, bad))
}

fn letters(b: &dyn PdfiumLibraryBindings, page: FPDF_PAGE, m: &Mat, out: &mut Page, faces: &mut Faces) -> f32 {
    let (mut shown, mut hidden): (Vec<Letter>, Vec<Letter>) = Default::default();
    let (mut bad, mut all) = (0.0, 0.0);
    // How high the letters of a font really are, for fonts that give a wrong size.
    let mut heights: HashMap<u16, Vec<f32>> = HashMap::new();
    unsafe {
        let text = b.FPDFText_LoadPage(page);
        if text.is_null() {
            return 0.0;
        }
        let mut last = null_mut();
        let (mut face, mut color, mut unseen, mut skip) = (0, 0, false, false);
        let mut slanted = false;
        let mut space = false;
        let mut high = 0u32;
        for i in 0..b.FPDFText_CountChars(text).min(LETTERS) {
            let code = b.FPDFText_GetUnicode(text, i);
            if (0xd800..0xdc00).contains(&code) {
                high = code;
                continue;
            }
            let code = if (0xdc00..0xe000).contains(&code) && high != 0 { 0x10000 + ((high - 0xd800) << 10) + (code - 0xdc00) } else { code };
            high = 0;
            let c = char::from_u32(code).unwrap_or('\u{fffd}');
            if code != 2 && b.FPDFText_IsGenerated(text, i) == 1 {
                // PDFium's own guess, good where a letter leans over the gap.
                space |= c == ' ';
                continue;
            }
            if c.is_whitespace() {
                space = true;
                continue;
            }
            let mut f = FS_MATRIX { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
            b.FPDFText_GetMatrix(text, i, &mut f);
            let f = mul(&[f.a, f.b, f.c, f.d, 0.0, 0.0], &[m[0], m[1], m[2], m[3], 0.0, 0.0]);
            let obj = b.FPDFText_GetTextObject(text, i);
            let (along, up) = (f[0].hypot(f[1]), f[2].hypot(f[3]));
            let lean = (f[0] * f[2] + f[1] * f[3]).abs() > 0.12 * along * up;
            let same = obj == last;
            if (!same || lean != slanted) && !obj.is_null() {
                last = obj;
                slanted = lean;
                let mode = b.FPDFTextObj_GetTextRenderMode(obj);
                unseen = mode == 3 || mode == 7;
                skip = running(b, obj);
                face = faces.of(b, obj, lean, mode == 2);
                let (mut r, mut g, mut bl, mut a) = (0, 0, 0, 0);
                b.FPDFText_GetFillColor(text, i, &mut r, &mut g, &mut bl, &mut a);
                color = (r & 255) << 16 | (g & 255) << 8 | bl & 255;
            }
            if skip {
                continue;
            }
            all += 1.0;
            if c == '\u{fffd}' || code == 0 || c.is_control() && code != 2 || (0xe000..0xf000).contains(&code) || b.FPDFText_HasUnicodeMapError(text, i) == 1 {
                bad += 1.0;
            }
            let mut loose = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            let (mut x, mut y) = (0.0, 0.0);
            b.FPDFText_GetLooseCharBox(text, i, &mut loose);
            b.FPDFText_GetCharOrigin(text, i, &mut x, &mut y);
            let place = rect(m, [loose.left, loose.bottom, loose.right, loose.top]);
            let at = point(m, x as f32, y as f32);
            let size = b.FPDFText_GetFontSize(text, i) as f32 * up;
            if !place.iter().chain(&at).chain([&size]).all(|v| v.is_finite()) || size <= 0.0 || size > 5000.0 {
                continue;
            }
            let mid = [(place[0] + place[2]) / 2.0, (place[1] + place[3]) / 2.0];
            if mid[0] < 0.0 || mid[1] < 0.0 || mid[0] > out.w || mid[1] > out.h {
                continue;
            }
            let angle = f[1].atan2(f[0]).to_degrees();
            let turn = match angle {
                a if a.abs() < 12.0 => 0,
                a if (a - 90.0).abs() < 12.0 => 1,
                a if a.abs() > 168.0 => 2,
                a if (a + 90.0).abs() < 12.0 => 3,
                _ => 9,
            };
            if c.is_alphanumeric() {
                let h = heights.entry(face).or_default();
                let (mut l, mut r, mut bo, mut t) = (0.0, 0.0, 0.0, 0.0);
                if h.len() < 60 && b.is_true(b.FPDFText_GetCharBox(text, i, &mut l, &mut r, &mut bo, &mut t)) {
                    let tight = rect(m, [l as f32, bo as f32, r as f32, t as f32]);
                    h.push(if turn % 2 == 1 { tight[2] - tight[0] } else { tight[3] - tight[1] } / size);
                }
            }
            let link = out.links.iter().position(|(r, _)| mid[0] > r[0] && mid[0] < r[2] && mid[1] > r[1] && mid[1] < r[3]).map_or(0, |i| i as u16 + 1);
            let letter = Letter { c, b: place, at, base: 0.0, size, face, color, turn, space, link, under: false, strike: false, bold: false };
            space = false;
            let to = if unseen { &mut hidden } else { &mut shown };
            let mut from = to.len();
            // The other letters of a ligature come with the place of the first.
            while from > 0 && same && to[from - 1].at == at && to.len() - from < 4 {
                from -= 1;
            }
            clean(c, &mut |c| to.push(Letter { c, ..letter.clone() }));
            let n = to.len() - from;
            for (k, l) in to[from..].iter_mut().enumerate() {
                if n > 1 {
                    let (a, b) = (turn as usize % 2, turn as usize % 2 + 2);
                    let (k, w) = (if turn == 2 || turn == 3 { n - 1 - k } else { k }, place[b] - place[a]);
                    l.b[a] = place[a] + w * k as f32 / n as f32;
                    l.b[b] = place[a] + w * (k + 1) as f32 / n as f32;
                }
                l.space &= k == 0;
            }
        }
        b.FPDFText_ClosePage(text);
    }
    out.hidden = hidden.len() > 20 && hidden.len() > shown.len() * 4;
    out.letters = if out.hidden { hidden } else { shown };
    for l in &mut out.letters {
        let Some(h) = heights.get_mut(&l.face) else { continue };
        if h.len() >= 5 {
            h.sort_by(f32::total_cmp);
            let mid = h[h.len() / 2];
            if !(0.25..1.25).contains(&mid) && mid > 0.0 {
                l.size *= mid / 0.6;
            }
        }
    }
    overhang(&mut out.letters);
    if all == 0.0 { 0.0 } else { bad / all }
}

/// An f reaches over the space after it. What counts is how far the pen moves, as seen where the
/// next letter starts.
fn overhang(l: &mut [Letter]) {
    let twin: Vec<bool> = (0..l.len()).map(|i| i > 0 && l[i - 1].at == l[i].at || l.get(i + 1).is_some_and(|n| n.at == l[i].at)).collect();
    let plain = |l: &Letter| l.turn == 0 && l.c.is_alphabetic() && (l.c as u32) < 0x2000 && (l.b[0] - l.at[0]).abs() < 0.4 * l.size;
    let mut moves: HashMap<(u16, char), f32> = HashMap::new();
    for (p, _) in l.windows(2).zip(&twin).filter(|(_, t)| !**t).filter(|(p, _)| plain(&p[0]) && plain(&p[1]) && p[0].face == p[1].face && p[0].at[1] == p[1].at[1] && !p[1].space) {
        let d = (p[1].at[0] - p[0].at[0]) / p[0].size;
        if d > 0.1 && d * p[0].size < p[0].b[2] - p[0].at[0] + 0.01 {
            moves.entry((p[0].face, p[0].c)).and_modify(|m| *m = m.max(d)).or_insert(d);
        }
    }
    for (l, _) in l.iter_mut().zip(&twin).filter(|(l, t)| !**t && plain(l)) {
        l.b[0] = l.b[0].max(l.at[0]);
        if let Some(d) = moves.get(&(l.face, l.c)) {
            l.b[2] = l.b[2].min(l.at[0] + d * l.size);
        }
    }
}

pub fn links(doc: &PdfDocument, page: &PdfPage, m: &Mat) -> Vec<(Rect, Target)> {
    let b = page.bindings();
    let (d, page) = (b.get_handle_from_document(doc), b.get_handle_from_page(page));
    let mut out = Vec::new();
    let (mut pos, mut link) = (0, null_mut());
    unsafe {
        while out.len() < LINKS && b.is_true(b.FPDFLink_Enumerate(page, &mut pos, &mut link)) {
            let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            if !b.is_true(b.FPDFLink_GetAnnotRect(link, &mut r)) {
                continue;
            }
            let action = b.FPDFLink_GetAction(link);
            let mut dest = b.FPDFLink_GetDest(d, link);
            // 1 goes to a place in this file, 3 to a web address.
            let kind = if action.is_null() { 0 } else { b.FPDFAction_GetType(action) };
            let target = if kind == 3 {
                let mut buf = [0u8; 2048];
                b.FPDFAction_GetURIPath(d, action, buf.as_mut_ptr().cast(), buf.len() as _);
                let url = String::from_utf8_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]).trim().to_string();
                let low = url.to_ascii_lowercase();
                ["http://", "https://", "mailto:"].iter().any(|s| low.starts_with(s)).then_some(Target::Web(url))
            } else {
                if dest.is_null() && kind == 1 {
                    dest = b.FPDFAction_GetDest(d, action);
                }
                place(b, d, dest)
            };
            if let Some(t) = target {
                out.push((rect(m, [r.left, r.bottom, r.right, r.top]), t));
            }
        }
    }
    out
}

/// The page a link or bookmark leads to. How far down is right for pages that aren't turned.
pub unsafe fn place(b: &dyn PdfiumLibraryBindings, doc: FPDF_DOCUMENT, dest: FPDF_DEST) -> Option<Target> {
    unsafe {
        if dest.is_null() {
            return None;
        }
        let page = usize::try_from(b.FPDFDest_GetDestPageIndex(doc, dest)).ok()?;
        let (mut hx, mut hy, mut hz, mut x, mut y, mut z) = (0, 0, 0, 0.0, 0.0, 0.0);
        let ok = b.is_true(b.FPDFDest_GetLocationInPage(dest, &mut hx, &mut hy, &mut hz, &mut x, &mut y, &mut z)) && b.is_true(hy);
        let mut size = FS_SIZEF { width: 0.0, height: 0.0 };
        b.FPDF_GetPageSizeByIndexF(doc, page as _, &mut size);
        Some(Target::Page(page, if ok && y.is_finite() { (size.height - y).clamp(0.0, size.height.max(0.0)) } else { 0.0 }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_and_letters() {
        assert!(face("ABCDEF+Times-Bold", 0, 400, false, false).bold);
        assert!(face("CMTI10", 0, 400, false, false).italic);
        assert!(face("Consolas", 0, 400, false, false).mono);
        assert!(!face("MS-Gothic", 1, 400, false, false).mono);
        let plain = |s: &str| {
            let mut out = String::new();
            s.chars().for_each(|c| clean(c, &mut |c| out.push(c)));
            out
        };
        assert_eq!(plain("\u{fb01}n well\u{ad}known\u{37e} ⼈ ︒"), "fin well-known; 人 。");
    }
}
