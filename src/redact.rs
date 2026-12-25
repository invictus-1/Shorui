//! Redaction: what lies under a mark is taken out of the file, not only covered. Text, the covered part of pictures and
//! drawings, notes, links and form fields go, and so does what tells the same elsewhere: descriptions for screen
//! readers, small previews, bookmarks. The file is written anew, so nothing older stays in it (pdf_file.rs).
//!
//! It never guesses. Where a page has something this can't cut safely, it asks for a picture of the page instead
//! (`Fail::Pictures`), and the worker (render.rs) looks at every result with PDFium before it counts.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

use super::pdf_file::{DEEP, Data, Dict, File, Obj, Reader, packed, write};

/// Left, bottom, right and top, in the page's own directions.
pub type Mark = [f64; 4];
/// As a PDF writes it: `x' = a x + c y + e`, `y' = b x + d y + f`.
type Matrix = [f64; 6];

/// A page as a picture, with black where the marks are.
pub struct Picture {
    pub wide: usize,
    pub high: usize,
    /// Red, green and blue of every dot.
    pub rgb: Vec<u8>,
    /// Where it lies on the page.
    pub place: Matrix,
}

#[derive(Debug, PartialEq)]
pub enum Fail {
    /// These pages have to become pictures, and why.
    Pictures(Vec<(usize, &'static str)>),
    /// The file isn't built in a way this understands. Nothing can be promised.
    Refused(&'static str),
}

/// How wide the letters of one of the fonts every reader has are, in thousandths, by their code.
pub type Widths<'a> = &'a dyn Fn(&str) -> Option<Vec<f64>>;

/// `file`: as PDFium writes it. `marks`: for each page. `pictures`: of pages that need one. `said`: the words under the
/// marks, to be looked for in the file's title, its bookmarks, links and descriptions. `keep_maker`: who made the file, and
/// with which program, stays.
pub fn redact(file: Vec<u8>, marks: &BTreeMap<usize, Vec<Mark>>, pictures: &BTreeMap<usize, Picture>, said: &[String], widths: Widths, keep_maker: bool) -> Result<Vec<u8>, Fail> {
    let file = File::read(file).ok_or(Fail::Refused("not read"))?;
    let pages = file.pages().ok_or(Fail::Refused("no pages"))?;
    let mut w = Work { f: file, widths, doomed: HashSet::new(), gone: HashSet::new(), hit: HashMap::new(), fonts: HashMap::new(), marks: Vec::new(), numbers: HashSet::new(), kept: HashSet::new(), emptied: HashSet::new(), told: Vec::new() };
    let mut need = Vec::new();
    for (&k, marks) in marks {
        let page = *pages.get(k).ok_or(Fail::Refused("no such page"))?;
        w.marks = marks.clone();
        w.numbers.clear();
        w.kept.clear();
        w.emptied.clear();
        let done = match pictures.get(&k) {
            Some(p) => {
                w.picture(page, p);
                None
            }
            None => match w.page(page) {
                Ok(()) => Some(std::mem::take(&mut w.numbers)),
                Err(why) => {
                    need.push((k, why));
                    continue;
                }
            },
        };
        w.hit.insert(page, done);
        w.notes(page)?;
        if let Some(d) = w.f.all.get_mut(&page).and_then(Obj::dict_mut) {
            // A small preview, and what other programs keep there for themselves.
            d.strip(&["Thumb", "PieceInfo", "Metadata", "LastModified", "AF"]);
        }
    }
    if !need.is_empty() {
        return Err(Fail::Pictures(need));
    }
    w.let_go(&pages)?;
    w.descriptions()?;
    let said = [said, &w.told].concat();
    let said = Said::new(&said);
    w.titles(&said);
    w.elsewhere(&said);
    if !keep_maker {
        w.makers();
    }
    w.leave_out(&pages);
    w.forget_gone();
    let out = w.f.write();
    if out.is_empty() { Err(Fail::Refused("not written")) } else { Ok(out) }
}

/// What a page can show by name.
const LISTS: [&str; 6] = ["XObject", "Properties", "Pattern", "Font", "ExtGState", "Shading"];

/// The objects this one names itself.
fn refs(o: &Obj, into: &mut Vec<u32>) {
    match o {
        Obj::Ref(n) => into.push(*n),
        Obj::Arr(a) => a.iter().for_each(|o| refs(o, into)),
        Obj::Dict(d) => d.0.iter().for_each(|(_, o)| refs(o, into)),
        _ => {}
    }
}

struct Work<'a> {
    f: File,
    widths: Widths<'a>,
    /// Pictures and drawings that were replaced. Pages that list them without showing them let go of them.
    doomed: HashSet<u32>,
    /// Notes and fields that are gone.
    gone: HashSet<u32>,
    /// For each page the numbers of the marked parts something was taken from. None: all.
    hit: HashMap<u32, Option<HashSet<i64>>>,
    fonts: HashMap<u32, Rc<Font>>,
    /// Of the page at work.
    marks: Vec<Mark>,
    numbers: HashSet<i64>,
    /// The fonts it still has letters of, and those that lost some.
    kept: HashSet<u32>,
    emptied: HashSet<u32>,
    /// What the file itself says that something it lost was.
    told: Vec<String>,
}

fn then(a: &Matrix, b: &Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn at(m: &Matrix, [x, y]: [f64; 2]) -> [f64; 2] {
    [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]
}

fn back(m: &Matrix) -> Option<Matrix> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-12 || !det.is_finite() {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(m[4] * a + m[5] * c), -(m[4] * b + m[5] * d)])
}

/// The upright box around some points.
fn around(points: impl IntoIterator<Item = [f64; 2]>) -> Mark {
    points.into_iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, [x, y]| [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)])
}

fn box_of(m: &Matrix, [l, b, r, t]: Mark) -> Mark {
    around([[l, b], [r, b], [r, t], [l, t]].map(|p| at(m, p)))
}

fn touch(a: &Mark, b: &Mark) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

fn nums<const N: usize>(args: &[Obj]) -> Option<[f64; N]> {
    let from = args.len().checked_sub(N)?;
    let mut out = [0.0; N];
    for (o, a) in out.iter_mut().zip(&args[from..]) {
        *o = a.num()?;
    }
    Some(out)
}

fn four(o: Option<&Obj>, f: &File) -> Option<Mark> {
    let a: Vec<f64> = o?.arr()?.iter().filter_map(|o| f.follow(o).num()).collect();
    let [a, b, c, d] = a[..] else { return None };
    Some([a.min(c), b.min(d), a.max(c), b.max(d)])
}

fn matrix(o: Option<&Obj>, f: &File) -> Matrix {
    let a: Vec<f64> = o.and_then(Obj::arr).unwrap_or(&[]).iter().filter_map(|o| f.follow(o).num()).collect();
    a.try_into().unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
}

fn say(out: &mut Vec<u8>, n: f64) {
    out.extend(format!("{} ", n as f32).bytes());
}

enum Kind {
    /// One byte a letter.
    Plain(Vec<f64>),
    /// Two bytes, or what the font says.
    Wide { codes: Codes, widths: HashMap<u32, f64>, other: f64, down: Option<Down> },
    /// Letters drawn by the file itself: they could be anything.
    Drawn(Vec<f64>, Matrix),
}

/// Text from top to bottom: how far each letter goes down, and where it is hung up.
struct Down {
    other: [f64; 2],
    own: HashMap<u32, [f64; 3]>,
}

enum Codes {
    Two,
    /// How many bytes, from and to; and the letter of each code.
    Own(Vec<(usize, u32, u32)>, Vec<(u32, u32, u32)>),
}

/// Notes that hold something of their own to open or to play.
const MEDIA: [&str; 6] = ["FileAttachment", "Sound", "Movie", "Screen", "RichMedia", "3D"];

/// Stands in for a font that is gone, where a page still names it.
fn any_font() -> Obj {
    let mut d = Dict::default();
    [("Type", "Font"), ("Subtype", "Type1"), ("BaseFont", "Helvetica")].iter().for_each(|(k, v)| d.set(k, Obj::Name(v.as_bytes().to_vec())));
    Obj::Dict(d)
}

struct Font {
    kind: Kind,
    /// The objects it is made of.
    from: Vec<u32>,
}

struct Letter {
    bytes: usize,
    code: u32,
    /// How far the next one is, and the box it is in; for a size of 1.
    on: f64,
    area: Mark,
}

impl Font {
    fn letters(&self, s: &[u8]) -> Result<Vec<Letter>, &'static str> {
        // From the lowest tail to the highest letter, as fonts usually are.
        let upright = |w: f64| if w.abs() < 0.01 { [-0.4, -0.22, 0.4, 0.75] } else { [w.min(0.0), -0.22, w.max(0.0), 0.75] };
        Ok(match &self.kind {
            Kind::Plain(w) => s.iter().map(|c| w[*c as usize] / 1000.0).zip(s).map(|(w, c)| Letter { bytes: 1, code: u32::from(*c), on: w, area: upright(w) }).collect(),
            Kind::Drawn(w, m) => s.iter().map(|c| w[*c as usize] * m[0]).zip(s).map(|(w, c)| Letter { bytes: 1, code: u32::from(*c), on: w, area: upright(w) }).collect(),
            Kind::Wide { codes, widths, other, down } => {
                let (mut out, mut k) = (Vec::new(), 0);
                while k < s.len() {
                    let (bytes, code, letter) = codes.next(&s[k..]).ok_or("a code its font doesn't have")?;
                    k += bytes;
                    let w = widths.get(&letter).unwrap_or(other) / 1000.0;
                    out.push(match down {
                        None => Letter { bytes, code, on: w, area: upright(w) },
                        Some(d) => {
                            let [on, x, y] = d.own.get(&letter).copied().unwrap_or([d.other[1], w * 500.0, d.other[0]]).map(|v| v / 1000.0);
                            Letter { bytes, code, on, area: [-x, -y - 0.12, w - x, 0.88 - y] }
                        }
                    });
                }
                out
            }
        })
    }
}

impl Codes {
    /// How many bytes the next code has, the code and its letter.
    fn next(&self, s: &[u8]) -> Option<(usize, u32, u32)> {
        match self {
            Codes::Two => {
                let c = u32::from(s[0]) << 8 | u32::from(*s.get(1)?);
                Some((2, c, c))
            }
            Codes::Own(sizes, letters) => (1..=s.len().min(4)).find_map(|n| {
                let c = s[..n].iter().fold(0, |c, b| c << 8 | u32::from(*b));
                // Every byte on its own has to be inside.
                let fits = |a: u32, z: u32| (0..n).all(|k| { let b = |v: u32| v >> (8 * k) & 255; b(a) <= b(c) && b(c) <= b(z) });
                sizes.iter().any(|&(m, a, z)| m == n && fits(a, z)).then(|| (n, c, letters.iter().rev().find(|l| l.0 <= c && c <= l.1).map_or(0, |l| l.2 + c - l.0)))
            }),
        }
    }
}

#[derive(Clone)]
struct State {
    m: Matrix,
    font: Option<Rc<Font>>,
    size: f64,
    /// Space between letters, and more of it between words.
    letter: f64,
    word: f64,
    wide: f64,
    lead: f64,
    rise: f64,
    /// How text is drawn: 3 not at all, from 4 on what comes later is seen through it.
    how: i64,
    /// Filled or drawn with something that may show anything: a pattern of small drawings.
    pattern: [bool; 2],
}

/// A part of a path, in the directions it is written in.
#[derive(Clone, Copy)]
enum Piece {
    Line([f64; 2]),
    Curve([f64; 2], [f64; 2], [f64; 2]),
}

struct Shape {
    start: [f64; 2],
    pieces: Vec<Piece>,
    closed: bool,
}

/// A stretch the page marks as belonging together: where its beginning was written, what is to stand there if something
/// in it goes, its number, whether something went, and whether nothing at all is drawn in it.
struct Stretch {
    from: usize,
    to: usize,
    new: Option<Vec<u8>>,
    number: Option<i64>,
    cut: bool,
    empty: bool,
    text: Option<String>,
}

struct Drawn {
    out: Vec<u8>,
    names: Dict,
    changed: bool,
}

impl Work<'_> {
    /// Cuts what one page draws.
    fn page(&mut self, page: u32) -> Result<(), &'static str> {
        let names = self.f.inherited(page, "Resources").and_then(Obj::dict).cloned().unwrap_or_default();
        let draws = self.draws(page)?;
        let state = State { m: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], font: None, size: 0.0, letter: 0.0, word: 0.0, wide: 1.0, lead: 0.0, rise: 0.0, how: 0, pattern: [false; 2] };
        let done = self.draw(&draws, names, state, 0)?;
        let mut out = b"q\n".to_vec();
        out.extend(done.out);
        out.extend(b"\nQ\n");
        self.boxes(&mut out);
        let stream = packed(Dict::default(), &out);
        let n = self.f.add(stream);
        let d = self.f.all.get_mut(&page).and_then(Obj::dict_mut).ok_or("no page")?;
        d.set("Contents", Obj::Ref(n));
        d.set("Resources", Obj::Dict(done.names));
        Ok(())
    }

    /// Black where the marks are.
    fn boxes(&self, out: &mut Vec<u8>) {
        out.extend(b"q 0 g\n");
        for [l, b, r, t] in &self.marks {
            [*l, *b, r - l, t - b].iter().for_each(|n| say(out, *n));
            out.extend(b"re\n");
        }
        out.extend(b"f Q\n");
    }

    fn draws(&self, page: u32) -> Result<Vec<u8>, &'static str> {
        let d = self.f.all.get(&page).and_then(Obj::dict).ok_or("no page")?;
        let parts = match self.f.get(d, "Contents") {
            None => return Ok(Vec::new()),
            Some(Obj::Arr(a)) => a.clone(),
            Some(o) => vec![o.clone()],
        };
        let mut out = Vec::new();
        for p in &parts {
            match self.f.follow(p) {
                Obj::Null => {}
                o => out.extend(self.f.plain(o).ok_or("not unpacked")?),
            }
            out.push(b'\n');
        }
        Ok(out)
    }

    /// Puts a picture in place of all a page draws.
    fn picture(&mut self, page: u32, p: &Picture) {
        let old = self.f.inherited(page, "Resources").and_then(Obj::dict).cloned().unwrap_or_default();
        self.doom_all(&old, 0);
        let grey = p.rgb.chunks_exact(3).all(|c| c[0] == c[1] && c[1] == c[2]);
        let mut d = Dict::default();
        let name = |n: &str| Obj::Name(n.as_bytes().to_vec());
        d.set("Type", name("XObject"));
        d.set("Subtype", name("Image"));
        d.set("Width", Obj::Num(p.wide as f64));
        d.set("Height", Obj::Num(p.high as f64));
        d.set("BitsPerComponent", Obj::Num(8.0));
        d.set("ColorSpace", name(if grey { "DeviceGray" } else { "DeviceRGB" }));
        let plain: Vec<u8> = if grey { p.rgb.iter().step_by(3).copied().collect() } else { p.rgb.clone() };
        let mut stream = packed(d.clone(), &plain);
        // Photographs are far smaller as a JPEG, letters are sharper without.
        if let Obj::Stream(_, Data::New(v)) = &stream
            && v.len() > 3 << 20
            && let Some(j) = jpeg(&plain, p.wide, p.high, grey)
            && j.len() * 2 < v.len()
        {
            d.set("Filter", name("DCTDecode"));
            stream = Obj::Stream(d, Data::New(Arc::new(j)));
        }
        let n = self.f.add(stream);
        let mut out = b"q ".to_vec();
        p.place.iter().for_each(|v| say(&mut out, *v));
        out.extend(b"cm /Page Do Q\n");
        self.boxes(&mut out);
        let content = self.f.add(packed(Dict::default(), &out));
        let (mut pics, mut names) = (Dict::default(), Dict::default());
        pics.set("Page", Obj::Ref(n));
        names.set("XObject", Obj::Dict(pics));
        if let Some(d) = self.f.all.get_mut(&page).and_then(Obj::dict_mut) {
            d.set("Contents", Obj::Ref(content));
            d.set("Resources", Obj::Dict(names));
            d.remove("Group");
        }
    }

    /// All that a page made into a picture could show. Other pages keep what they show themselves.
    fn doom_all(&mut self, names: &Dict, deep: usize) {
        for kind in LISTS {
            let Some(d) = self.f.dict(names, kind).cloned() else { continue };
            for (_, o) in &d.0 {
                let mut all = Vec::new();
                refs(o, &mut all);
                let known = self.doomed.len();
                self.doomed.extend(all);
                // One that was here before has been gone through.
                if self.doomed.len() == known {
                    continue;
                }
                let own = self.f.follow(o).dict().and_then(|d| self.f.dict(d, "Resources")).cloned();
                if let Some(own) = own.filter(|_| deep < 20) {
                    self.doom_all(&own, deep + 1);
                }
            }
        }
    }

    fn lost(&self, o: &Obj) -> bool {
        let mut all = Vec::new();
        refs(o, &mut all);
        all.iter().any(|n| self.doomed.contains(n))
    }

    fn font(&mut self, names: &Dict, name: &[u8]) -> Option<Rc<Font>> {
        let name = std::str::from_utf8(name).ok()?;
        let o = self.f.dict(names, "Font")?.get(name)?.clone();
        self.font_of(&o)
    }

    /// None: how wide its letters are isn't known.
    fn font_of(&mut self, o: &Obj) -> Option<Rc<Font>> {
        if let Obj::Ref(n) = o
            && let Some(f) = self.fonts.get(n)
        {
            return Some(f.clone());
        }
        let mut from = Vec::new();
        refs(o, &mut from);
        let font = Rc::new(Font { kind: self.read_font(self.f.follow(o).dict()?)?, from });
        if let Obj::Ref(n) = o {
            self.fonts.insert(*n, font.clone());
        }
        Some(font)
    }

    fn read_font(&self, d: &Dict) -> Option<Kind> {
        let f = &self.f;
        let list = |d: &Dict, key: &str| f.get(d, key).and_then(Obj::arr).map(|a| a.iter().map(|o| f.follow(o).clone()).collect::<Vec<_>>());
        if d.is("Subtype", "Type0") {
            let codes = match f.get(d, "Encoding")? {
                Obj::Name(n) if n == b"Identity-H" || n == b"Identity-V" => Codes::Two,
                o @ Obj::Stream(..) => self.codes(o)?,
                _ => return None,
            };
            let encoding = f.get(d, "Encoding")?;
            let down = matches!(encoding, Obj::Name(n) if n == b"Identity-V") || encoding.dict().and_then(|d| f.get(d, "WMode")).and_then(Obj::num) == Some(1.0);
            let own = list(d, "DescendantFonts")?;
            let own = own.first()?.dict()?;
            let mut widths = HashMap::new();
            each(&list(own, "W").unwrap_or_default(), f, 1, &mut |c, v| { widths.insert(c, v[0]); })?;
            let down = if down {
                let other = list(own, "DW2").and_then(|a| nums::<2>(&a)).unwrap_or([880.0, -1000.0]);
                let mut each_own = HashMap::new();
                each(&list(own, "W2").unwrap_or_default(), f, 3, &mut |c, v| { each_own.insert(c, [v[0], v[1], v[2]]); })?;
                Some(Down { other, own: each_own })
            } else {
                None
            };
            return Some(Kind::Wide { codes, widths, other: f.get(own, "DW").and_then(Obj::num).unwrap_or(1000.0), down });
        }
        let about = f.dict(d, "FontDescriptor");
        let mut all = vec![about.and_then(|a| f.get(a, "MissingWidth")).and_then(Obj::num).unwrap_or(0.0); 256];
        match list(d, "Widths") {
            Some(w) => {
                let first = f.get(d, "FirstChar").and_then(Obj::num).unwrap_or(0.0) as usize;
                for (k, w) in w.iter().enumerate() {
                    if let (Some(o), Some(w)) = (all.get_mut(first + k), w.num()) {
                        *o = w;
                    }
                }
            }
            None if d.is("Subtype", "Type3") => return None,
            None => {
                // One of the fonts every reader has. With letters under other codes their widths aren't known.
                if f.dict(d, "Encoding").is_some_and(|e| e.get("Differences").is_some()) {
                    return None;
                }
                let own = (self.widths)(std::str::from_utf8(f.get(d, "BaseFont")?.name()?).ok()?)?;
                // The rest differs from one way of counting them to the other.
                all = own.into_iter().enumerate().map(|(c, w)| if (32..127).contains(&c) { w } else { f64::NAN }).collect();
                all.resize(256, f64::NAN);
            }
        }
        if d.is("Subtype", "Type3") {
            return Some(Kind::Drawn(all, matrix(f.get(d, "FontMatrix"), f)));
        }
        Some(Kind::Plain(all))
    }

    /// The codes a font brings itself.
    fn codes(&self, o: &Obj) -> Option<Codes> {
        if o.dict()?.get("UseCMap").is_some() {
            return None;
        }
        let text = self.f.plain(o)?;
        let mut r = Reader::new(&text, 0, true);
        let (mut sizes, mut letters, mut args) = (Vec::new(), Vec::new(), Vec::new());
        let code = |o: &Obj| if let Obj::Str(s) = o { Some((s.len(), s.iter().fold(0u32, |c, b| c << 8 | u32::from(*b)))) } else { None };
        loop {
            r.skip();
            if r.at >= text.len() {
                break;
            }
            match r.next()? {
                Obj::Op(w) => {
                    match w.as_slice() {
                        b"usecmap" => return None,
                        b"endcodespacerange" => {
                            for p in args.chunks_exact(2) {
                                let ((n, a), (m, z)) = (code(&p[0])?, code(&p[1])?);
                                if n != m || !(1..=4).contains(&n) {
                                    return None;
                                }
                                sizes.push((n, a, z));
                            }
                        }
                        b"endcidrange" => args.chunks_exact(3).try_for_each(|p| { letters.push((code(&p[0])?.1, code(&p[1])?.1, p[2].num()? as u32)); Some(()) })?,
                        b"endcidchar" => args.chunks_exact(2).try_for_each(|p| { let c = code(&p[0])?.1; letters.push((c, c, p[1].num()? as u32)); Some(()) })?,
                        _ => {}
                    }
                    args.clear();
                }
                o => args.push(o),
            }
        }
        (!sizes.is_empty()).then_some(Codes::Own(sizes, letters))
    }

    /// Whether so much of a letter lies under a mark that it goes.
    fn covered(&self, a: &Mark) -> bool {
        self.marks.iter().any(|m| {
            let (x, y) = (a[2].min(m[2]) - a[0].max(m[0]), a[3].min(m[3]) - a[1].max(m[1]));
            x > 0.0 && y > 0.0 && (x > 0.1 * (a[2] - a[0]) || x > 3.0) && (y > 0.12 * (a[3] - a[1]) || y > 3.0)
        })
    }

    fn touched(&self, a: &Mark) -> bool {
        self.marks.iter().any(|m| touch(a, m))
    }

    /// Goes through what is drawn and writes it again without what lies under the marks. Where nothing does, each
    /// command stays as it is.
    fn draw(&mut self, c: &[u8], mut names: Dict, state: State, deep: usize) -> Result<Drawn, &'static str> {
        if deep > 20 {
            return Err("drawings in drawings");
        }
        let mut r = Reader::new(c, 0, true);
        let (mut out, mut changed) = (Vec::with_capacity(c.len()), false);
        let (mut s, mut before): (State, Vec<State>) = (state, Vec::new());
        let (mut tm, mut line) = ([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        let mut in_text = false;
        let mut args: Vec<Obj> = Vec::new();
        let mut from = 0;
        // The path being made: where it began, its shapes, and how it is to be cut out of what comes later.
        let mut path: Option<(Vec<u8>, Vec<Shape>)> = None;
        let mut clip: Option<Vec<u8>> = None;
        let mut stretches: Vec<Stretch> = Vec::new();
        let mut open: Vec<Option<usize>> = Vec::new();
        let mut shown: HashSet<Vec<u8>> = HashSet::new();
        let mut added = 0;
        loop {
            r.skip();
            if r.at >= c.len() {
                break;
            }
            if args.is_empty() {
                from = r.at;
            }
            let op = match r.next().ok_or("not readable")? {
                Obj::Op(w) => w,
                o => {
                    args.push(o);
                    if args.len() > 5000 {
                        return Err("not readable");
                    }
                    continue;
                }
            };
            let mut same = &c[from..r.at];
            let mut cut = false;
            let args_now = std::mem::take(&mut args);
            let a = &args_now;
            const BAD: &str = "a command without its numbers";
            let letters = |o: &Obj| matches!(o, Obj::Str(s) if !s.is_empty()) || o.arr().is_some_and(|a| a.iter().any(|o| matches!(o, Obj::Str(s) if !s.is_empty())));
            if match op.as_slice() {
                b"Tj" | b"TJ" | b"'" | b"\"" => a.last().is_some_and(letters),
                b"Do" | b"sh" | b"BI" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => true,
                _ => false,
            } {
                open.iter().flatten().for_each(|k| stretches[*k].empty = false);
            }
            // Paths first: they are kept back until it is said what becomes of them.
            match op.as_slice() {
                b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" => {
                    let (text, shapes) = path.get_or_insert_with(Default::default);
                    text.extend(same);
                    text.push(b'\n');
                    let now = shapes.last().map(|s: &Shape| match s.pieces.last() {
                        _ if s.closed => s.start,
                        Some(Piece::Line(p) | Piece::Curve(_, _, p)) => *p,
                        None => s.start,
                    });
                    let mut add = |p: Piece, start: [f64; 2]| {
                        if shapes.last().is_none_or(|s| s.closed) {
                            shapes.push(Shape { start, pieces: Vec::new(), closed: false });
                        }
                        shapes.last_mut().unwrap().pieces.push(p);
                    };
                    match op.as_slice() {
                        b"m" => shapes.push(Shape { start: nums::<2>(a).ok_or(BAD)?, pieces: Vec::new(), closed: false }),
                        b"l" => {
                            let p = nums::<2>(a).ok_or(BAD)?;
                            add(Piece::Line(p), now.ok_or(BAD)?);
                        }
                        b"c" => {
                            let [x1, y1, x2, y2, x, y] = nums(a).ok_or(BAD)?;
                            add(Piece::Curve([x1, y1], [x2, y2], [x, y]), now.ok_or(BAD)?);
                        }
                        b"v" => {
                            let ([x2, y2, x, y], now) = (nums(a).ok_or(BAD)?, now.ok_or(BAD)?);
                            add(Piece::Curve(now, [x2, y2], [x, y]), now);
                        }
                        b"y" => {
                            let [x1, y1, x, y] = nums(a).ok_or(BAD)?;
                            add(Piece::Curve([x1, y1], [x, y], [x, y]), now.ok_or(BAD)?);
                        }
                        b"h" => {
                            if let Some(s) = shapes.last_mut() {
                                s.closed = true;
                            }
                        }
                        _ => {
                            let [x, y, w, h] = nums(a).ok_or(BAD)?;
                            let pieces = [[x + w, y], [x + w, y + h], [x, y + h]].map(Piece::Line).to_vec();
                            shapes.push(Shape { start: [x, y], pieces, closed: true });
                        }
                    }
                    continue;
                }
                b"W" | b"W*" => {
                    clip = Some(op);
                    continue;
                }
                b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" | b"n" => {
                    let (text, mut shapes) = path.take().unwrap_or_default();
                    let clip = clip.take();
                    let (fills, draws) = (matches!(op[0], b'f' | b'F' | b'B' | b'b'), matches!(op[0], b'B' | b'b' | b'S' | b's'));
                    if matches!(op[0], b'b' | b's')
                        && let Some(s) = shapes.last_mut()
                    {
                        s.closed = true;
                    }
                    let near: Vec<Mark> = {
                        let points = shapes.iter().flat_map(|s| std::iter::once(s.start).chain(s.pieces.iter().flat_map(|p| match p { Piece::Line(p) => vec![*p], Piece::Curve(a, b, c) => vec![*a, *b, *c] })));
                        let area = around(points.map(|p| at(&s.m, p)));
                        if shapes.is_empty() { Vec::new() } else { self.marks.iter().filter(|m| m[0] <= area[2] && area[0] <= m[2] && m[1] <= area[3] && area[1] <= m[3]).copied().collect() }
                    };
                    if !near.is_empty() && (fills && s.pattern[0] || draws && s.pattern[1]) {
                        return Err("a pattern under a mark");
                    }
                    let edges: Vec<Vec<[f64; 2]>> = if near.is_empty() { Vec::new() } else { shapes.iter().map(|p| flat(p, &s.m)).collect() };
                    // Only an edge under a mark tells something: an area that goes on all around it doesn't.
                    let hit = edges.iter().any(|e| e.windows(2).any(|p| near.iter().any(|m| inside(p[0], p[1], m).is_some())));
                    if !hit {
                        out.extend(&text);
                        if let Some(w) = clip {
                            out.extend(w);
                            out.push(b'\n');
                        }
                        out.extend(same);
                        out.push(b'\n');
                        continue;
                    }
                    let to = back(&s.m).ok_or("a flat drawing")?;
                    let round = matches!(op.last(), Some(b'*'));
                    if fills {
                        area(&edges, &near, &to, &mut out);
                        out.extend(if round { &b"f*\n"[..] } else { b"f\n" });
                    }
                    if draws {
                        lines(&shapes, &edges, &near, &to, &mut out);
                        out.extend(b"S\n");
                    }
                    if let Some(w) = clip {
                        area(&edges, &near, &to, &mut out);
                        out.extend(w);
                        out.extend(b" n\n");
                    }
                    self.cut(&mut stretches, &open);
                    changed = true;
                    continue;
                }
                b"q" | b"Q" | b"cm" | b"BT" | b"Do" | b"sh" | b"BI" if path.is_some() => return Err("a path that isn't finished"),
                _ => {}
            }
            match op.as_slice() {
                b"q" => before.push(s.clone()),
                b"Q" => match before.pop() {
                    Some(b) => s = b,
                    None => continue,
                },
                b"cm" => s.m = then(&nums::<6>(a).ok_or(BAD)?, &s.m),
                b"BT" => {
                    in_text = true;
                    (tm, line) = ([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
                }
                b"ET" => in_text = false,
                b"Tc" => s.letter = nums::<1>(a).ok_or(BAD)?[0],
                b"Tw" => s.word = nums::<1>(a).ok_or(BAD)?[0],
                b"Tz" => s.wide = nums::<1>(a).ok_or(BAD)?[0] / 100.0,
                b"TL" => s.lead = nums::<1>(a).ok_or(BAD)?[0],
                b"Ts" => s.rise = nums::<1>(a).ok_or(BAD)?[0],
                b"Tr" => s.how = nums::<1>(a).ok_or(BAD)?[0] as i64,
                b"Tf" => {
                    let [Obj::Name(n), Obj::Num(size)] = &a[a.len().checked_sub(2).ok_or(BAD)?..] else { return Err(BAD) };
                    s.size = *size;
                    s.font = self.font(&names, n);
                }
                b"Td" | b"TD" => {
                    let [x, y] = nums(a).ok_or(BAD)?;
                    if op == b"TD" {
                        s.lead = -y;
                    }
                    line = then(&[1.0, 0.0, 0.0, 1.0, x, y], &line);
                    tm = line;
                }
                b"Tm" => {
                    line = nums::<6>(a).ok_or(BAD)?;
                    tm = line;
                }
                b"T*" => {
                    line = then(&[1.0, 0.0, 0.0, 1.0, 0.0, -s.lead], &line);
                    tm = line;
                }
                b"Tj" | b"TJ" | b"'" | b"\"" => {
                    let mut first = Vec::new();
                    if op == b"\"" {
                        let [w, l] = nums(a.get(..2).ok_or(BAD)?).ok_or(BAD)?;
                        (s.word, s.letter) = (w, l);
                        say(&mut first, w);
                        first.extend(b"Tw ");
                        say(&mut first, l);
                        first.extend(b"Tc ");
                    }
                    if matches!(op[0], b'\'' | b'"') {
                        line = then(&[1.0, 0.0, 0.0, 1.0, 0.0, -s.lead], &line);
                        tm = line;
                        first.extend(b"T* ");
                    }
                    let what = match a.last() {
                        Some(Obj::Arr(v)) => v.clone(),
                        Some(o @ Obj::Str(_)) => vec![o.clone()],
                        _ => return Err(BAD),
                    };
                    let left = self.show(&what, &s, &mut tm)?;
                    if let Some(font) = &s.font {
                        let letters = |all: &[Obj]| all.iter().any(|o| matches!(o, Obj::Str(t) if !t.is_empty()));
                        if letters(left.as_ref().unwrap_or(&what)) {
                            self.kept.extend(&font.from);
                        } else if left.is_some() {
                            self.emptied.extend(&font.from);
                        }
                    }
                    if let Some(left) = left {
                        out.extend(&first);
                        write(&Obj::Arr(left), &mut out);
                        out.extend(b" TJ\n");
                        same = &[];
                        cut = true;
                    }
                }
                b"gs" => {
                    let g = a.last().and_then(Obj::name).and_then(|n| std::str::from_utf8(n).ok());
                    let g = g.and_then(|n| self.f.dict(self.f.dict(&names, "ExtGState")?, n)).cloned().unwrap_or_default();
                    if self.f.get(&g, "SMask").is_some_and(|m| m.dict().is_some()) {
                        return Err("a soft mask");
                    }
                    if let Some([font, size]) = self.f.get(&g, "Font").and_then(Obj::arr).map(<[Obj]>::to_vec).as_deref() {
                        s.size = self.f.follow(size).num().ok_or(BAD)?;
                        s.font = self.font_of(font);
                    }
                }
                b"cs" | b"CS" | b"g" | b"rg" | b"k" => s.pattern[usize::from(op == b"CS")] = false,
                b"G" | b"RG" | b"K" => s.pattern[1] = false,
                b"scn" | b"SCN" => {
                    if let Some(Obj::Name(n)) = a.last() {
                        let p = std::str::from_utf8(n).ok().and_then(|n| self.f.dict(self.f.dict(&names, "Pattern")?, n));
                        let smooth = p.and_then(|p| self.f.dict(p, "Shading")).is_some_and(|d| self.smooth(d));
                        s.pattern[usize::from(op == b"SCN")] = !smooth;
                    }
                }
                b"sh" => {
                    let n = a.last().and_then(Obj::name).and_then(|n| std::str::from_utf8(n).ok());
                    let d = n.and_then(|n| self.f.dict(self.f.dict(&names, "Shading")?, n));
                    if d.is_some_and(|d| !self.smooth(d)) {
                        return Err("a shading");
                    }
                }
                b"BDC" | b"BMC" => {
                    let start = out.len();
                    let mut st = Stretch { from: start, to: start, new: None, number: None, cut: false, empty: true, text: None };
                    let about = match a.last() {
                        Some(Obj::Dict(d)) if op == b"BDC" => Some(d.clone()),
                        Some(Obj::Name(n)) if op == b"BDC" => std::str::from_utf8(n).ok().and_then(|n| self.f.dict(self.f.dict(&names, "Properties")?, n)).cloned(),
                        _ => None,
                    };
                    if let Some(mut d) = about {
                        st.number = self.f.get(&d, "MCID").and_then(Obj::num).map(|n| n as i64);
                        if let Some(Obj::Str(t)) = self.f.get(&d, "ActualText") {
                            st.text = Some(text(t));
                        }
                        let told = d.strip(&["ActualText", "Alt", "E"]);
                        if told {
                            let mut new = Vec::new();
                            write(&a[0], &mut new);
                            new.push(b' ');
                            write(&Obj::Dict(d), &mut new);
                            new.extend(b" BDC");
                            st.new = Some(new);
                        }
                    }
                    out.extend(same);
                    st.to = out.len();
                    out.push(b'\n');
                    open.push(Some(stretches.len()));
                    stretches.push(st);
                    continue;
                }
                b"EMC" => {
                    if open.pop().is_none() {
                        continue;
                    }
                }
                b"Do" => {
                    let Some(Obj::Name(n)) = a.last() else { return Err(BAD) };
                    let key = String::from_utf8(n.clone()).map_err(|_| BAD)?;
                    let o = self.f.dict(&names, "XObject").and_then(|d| d.get(&key)).cloned();
                    let new = match (&o, o.as_ref().map(|o| self.f.follow(o).clone())) {
                        (Some(o), Some(Obj::Stream(d, _))) if d.is("Subtype", "Image") => {
                            let new = if self.touched(&box_of(&s.m, [0.0, 0.0, 1.0, 1.0])) { self.image(o, &s.m, &names, 0)? } else { None };
                            new.map(|new| (o.clone(), new))
                        }
                        (Some(o), Some(form @ Obj::Stream(..))) if form.dict().is_some_and(|d| d.is("Subtype", "Form")) => {
                            let Obj::Stream(mut d, _) = form.clone() else { return Err(BAD) };
                            let own = self.f.dict(&d, "Resources").cloned().unwrap_or_else(|| names.clone());
                            let draws = self.f.plain(&form).ok_or("not unpacked")?;
                            let mut inner = s.clone();
                            inner.m = then(&matrix(self.f.get(&d, "Matrix"), &self.f), &s.m);
                            let done = self.draw(&draws, own, inner, deep + 1)?;
                            if done.changed {
                                d.strip(&["PieceInfo", "Metadata", "LastModified", "Ref", "OPI", "AF"]);
                                d.set("Resources", Obj::Dict(done.names));
                                Some((o.clone(), packed(d, &done.out)))
                            } else {
                                None
                            }
                        }
                        // Not there.
                        (None, _) | (_, None | Some(Obj::Null)) => None,
                        // For old printers: never seen.
                        _ => {
                            changed = true;
                            continue;
                        }
                    };
                    match new {
                        Some((old, new)) => {
                            let new = self.f.add(new);
                            if let Obj::Ref(n) = old {
                                self.doomed.insert(n);
                            }
                            let mut list = self.f.dict(&names, "XObject").cloned().unwrap_or_default();
                            let name = loop {
                                added += 1;
                                let name = format!("Cut{added}");
                                if list.get(&name).is_none() {
                                    break name;
                                }
                            };
                            list.set(&name, Obj::Ref(new));
                            names.set("XObject", Obj::Dict(list));
                            out.extend(format!("/{name} Do\n").bytes());
                            shown.insert(name.into_bytes());
                            same = &[];
                            cut = true;
                        }
                        None => {
                            shown.insert(n.clone());
                        }
                    }
                }
                b"BI" => {
                    let area = box_of(&s.m, [0.0, 0.0, 1.0, 1.0]);
                    r.at = small_picture(c, r.at).ok_or("a picture in between")?;
                    same = &c[from..r.at];
                    if self.touched(&area) {
                        if !self.marks.iter().any(|m| m[0] <= area[0] && m[1] <= area[1] && m[2] >= area[2] && m[3] >= area[3]) {
                            return Err("a picture in between");
                        }
                        same = &[];
                        cut = true;
                    }
                }
                _ => {}
            }
            if !same.is_empty() {
                out.extend(same);
                out.push(b'\n');
            }
            if cut {
                self.cut(&mut stretches, &open);
                changed = true;
            }
        }
        if in_text {
            out.extend(b"ET\n");
        }
        open.iter().for_each(|_| out.extend(b"EMC\n"));
        before.iter().for_each(|_| out.extend(b"Q\n"));
        // Some programs write the words apart from the drawing that shows them: nobody would see that they are still there.
        for st in stretches.iter_mut().filter(|s| changed && s.empty && !s.cut && s.new.is_some()) {
            (st.cut, st.text) = (true, None);
        }
        // What describes a stretch goes where something of it went. From the end, so the places stay right.
        for st in stretches.iter().rev().filter(|s| s.cut) {
            if let Some(n) = st.number {
                self.numbers.insert(n);
            }
            self.told.extend(st.text.clone());
            if let Some(new) = &st.new {
                out.splice(st.from..st.to, new.iter().copied());
            }
        }
        if changed {
            self.tidy(&mut names, &shown, stretches.iter().any(|s| s.cut && s.new.is_some()));
        }
        Ok(Drawn { out, names, changed })
    }

    /// Leaves out of a list of names what isn't shown any more and must not stay.
    fn tidy(&mut self, names: &mut Dict, shown: &HashSet<Vec<u8>>, texts: bool) {
        if let Some(mut list) = self.f.dict(names, "XObject").cloned() {
            list.0.retain(|(k, o)| shown.contains(k) || !matches!(o, Obj::Ref(n) if self.doomed.contains(n)));
            names.set("XObject", Obj::Dict(list));
        }
        if let Some(mut list) = self.f.dict(names, "Font").cloned() {
            // A font in a file often has only the letters it is used for, in the order they came. One that lost all it
            // had to show would still tell them. Its name stays, because the page goes on calling it.
            for (_, o) in &mut list.0 {
                let mut all = Vec::new();
                refs(o, &mut all);
                if self.spent(&all) {
                    self.doomed.extend(all);
                    *o = any_font();
                }
            }
            names.set("Font", Obj::Dict(list));
        }
        if let Some(mut list) = self.f.dict(names, "ExtGState").cloned() {
            // A font can be named here too.
            for (_, o) in &mut list.0 {
                let Some(mut d) = self.f.follow(o).dict().cloned() else { continue };
                let Some([font, size]) = self.f.get(&d, "Font").and_then(Obj::arr).map(<[Obj]>::to_vec).as_deref().and_then(|a| <[Obj; 2]>::try_from(a.to_vec()).ok()) else { continue };
                let mut all = Vec::new();
                refs(&font, &mut all);
                if self.spent(&all) {
                    self.doomed.extend(all);
                    if let Obj::Ref(n) = o {
                        self.doomed.insert(*n);
                    }
                    d.set("Font", Obj::Arr(vec![any_font(), size]));
                    *o = Obj::Dict(d);
                }
            }
            names.set("ExtGState", Obj::Dict(list));
        }
        if texts && let Some(mut list) = self.f.dict(names, "Properties").cloned() {
            // Descriptions stand here too. Without them it is only a number, or a layer.
            for (_, o) in &mut list.0 {
                if let Some(mut d) = self.f.follow(o).dict().cloned()
                    && d.strip(&["ActualText", "Alt", "E"])
                {
                    if let Obj::Ref(n) = o {
                        self.doomed.insert(*n);
                    }
                    *o = Obj::Dict(d);
                }
            }
            names.set("Properties", Obj::Dict(list));
        }
    }

    /// Whether the font made of these lost letters on this page and has none left there.
    fn spent(&self, font: &[u32]) -> bool {
        !font.is_empty() && font.iter().all(|n| self.emptied.contains(n) && !self.kept.contains(n))
    }

    fn cut(&self, all: &mut [Stretch], open: &[Option<usize>]) {
        open.iter().flatten().for_each(|k| all[*k].cut = true);
    }

    /// One that runs from colour to colour: it tells nothing. Others can hold a picture.
    fn smooth(&self, d: &Dict) -> bool {
        matches!(self.f.get(d, "ShadingType").and_then(Obj::num), Some(2.0 | 3.0))
    }

    /// Shows text without the letters under a mark. None if there are none. A gap stays where they were, so the others
    /// don't move.
    fn show(&self, what: &[Obj], s: &State, tm: &mut Matrix) -> Result<Option<Vec<Obj>>, &'static str> {
        let Some(font) = &s.font else { return Err("a font whose letters aren't known") };
        let down = matches!(&font.kind, Kind::Wide { down: Some(_), .. });
        let (mut left, mut any) = (Vec::new(), false);
        let on = |tm: &mut Matrix, by: f64| *tm = then(&if down { [1.0, 0.0, 0.0, 1.0, 0.0, by] } else { [1.0, 0.0, 0.0, 1.0, by * s.wide, 0.0] }, tm);
        for o in what {
            match o {
                Obj::Num(n) => {
                    on(tm, -n / 1000.0 * s.size);
                    left.push(o.clone());
                }
                Obj::Str(text) => {
                    let (mut k, mut kept) = (0, Vec::new());
                    for l in font.letters(text)? {
                        let by = l.on * s.size + s.letter + if l.bytes == 1 && l.code == 32 { s.word } else { 0.0 };
                        if !by.is_finite() {
                            return Err("a letter whose width isn't known");
                        }
                        let m = then(&then(&[s.size * s.wide, 0.0, 0.0, s.size, 0.0, s.rise], tm), &s.m);
                        if self.covered(&box_of(&m, l.area)) {
                            if s.how >= 4 {
                                return Err("text to see through");
                            }
                            if matches!(font.kind, Kind::Drawn(..)) {
                                return Err("letters that are drawings");
                            }
                            if !kept.is_empty() {
                                left.push(Obj::Str(std::mem::take(&mut kept)));
                            }
                            let gap = if s.size == 0.0 { 0.0 } else { -1000.0 * by / s.size };
                            match left.last_mut() {
                                Some(Obj::Num(n)) => *n += gap,
                                _ => left.push(Obj::Num(gap)),
                            }
                            any = true;
                        } else {
                            kept.extend(&text[k..k + l.bytes]);
                        }
                        k += l.bytes;
                        on(tm, by);
                    }
                    if !kept.is_empty() {
                        left.push(Obj::Str(kept));
                    }
                }
                _ => return Err("text that isn't one"),
            }
        }
        if any {
            left.iter_mut().for_each(|o| if let Obj::Num(n) = o { *n = (*n * 1000.0).round() / 1000.0 });
        }
        Ok(any.then_some(left))
    }

    /// The picture with nothing in it where the marks are. None if none is on it.
    fn image(&mut self, o: &Obj, m: &Matrix, names: &Dict, deep: usize) -> Result<Option<Obj>, &'static str> {
        let Obj::Stream(mut d, data) = self.f.follow(o).clone() else { return Err("no picture") };
        let size = |k: &str, or: &str| self.f.get(&d, k).or_else(|| self.f.get(&d, or)).and_then(Obj::num).filter(|n| (1.0..=100_000.0).contains(n)).map(|n| n as usize);
        let (wide, high) = (size("Width", "W").ok_or("no picture")?, size("Height", "H").ok_or("no picture")?);
        // From the page to the dots of the picture, whose first row is at the top.
        let to = then(&back(m).ok_or("a flat picture")?, &[wide as f64, 0.0, 0.0, -(high as f64), 0.0, high as f64]);
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        for &[l, b, r, t] in &self.marks {
            let mut q = [[l, b], [r, b], [r, t], [l, t]].map(|p| at(&to, p));
            let turn: f64 = (0..4).map(|k| q[k][0] * q[(k + 1) % 4][1] - q[(k + 1) % 4][0] * q[k][1]).sum();
            if turn < 0.0 {
                q.reverse();
            }
            let area = around(q);
            let limit = |v: f64, most: usize| v.clamp(0.0, most as f64) as usize;
            for y in limit(area[1] - 1.0, high)..limit(area[3] + 2.0, high) {
                // How far inside each edge the row is, with room for all of a dot that is only touched.
                let (mut x0, mut x1) = (area[0] - 1.0, area[2] + 1.0);
                for k in 0..4 {
                    let (p, n) = (q[k], q[(k + 1) % 4]);
                    let (dx, dy) = (n[0] - p[0], n[1] - p[1]);
                    let room = 0.5 * (dx.abs() + dy.abs());
                    // dx * (y - py) - dy * (x - px) >= -room, for the middle of the dot
                    let v = dx * (y as f64 + 0.5 - p[1]) + room;
                    if dy.abs() < 1e-9 {
                        if v <= 0.0 {
                            x1 = x0;
                        }
                    } else if dy > 0.0 {
                        x1 = x1.min(p[0] + v / dy);
                    } else {
                        x0 = x0.max(p[0] + v / dy);
                    }
                }
                let (x0, x1) = (limit((x0 - 0.5).ceil(), wide), limit((x1 - 0.5).floor() + 1.0, wide));
                if x1 > x0 {
                    spans.push((y, x0, x1));
                }
            }
        }
        if spans.is_empty() {
            return Ok(None);
        }
        let (plain, packed_as) = self.f.unpack(&d, self.f.raw(&data)).ok_or("a picture that can't be unpacked")?;
        let mask = self.f.get(&d, "ImageMask").or_else(|| self.f.get(&d, "IM")) == Some(&Obj::Bool(true));
        let new = match packed_as {
            None => {
                let bits = if mask { 1 } else { self.f.get(&d, "BitsPerComponent").and_then(Obj::num).ok_or("no depth")? as usize };
                let parts = if mask { 1 } else { self.parts(self.f.get(&d, "ColorSpace").ok_or("no colours")?, names).ok_or("colours it doesn't know")? };
                let (dot, row) = (bits * parts, (bits * parts * wide).div_ceil(8));
                let mut plain = plain;
                plain.resize(row * high, 0);
                for (y, x0, x1) in spans {
                    let line = &mut plain[y * row..(y + 1) * row];
                    for bit in x0 * dot..x1 * dot {
                        if bit % 8 == 0 && bit + 8 <= x1 * dot { line[bit / 8] = 0 } else { line[bit / 8] &= !(128 >> (bit % 8)) }
                    }
                }
                let mut d = d.clone();
                d.remove("Filter");
                packed(d, &plain)
            }
            Some((kind, with)) if kind == b"DCTDecode" || kind == b"DCT" => {
                if with.get("ColorTransform").is_some() {
                    return Err("a JPEG with colours of its own");
                }
                let pic = image::load_from_memory_with_format(&plain, image::ImageFormat::Jpeg).map_err(|_| "a JPEG that can't be read")?;
                let grey = match pic.color() {
                    image::ColorType::L8 => true,
                    image::ColorType::Rgb8 if jpeg_parts(&plain) == Some(3) => false,
                    _ => return Err("a JPEG with colours of its own"),
                };
                if (pic.width() as usize, pic.height() as usize) != (wide, high) {
                    return Err("a JPEG of another size");
                }
                let step = if grey { 1 } else { 3 };
                let mut dots = pic.into_bytes();
                for (y, x0, x1) in spans {
                    dots[(y * wide + x0) * step..(y * wide + x1) * step].fill(0);
                }
                let bytes = jpeg(&dots, wide, high, grey).ok_or("a JPEG that can't be made")?;
                let mut d = d.clone();
                d.remove("DecodeParms");
                d.set("Filter", Obj::Name(b"DCTDecode".to_vec()));
                Obj::Stream(d, Data::New(Arc::new(bytes)))
            }
            _ => return Err("a picture of a kind it can't change"),
        };
        let Obj::Stream(new_dict, bytes) = new else { return Err("no picture") };
        d = new_dict;
        d.strip(&["Metadata", "PieceInfo", "OPI", "Alternates", "AF"]);
        // What is seen through may have the same shape.
        for key in ["SMask", "Mask"] {
            if let Some(o @ Obj::Ref(n)) = d.get(key).cloned()
                && matches!(self.f.follow(&o), Obj::Stream(..))
            {
                if deep > 0 {
                    return Err("a mask with a mask");
                }
                if let Some(new) = self.image(&o, m, names, 1)? {
                    self.doomed.insert(n);
                    let new = self.f.add(new);
                    d.set(key, Obj::Ref(new));
                }
            }
        }
        Ok(Some(Obj::Stream(d, bytes)))
    }

    /// How many numbers a dot has in this space of colours.
    fn parts(&self, o: &Obj, names: &Dict) -> Option<usize> {
        match self.f.follow(o) {
            Obj::Name(n) => match n.as_slice() {
                b"DeviceGray" | b"G" | b"CalGray" => Some(1),
                b"DeviceRGB" | b"RGB" | b"CalRGB" => Some(3),
                b"DeviceCMYK" | b"CMYK" => Some(4),
                n => {
                    let o = self.f.dict(names, "ColorSpace")?.get(std::str::from_utf8(n).ok()?)?;
                    if matches!(self.f.follow(o), Obj::Name(m) if m == n) { None } else { self.parts(o, &Dict::default()) }
                }
            },
            Obj::Arr(a) => match self.f.follow(a.first()?).name()? {
                b"CalGray" | b"Indexed" | b"I" | b"Separation" => Some(1),
                b"CalRGB" | b"Lab" => Some(3),
                b"ICCBased" => self.f.get(self.f.follow(a.get(1)?).dict()?, "N")?.num().map(|n| n as usize).filter(|n| matches!(n, 1 | 3 | 4)),
                b"DeviceN" => Some(self.f.follow(a.get(1)?).arr()?.len()),
                _ if a.len() == 1 => self.parts(&a[0], names),
                _ => None,
            },
            _ => None,
        }
    }

    /// Takes away the notes, links and fields under the marks, with what belongs to them.
    fn notes(&mut self, page: u32) -> Result<(), Fail> {
        let Some(d) = self.f.all.get(&page).and_then(Obj::dict) else { return Ok(()) };
        let list = self.f.get(d, "Annots").and_then(Obj::arr).unwrap_or(&[]).to_vec();
        let all: Vec<Dict> = list.iter().map(|o| self.f.follow(o).dict().cloned().unwrap_or_default()).collect();
        let mut go: Vec<bool> = all
            .iter()
            .map(|d| {
                let markup = ["Highlight", "Underline", "Squiggly", "StrikeOut"].iter().any(|k| d.is("Subtype", k));
                let quads: Vec<f64> = self.f.get(d, "QuadPoints").and_then(Obj::arr).unwrap_or(&[]).iter().filter_map(|o| self.f.follow(o).num()).collect();
                let areas: Vec<Mark> = if markup && quads.len() >= 8 { quads.chunks_exact(8).map(|q| around([[q[0], q[1]], [q[2], q[3]], [q[4], q[5]], [q[6], q[7]]])).collect() } else { four(self.f.get(d, "Rect"), &self.f).into_iter().collect() };
                // More than a hair's breadth. One without a size counts where it is.
                areas.iter().any(|a| self.marks.iter().any(|m| {
                    let (x, y) = (a[2].min(m[2]) - a[0].max(m[0]), a[3].min(m[3]) - a[1].max(m[1]));
                    x >= 0.0 && y >= 0.0 && x >= 0.5f64.min((a[2] - a[0]) / 2.0) && y >= 0.5f64.min((a[3] - a[1]) / 2.0)
                }))
            })
            .collect();
        // Answers to a note and its window go with it.
        loop {
            let gone: HashSet<u32> = list.iter().zip(&go).filter_map(|(o, g)| if let (Obj::Ref(n), true) = (o, g) { Some(*n) } else { None }).collect();
            let mut more = false;
            for (k, d) in all.iter().enumerate() {
                let of = ["IRT", "Parent"].iter().any(|key| (*key == "IRT" || d.is("Subtype", "Popup")) && matches!(d.get(key), Some(Obj::Ref(n)) if gone.contains(n)));
                if of && !go[k] {
                    go[k] = true;
                    more = true;
                }
            }
            if !more {
                break;
            }
        }
        for (k, d) in all.iter().enumerate().filter(|(k, _)| go[*k]) {
            if let Obj::Ref(n) = list[k] {
                self.gone.insert(n);
                if d.is("Subtype", "Widget") {
                    self.field(n)?;
                }
            }
        }
        let left: Vec<Obj> = list.into_iter().zip(&go).filter(|(_, g)| !**g).map(|(o, _)| o).collect();
        if let Some(d) = self.f.all.get_mut(&page).and_then(Obj::dict_mut) {
            if left.is_empty() {
                d.remove("Annots");
            } else {
                d.set("Annots", Obj::Arr(left));
            }
        }
        Ok(())
    }

    /// A field whose place was marked: what was typed goes everywhere it is shown. Of a button only this one goes.
    fn field(&mut self, widget: u32) -> Result<(), Fail> {
        let mut chain = vec![widget];
        while let Some(Obj::Ref(up)) = self.f.all.get(chain.last().unwrap()).and_then(Obj::dict).and_then(|d| d.get("Parent")) {
            if chain.contains(up) || chain.len() > 100 {
                return Err(Fail::Refused("fields in a circle"));
            }
            chain.push(*up);
        }
        let dict = |f: &File, n: u32| f.all.get(&n).and_then(Obj::dict).cloned().unwrap_or_default();
        let button = chain.iter().find_map(|n| self.f.get(&dict(&self.f, *n), "FT").cloned()) == Some(Obj::Name(b"Btn".to_vec()));
        // The first that has a name is the field. Above it are only groups.
        let own = chain.iter().position(|n| dict(&self.f, *n).get("T").is_some()).unwrap_or(0);
        if button {
            if let Some(field) = chain.get(own).filter(|_| own > 0) {
                let others = self.f.get(&dict(&self.f, *field), "Kids").and_then(Obj::arr).unwrap_or(&[]).iter().any(|k| !matches!(k, Obj::Ref(n) if self.gone.contains(n)));
                if !others {
                    self.gone.insert(*field);
                }
                let on = dict(&self.f, widget).get("AS").cloned();
                if let Some(d) = self.f.all.get_mut(field).and_then(Obj::dict_mut)
                    && d.get("V") == on.as_ref()
                {
                    d.remove("V");
                }
            }
            return Ok(());
        }
        let mut next = vec![chain[own]];
        while let Some(n) = next.pop() {
            let kids = self.f.get(&dict(&self.f, n), "Kids").and_then(Obj::arr).unwrap_or(&[]).to_vec();
            if self.gone.insert(n) || n == widget || n == chain[own] {
                next.extend(kids.iter().filter_map(|k| if let Obj::Ref(k) = k { Some(*k) } else { None }).filter(|k| !self.gone.contains(k)));
            }
        }
        for up in &chain[own + 1..] {
            if let Some(d) = self.f.all.get_mut(up).and_then(Obj::dict_mut) {
                d.strip(&["V", "DV", "RV"]);
            }
        }
        Ok(())
    }

    /// Files inside of the file, films, sounds, models and scripts, wherever they are: nobody sees what they hold, and it may be what
    /// was cut.
    fn leave_out(&mut self, pages: &[u32]) {
        for page in pages {
            let list = self.f.all.get(page).and_then(Obj::dict).and_then(|d| self.f.get(d, "Annots")).and_then(Obj::arr).unwrap_or(&[]).to_vec();
            let holds = |o: &Obj| self.f.follow(o).dict().is_some_and(|d| MEDIA.iter().any(|k| d.is("Subtype", k)));
            if !list.iter().any(holds) {
                continue;
            }
            let (go, left): (Vec<Obj>, Vec<Obj>) = list.into_iter().partition(holds);
            for o in go {
                let window = self.f.follow(&o).dict().and_then(|d| d.get("Popup")).cloned();
                self.gone.extend([Some(o), window].into_iter().flatten().filter_map(|o| if let Obj::Ref(n) = o { Some(n) } else { None }));
            }
            if let Some(d) = self.f.all.get_mut(page).and_then(Obj::dict_mut) {
                d.set("Annots", Obj::Arr(left));
            }
        }
        let numbers: Vec<u32> = self.f.all.keys().copied().collect();
        for n in numbers {
            let new = self.bare(&self.f.all[&n], 0);
            self.f.all.insert(n, new);
        }
        let Some(Obj::Ref(root)) = self.f.trailer.get("Root").cloned() else { return };
        let Some(mut d) = self.f.all.get(&root).and_then(Obj::dict).cloned() else { return };
        // A file that is only a folder for others says so here.
        d.remove("Collection");
        if let Some(mut names) = self.f.dict(&d, "Names").cloned() {
            names.strip(&["EmbeddedFiles", "JavaScript", "Renditions", "AlternatePresentations"]);
            d.set("Names", Obj::Dict(names));
        }
        self.f.all.insert(root, Obj::Dict(d));
    }

    /// A script, or what plays one of the [`MEDIA`]. A part of the text can be called like that too, but it has a parent.
    fn script(&self, o: &Obj) -> bool {
        let plays = |d: &Dict| ["Rendition", "Movie", "Sound", "GoTo3DView", "RichMediaExecute"].iter().any(|k| d.is("S", k));
        self.f.follow(o).dict().is_some_and(|d| d.is("S", "JavaScript") || plays(d) && d.get("P").is_none())
    }

    /// The name of a file, perhaps with the file itself.
    fn names_a_file(&self, d: &Dict) -> bool {
        d.is("Type", "Filespec") || d.is("Type", "F") || ["F", "UF"].iter().any(|k| matches!(self.f.get(d, k), Some(Obj::Str(_))))
    }

    /// An object without scripts and without files in it. Its keys may be names of fonts and the like, so what
    /// stands there counts too.
    fn bare(&self, o: &Obj, deep: usize) -> Obj {
        if deep > DEEP {
            return o.clone();
        }
        let dict = |d: &Dict| {
            let file = self.names_a_file(d);
            let a_file = |o: &Obj| self.f.follow(o).dict().is_some_and(|d| self.names_a_file(d));
            let keeps = |(k, v): &&(Vec<u8>, Obj)| match k.as_slice() {
                b"EF" | b"RF" => !(file || self.f.follow(v).dict().is_some_and(|d| !d.0.is_empty() && d.0.iter().all(|(_, o)| matches!(self.f.follow(o), Obj::Stream(..))))),
                b"AF" => !(a_file(v) || self.f.follow(v).arr().is_some_and(|a| a.iter().any(a_file))),
                // What happens when a page is opened, or a field is typed into.
                b"AA" => !self.f.follow(v).dict().is_some_and(|d| d.0.iter().all(|(_, o)| self.f.follow(o).dict().is_some_and(|d| d.get("S").is_some()))),
                _ => !self.script(v),
            };
            Dict(d.0.iter().filter(keeps).map(|(k, v)| (k.clone(), self.bare(v, deep + 1))).collect())
        };
        match o {
            Obj::Arr(a) => Obj::Arr(a.iter().filter(|o| !self.script(o)).map(|o| self.bare(o, deep + 1)).collect()),
            Obj::Dict(d) => Obj::Dict(dict(d)),
            Obj::Stream(d, data) => Obj::Stream(dict(d), data.clone()),
            o => o.clone(),
        }
    }

    /// Takes the notes and fields that are gone out of every list, and the copy of a form some files have beside it.
    fn forget_gone(&mut self) {
        fn strike(o: &mut Obj, gone: &HashSet<u32>) {
            match o {
                Obj::Arr(a) => {
                    a.retain(|o| !matches!(o, Obj::Ref(n) if gone.contains(n)));
                    a.iter_mut().for_each(|o| strike(o, gone));
                }
                Obj::Dict(d) | Obj::Stream(d, _) => {
                    d.0.retain(|(_, o)| !matches!(o, Obj::Ref(n) if gone.contains(n)));
                    d.0.iter_mut().for_each(|(_, o)| strike(o, gone));
                }
                _ => {}
            }
        }
        for n in &self.gone {
            self.f.all.remove(n);
        }
        self.f.all.values_mut().for_each(|o| strike(o, &self.gone));
        let Some(Obj::Ref(root)) = self.f.trailer.get("Root").cloned() else { return };
        let Some(mut d) = self.f.all.get(&root).and_then(Obj::dict).cloned() else { return };
        d.strip(&["PieceInfo", "SpiderInfo"]);
        if let Some(mut form) = self.f.dict(&d, "AcroForm").cloned()
            && form.remove("XFA")
        {
            d.set("AcroForm", Obj::Dict(form));
        }
        self.f.all.insert(root, Obj::Dict(d));
    }

    /// Other pages often list everything any page shows. Those that don't show what was replaced let go of it.
    fn let_go(&mut self, pages: &[u32]) -> Result<(), Fail> {
        if self.doomed.is_empty() {
            return Ok(());
        }
        const WHY: Fail = Fail::Refused("another page can't be read");
        let listed = |me: &Self, names: &Dict| LISTS.iter().any(|k| me.f.dict(names, k).is_some_and(|d| d.0.iter().any(|(_, o)| me.lost(o))));
        let mut above = HashSet::new();
        for &page in pages {
            let Some(names) = self.f.inherited(page, "Resources").and_then(Obj::dict).cloned() else { continue };
            if !listed(self, &names) {
                continue;
            }
            let draws = self.draws(page).map_err(|_| WHY)?;
            let names = self.only_used(names, &draws)?;
            let Some(d) = self.f.all.get_mut(&page).and_then(Obj::dict_mut) else { continue };
            d.set("Resources", Obj::Dict(names));
            let mut up = d.get("Parent").cloned();
            while let Some(Obj::Ref(n)) = up {
                if !above.insert(n) {
                    break;
                }
                up = self.f.all.get(&n).and_then(Obj::dict).and_then(|d| d.get("Parent")).cloned();
            }
        }
        for n in above {
            // Whoever had it from here has its own now.
            let names = self.f.all.get(&n).and_then(Obj::dict).and_then(|d| self.f.dict(d, "Resources")).cloned();
            if names.is_some_and(|names| listed(self, &names))
                && let Some(d) = self.f.all.get_mut(&n).and_then(Obj::dict_mut)
            {
                d.remove("Resources");
            }
        }
        // Drawings, and fonts that are drawings, have lists of their own.
        let own: Vec<(u32, Dict)> = self.f.all.iter().filter(|(n, _)| !pages.contains(n)).filter_map(|(n, o)| Some((*n, self.f.dict(o.dict()?, "Resources")?.clone()))).filter(|(_, names)| listed(self, names)).collect();
        for (n, names) in own {
            let draws = match &self.f.all[&n] {
                o @ Obj::Stream(..) => self.f.plain(o).ok_or(WHY)?,
                o => {
                    let mut all = Vec::new();
                    for (_, o) in o.dict().and_then(|d| self.f.dict(d, "CharProcs")).map_or(&[][..], |d| &d.0) {
                        all.extend(self.f.plain(self.f.follow(o)).ok_or(WHY)?);
                        all.push(b'\n');
                    }
                    all
                }
            };
            let names = self.only_used(names, &draws)?;
            if let Some(d) = self.f.all.get_mut(&n).and_then(Obj::dict_mut) {
                d.set("Resources", Obj::Dict(names));
            }
        }
        self.form_fonts();
        Ok(())
    }

    /// Forms have a list of fonts for all their fields. One nobody writes with lets go of what was replaced.
    fn form_fonts(&mut self) {
        let Some(root) = self.f.dict(&self.f.trailer, "Root").cloned() else { return };
        let Some(mut form) = self.f.dict(&root, "AcroForm").cloned() else { return };
        let Some(mut names) = self.f.dict(&form, "DR").cloned() else { return };
        let Some(mut list) = self.f.dict(&names, "Font").cloned().filter(|d| d.0.iter().any(|(_, o)| self.lost(o))) else { return };
        fn styles(o: &Obj, into: &mut Vec<u8>) {
            match o {
                Obj::Arr(a) => a.iter().for_each(|o| styles(o, into)),
                Obj::Dict(d) | Obj::Stream(d, _) => d.0.iter().for_each(|(k, o)| match o {
                    Obj::Str(s) if k == b"DA" => {
                        into.extend(s);
                        into.push(b' ');
                    }
                    o => styles(o, into),
                }),
                _ => {}
            }
        }
        let mut used = Vec::new();
        self.f.all.values().for_each(|o| styles(o, &mut used));
        let called = |k: &[u8]| used.windows(k.len() + 1).any(|w| w[0] == b'/' && &w[1..] == k);
        list.0.retain(|(k, o)| called(k) || !self.lost(o));
        names.set("Font", Obj::Dict(list));
        form.set("DR", Obj::Dict(names));
        let Some(Obj::Ref(n)) = self.f.trailer.get("Root").cloned() else { return };
        if let Some(d) = self.f.all.get_mut(&n).and_then(Obj::dict_mut) {
            d.set("AcroForm", Obj::Dict(form));
        }
    }

    /// The list without what was replaced and isn't shown here.
    fn only_used(&self, mut names: Dict, draws: &[u8]) -> Result<Dict, Fail> {
        let mut used: HashSet<Vec<u8>> = HashSet::new();
        let mut texts = vec![(draws.to_vec(), 0)];
        while let Some((text, deep)) = texts.pop() {
            let mut r = Reader::new(&text, 0, true);
            let mut before = None;
            loop {
                r.skip();
                if r.at >= text.len() {
                    break;
                }
                match r.next().ok_or(Fail::Refused("another page can't be read"))? {
                    Obj::Op(w) if w == b"BI" => r.at = small_picture(&text, r.at).ok_or(Fail::Refused("another page can't be read"))?,
                    Obj::Op(w) => {
                        if let (b"Do" | b"BDC" | b"DP" | b"scn" | b"SCN" | b"Tf" | b"gs" | b"sh", Some(Obj::Name(n))) = (w.as_slice(), before.take()) {
                            // A drawing without a list of its own uses this one.
                            if used.insert(n.clone())
                                && deep < 20
                                && let Some(o) = std::str::from_utf8(&n).ok().and_then(|n| self.f.get(self.f.dict(&names, "XObject")?, n))
                                && o.dict().is_some_and(|d| d.is("Subtype", "Form") && d.get("Resources").is_none())
                            {
                                texts.push((self.f.plain(o).ok_or(Fail::Refused("another page can't be read"))?, deep + 1));
                            }
                        }
                    }
                    // The size of a font comes after its name.
                    Obj::Num(_) => {}
                    o => before = Some(o),
                }
            }
        }
        for kind in LISTS {
            if let Some(mut list) = self.f.dict(&names, kind).cloned() {
                list.0.retain(|(k, o)| used.contains(k) || !self.lost(o));
                names.set(kind, Obj::Dict(list));
            }
        }
        Ok(names)
    }

    /// The file's own outline of its text, for screen readers: descriptions of what was cut go.
    fn descriptions(&mut self) -> Result<(), Fail> {
        let Some(Obj::Ref(root)) = self.f.trailer.get("Root").cloned() else { return Ok(()) };
        let Some(tree) = self.f.all.get(&root).and_then(Obj::dict).and_then(|d| d.get("StructTreeRoot")).cloned() else { return Ok(()) };
        self.described(tree, None, &mut HashSet::new(), 0).map(drop).ok_or(Fail::Refused("too deep"))
    }

    /// The same part again, and whether something in it was cut.
    fn described(&mut self, o: Obj, page: Option<u32>, seen: &mut HashSet<u32>, deep: usize) -> Option<(Obj, bool)> {
        if deep > 150 {
            return None;
        }
        Some(match o {
            Obj::Num(n) => {
                let cut = page.and_then(|p| self.hit.get(&p)).is_some_and(|h| h.as_ref().is_none_or(|h| h.contains(&(n as i64))));
                (o, cut)
            }
            Obj::Arr(a) => {
                let (mut out, mut cut) = (Vec::with_capacity(a.len()), false);
                for o in a {
                    let (o, c) = self.described(o, page, seen, deep + 1)?;
                    out.push(o);
                    cut |= c;
                }
                (Obj::Arr(out), cut)
            }
            Obj::Ref(n) => {
                if self.gone.contains(&n) {
                    return Some((o, true));
                }
                if !seen.insert(n) {
                    return Some((o, false));
                }
                let Some(own @ (Obj::Dict(_) | Obj::Arr(_) | Obj::Num(_))) = self.f.all.get(&n).cloned() else { return Some((o, false)) };
                let (new, cut) = self.described(own, page, seen, deep + 1)?;
                self.f.all.insert(n, new);
                (o, cut)
            }
            Obj::Dict(mut d) => {
                let page = match d.get("Pg") {
                    Some(Obj::Ref(p)) => Some(*p),
                    _ => page,
                };
                if d.is("Type", "OBJR") {
                    let cut = matches!(d.get("Obj"), Some(Obj::Ref(n)) if self.gone.contains(n));
                    return Some((Obj::Dict(d), cut));
                }
                if let Some(n) = d.get("MCID").cloned() {
                    let cut = self.described(n, page, seen, deep + 1)?.1;
                    return Some((Obj::Dict(d), cut));
                }
                let mut cut = false;
                if let Some(k) = d.get("K").cloned() {
                    let (k, c) = self.described(k, page, seen, deep + 1)?;
                    d.set("K", k);
                    cut = c;
                }
                // Described without a place of its own on a page that was cut: it may tell of what is gone.
                let nowhere = d.get("K").is_none() && page.is_some_and(|p| self.hit.contains_key(&p));
                if cut || nowhere {
                    d.strip(&["ActualText", "Alt", "E", "T", "PhoneticAlphabet", "Phoneme", "AF"]);
                    let told = |o: &Obj| self.f.follow(o).dict().is_some_and(|a| ["Summary", "Contents", "Desc"].iter().any(|k| a.get(k).is_some()));
                    if d.get("A").is_some_and(|a| told(a) || self.f.follow(a).arr().is_some_and(|a| a.iter().any(told))) {
                        d.remove("A");
                    }
                }
                (Obj::Dict(d), cut)
            }
            o => (o, false),
        })
    }

    /// The file's title and its bookmarks may say the same words. Where they do, they are taken out there too.
    fn titles(&mut self, said: &Said) {
        if said.0.is_empty() {
            return;
        }
        let Some(root) = self.f.dict(&self.f.trailer, "Root").cloned() else { return };
        // Of the file's details only what is written in words: dates and programs' names stay.
        if let Some(mut info) = self.f.dict(&self.f.trailer, "Info").cloned() {
            info.0.retain(|(k, v)| matches!(k.as_slice(), b"CreationDate" | b"ModDate" | b"Producer" | b"Creator") || !matches!(self.f.follow(v), Obj::Str(s) if said.same(s)));
            let info = self.f.add(Obj::Dict(info));
            self.f.trailer.set("Info", Obj::Ref(info));
        }
        if let Some(o) = self.f.get(&root, "Metadata")
            && self.f.plain(o).is_none_or(|b| said.tells(&b))
            && let Some(Obj::Ref(n)) = self.f.trailer.get("Root").cloned()
            && let Some(d) = self.f.all.get_mut(&n).and_then(Obj::dict_mut)
        {
            d.remove("Metadata");
        }
        let (mut next, mut seen) = (vec![root.get("Outlines").cloned()], HashSet::new());
        while let Some(o) = next.pop() {
            let Some(Obj::Ref(n)) = o else { continue };
            if !seen.insert(n) {
                continue;
            }
            let Some(d) = self.f.all.get_mut(&n).and_then(Obj::dict_mut) else { continue };
            next.extend([d.get("First").cloned(), d.get("Next").cloned()]);
            let title = d.get("Title").cloned();
            if let Some(o) = title
                && matches!(self.f.follow(&o), Obj::Str(s) if said.same(s))
                && let Some(d) = self.f.all.get_mut(&n).and_then(Obj::dict_mut)
            {
                d.set("Title", Obj::Str(b"---".to_vec()));
            }
        }
    }

    /// Leaves out who made the file and with what. Of its details only those stay that are known to say something else:
    /// some programs add a company, or who saved it last. The second copy of them, in XML, goes whole, with its history.
    fn makers(&mut self) {
        self.writers();
        const STAYS: [&[u8]; 6] = [b"Title", b"Subject", b"Keywords", b"CreationDate", b"ModDate", b"Trapped"];
        let mut info = self.f.dict(&self.f.trailer, "Info").cloned().unwrap_or(Dict(Vec::new()));
        info.0.retain(|(k, _)| STAYS.contains(&k.as_slice()));
        if info.get("Title").is_none()
            && let Some(xml) = self.f.dict(&self.f.trailer, "Root").and_then(|d| self.f.get(d, "Metadata")).and_then(|o| self.f.plain(o))
            && let Some(title) = xml_title(&String::from_utf8_lossy(&xml))
        {
            info.set("Title", Obj::Str(wide(&title)));
        }
        let info = self.f.add(Obj::Dict(info));
        self.f.trailer.set("Info", Obj::Ref(info));
        // Pictures and fonts can have such a copy of their own.
        let about: HashSet<u32> = self.f.all.iter().filter(|(_, o)| matches!(o, Obj::Stream(d, _) if d.is("Type", "Metadata") || d.is("Subtype", "XML"))).map(|(n, _)| *n).collect();
        fn strike(o: &mut Obj, about: &HashSet<u32>) {
            match o {
                Obj::Arr(a) => a.iter_mut().for_each(|o| strike(o, about)),
                Obj::Dict(d) | Obj::Stream(d, _) => {
                    d.0.retain(|(k, o)| k != b"Metadata" || !matches!(o, Obj::Ref(n) if about.contains(n)));
                    d.0.iter_mut().for_each(|(_, o)| strike(o, about));
                }
                _ => {}
            }
        }
        self.f.all.values_mut().for_each(|o| strike(o, &about));
    }

    /// Leaves out who wrote the notes, also where other notes repeat it: Acrobat answers with "Accepted set by" and the
    /// name. What stands on the page itself stays, for it is there to be marked.
    fn writers(&mut self) {
        // The name of a form's field is kept in the same place, and is needed.
        let note = |d: &Dict| d.get("Rect").is_some() && d.get("Subtype").is_some() && !d.is("Subtype", "Widget");
        fn each(o: &mut Obj, to: &mut dyn FnMut(&mut Dict)) {
            match o {
                Obj::Arr(a) => a.iter_mut().for_each(|o| each(o, to)),
                Obj::Dict(d) | Obj::Stream(d, _) => {
                    to(d);
                    d.0.iter_mut().for_each(|(_, o)| each(o, to));
                }
                _ => {}
            }
        }
        // Texts can be objects of their own.
        let texts: HashMap<u32, String> = self.f.all.iter().filter_map(|(n, o)| if let Obj::Str(s) = o { Some((*n, text(s))) } else { None }).collect();
        let said = |o: Option<&Obj>| match o {
            Some(Obj::Str(s)) => text(s),
            Some(Obj::Ref(n)) => texts.get(n).cloned().unwrap_or_default(),
            _ => String::new(),
        };
        let mut names = Vec::new();
        self.f.all.values_mut().for_each(|o| each(o, &mut |d| {
            if note(d) {
                names.push(said(d.get("T")).trim().to_string());
                // Apple's programs keep a second copy of the note there.
                d.strip(&["T", "AAPL:AKExtras"]);
            }
        }));
        names.retain(|n| !n.is_empty());
        names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        names.dedup();
        self.f.all.values_mut().for_each(|o| each(o, &mut |d| {
            if !note(d) || d.is("Subtype", "FreeText") {
                return;
            }
            if d.get("StateModel").is_some() {
                d.strip(&["Contents", "RC", "Subj"]);
            }
            for key in ["Contents", "Subj"] {
                let was = said(d.get(key));
                let now = names.iter().fold(was.clone(), |s, n| without(&s, n));
                if now != was {
                    d.set(key, Obj::Str(wide(&now)));
                    d.strip(&["RC"]);
                }
            }
            // The same text once more, with its look. As an object of its own it can't be searched here.
            let rich = said(d.get("RC")).replace("&amp;", "&");
            if names.iter().any(|n| without(&rich, n) != rich) || !names.is_empty() && rich.is_empty() {
                d.strip(&["RC"]);
            }
        }));
    }

    /// What nobody sees can say the same words anywhere in the file: where a link goes, the name of the place it jumps
    /// to, what a picture is called for screen readers, the name of a field.
    fn elsewhere(&mut self, said: &Said) {
        let Some(Obj::Ref(root)) = self.f.trailer.get("Root").cloned() else { return };
        let Some(mut d) = self.f.all.get(&root).and_then(Obj::dict).cloned() else { return };
        if said.0.is_empty() {
            return;
        }
        // Places with a name that tells: the links to them get the place itself.
        let mut places = HashMap::new();
        let place = |o: &Obj| match self.f.follow(o) {
            Obj::Dict(d) => self.f.get(d, "D").cloned().unwrap_or(Obj::Null),
            o => o.clone(),
        };
        if let Some(mut named) = self.f.dict(&d, "Dests").cloned() {
            named.0.retain(|(k, o)| !said.tells(k) || places.insert(k.clone(), place(o)).is_some());
            d.set("Dests", Obj::Dict(named));
        }
        if let Some(mut names) = self.f.dict(&d, "Names").cloned()
            && let Some(tree) = names.get("Dests").cloned()
        {
            let (mut all, mut next, mut seen) = (Vec::new(), vec![tree], HashSet::new());
            while let Some(o) = next.pop() {
                if matches!(o, Obj::Ref(n) if !seen.insert(n)) {
                    continue;
                }
                let Some(d) = self.f.follow(&o).dict() else { continue };
                next.extend(self.f.get(d, "Kids").and_then(Obj::arr).unwrap_or(&[]).iter().rev().cloned());
                for pair in self.f.get(d, "Names").and_then(Obj::arr).unwrap_or(&[]).chunks_exact(2) {
                    let Obj::Str(name) = self.f.follow(&pair[0]) else { continue };
                    if said.tells(name) {
                        places.insert(name.clone(), place(&pair[1]));
                    } else {
                        all.extend([Obj::Str(name.clone()), pair[1].clone()]);
                    }
                }
            }
            if !places.is_empty() {
                names.set("Dests", Obj::Dict(Dict(vec![(b"Names".to_vec(), Obj::Arr(all))])));
                d.set("Names", Obj::Dict(names));
            }
        }
        self.f.all.insert(root, Obj::Dict(d));
        let numbers: Vec<u32> = self.f.all.keys().copied().collect();
        for n in numbers {
            let new = self.hushed(&self.f.all[&n], n, said, &places, 0);
            self.f.all.insert(n, new);
        }
    }

    fn hushed(&self, o: &Obj, n: u32, said: &Said, places: &HashMap<Vec<u8>, Obj>, deep: usize) -> Obj {
        if deep > DEEP {
            return o.clone();
        }
        let dict = |d: &Dict| {
            let part = d.get("S").is_some() && d.get("P").is_some();
            let note = d.get("Subtype").is_some() && d.get("Rect").is_some() && !d.is("Subtype", "Widget");
            let jump = d.is("S", "GoTo");
            let one = |(k, v): &(Vec<u8>, Obj)| {
                let is = self.f.follow(v);
                let same = matches!(is, Obj::Str(s) if said.same(s));
                let new = match k.as_slice() {
                    b"ActualText" | b"Alt" | b"E" | b"TU" | b"TM" | b"Phoneme" | b"Summary" | b"Desc" if same => return None,
                    b"Contents" if same && d.is("Subtype", "Link") => return None,
                    b"T" if same && (part || note) => return None,
                    // A field needs a name of its own.
                    b"T" if same => Obj::Str(format!("Field {n}").into_bytes()),
                    b"Name" if same && d.is("Type", "OCG") => Obj::Str(b"---".to_vec()),
                    b"A" | b"PA" if is.dict().is_some_and(|a| a.get("S").is_some() && !a.is("S", "GoTo")) && self.told(is, said, 0) => return None,
                    b"Dest" | b"D" if k == b"Dest" || jump => match is {
                        Obj::Str(name) | Obj::Name(name) if places.contains_key(name) => match &places[name] {
                            Obj::Null => return None,
                            o => o.clone(),
                        },
                        _ => v.clone(),
                    },
                    _ => self.hushed(v, n, said, places, deep + 1),
                };
                Some((k.clone(), new))
            };
            Dict(d.0.iter().filter_map(one).collect())
        };
        match o {
            Obj::Arr(a) => Obj::Arr(a.iter().map(|o| self.hushed(o, n, said, places, deep + 1)).collect()),
            Obj::Dict(d) => Obj::Dict(dict(d)),
            Obj::Stream(d, data) => Obj::Stream(dict(d), data.clone()),
            o => o.clone(),
        }
    }

    /// Whether an action has the words in an address or a file's name, also in what follows it.
    fn told(&self, o: &Obj, said: &Said, deep: usize) -> bool {
        deep < 20
            && match self.f.follow(o) {
                Obj::Str(s) => said.tells(s),
                Obj::Arr(a) => a.iter().any(|o| self.told(o, said, deep + 1)),
                // Not the whole page an action may point to.
                Obj::Dict(d) if d.get("Parent").is_none() && d.get("P").is_none() => d.0.iter().any(|(_, o)| self.told(o, said, deep + 1)),
                _ => false,
            }
    }
}

/// The words that were cut: as they are, and only their letters and numbers.
struct Said(Vec<(String, String)>);

impl Said {
    fn new(said: &[String]) -> Said {
        // Two letters are part of many words, but a whole name in Chinese, Japanese and Korean.
        let long = |s: &str| s.chars().count() >= 3 || s.chars().count() == 2 && s.chars().all(|c| c >= '\u{2E80}');
        Said(said.iter().map(|s| (plain(s), close(s))).filter(|(_, s)| long(s)).collect())
    }

    /// Says one of them, or is a part of one.
    fn same(&self, s: &[u8]) -> bool {
        let t = plain(&text(s));
        self.tells(s) || t.chars().count() >= 3 && self.0.iter().any(|(s, _)| s.contains(&t))
    }

    /// Says one of them, also written as in an address: "anna-schmidt", "%D0%97".
    fn tells(&self, s: &[u8]) -> bool {
        let hex = |c: u8| (c as char).to_digit(16).map(|n| n as u8);
        let (mut open, mut k) = (Vec::with_capacity(s.len()), 0);
        while k < s.len() {
            match s[k..] {
                [b'%', a, b, ..] if let (Some(a), Some(b)) = (hex(a), hex(b)) => {
                    open.push(a << 4 | b);
                    k += 3;
                }
                _ => {
                    open.push(s[k]);
                    k += 1;
                }
            }
        }
        [text(s), String::from_utf8_lossy(s).into_owned(), String::from_utf8_lossy(&open).into_owned()].iter().any(|t| {
            let t = close(t);
            self.0.iter().any(|(_, s)| t.contains(s.as_str()))
        })
    }
}

/// A text as a PDF keeps it.
fn wide(s: &str) -> Vec<u8> {
    if s.is_ascii() { s.as_bytes().to_vec() } else { [0xFEFF].into_iter().chain(s.encode_utf16()).flat_map(u16::to_be_bytes).collect() }
}

/// Without this name, where it stands by itself: "An" isn't taken out of "Answer".
fn without(s: &str, name: &str) -> String {
    let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() && c < '\u{2E80}');
    let (mut out, mut rest) = (String::with_capacity(s.len()), s);
    while let Some(at) = rest.find(name) {
        let (before, after) = (&rest[..at], &rest[at + name.len()..]);
        let last = before.chars().next_back().or(out.chars().next_back());
        out += before;
        if part(last) && part(name.chars().next()) || part(after.chars().next()) && part(name.chars().next_back()) {
            out += name;
        }
        rest = after;
    }
    out + rest
}

/// Only letters and numbers, small.
fn close(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The title a file's details in XML give.
fn xml_title(xml: &str) -> Option<String> {
    let inside = xml.split_once("<dc:title")?.1.split_once("</dc:title>")?.0;
    let first = inside.split_once("<rdf:li")?.1.split_once('>')?.1.split_once('<')?.0;
    Some(crate::books::xml::unescape(first).trim().to_string()).filter(|t| !t.is_empty())
}

/// Small letters, with one space where there are more.
fn plain(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A text as PDFs write their titles.
fn text(s: &[u8]) -> String {
    let wide = |s: &[u8], big: bool| {
        let units: Vec<u16> = s.chunks_exact(2).map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    match s {
        [0xFE, 0xFF, rest @ ..] => wide(rest, true),
        [0xFF, 0xFE, rest @ ..] => wide(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        s => s.iter().map(|c| *c as char).collect(),
    }
}

/// Reads "c [w w w]" and "c c w" (or three numbers for each `w`).
fn each(list: &[Obj], f: &File, many: usize, tell: &mut dyn FnMut(u32, &[f64])) -> Option<()> {
    let mut k = 0;
    while k < list.len() {
        let first = list[k].num()? as u32;
        match list.get(k + 1)? {
            Obj::Arr(a) => {
                let a: Vec<f64> = a.iter().filter_map(|o| f.follow(o).num()).collect();
                a.chunks_exact(many).zip(first..).for_each(|(w, c)| tell(c, w));
                k += 2;
            }
            last => {
                let last = (last.num()? as u32).min(65_535);
                let w = nums_of(list.get(k + 2..k + 2 + many)?)?;
                (first..=last).for_each(|c| tell(c, &w));
                k += 2 + many;
            }
        }
    }
    Some(())
}

fn nums_of(a: &[Obj]) -> Option<Vec<f64>> {
    a.iter().map(Obj::num).collect()
}

/// Where a picture written between the commands ends.
fn small_picture(c: &[u8], from: usize) -> Option<usize> {
    let mut r = Reader::new(c, from, true);
    while r.next()? != Obj::Op(b"ID".to_vec()) {}
    let mut k = r.at + 1;
    loop {
        let e = k + c.get(k..)?.windows(2).position(|w| w == b"EI")?;
        let edge = |c: Option<&u8>| c.is_none_or(|c| c.is_ascii_whitespace() || *c == 0);
        // Letters like that can be in the picture: what follows has to look like commands.
        if edge(c.get(e.wrapping_sub(1))) && edge(c.get(e + 2)) && c[e + 2..].iter().take(16).all(|c| (32..127).contains(c) || c.is_ascii_whitespace()) {
            return Some(e + 2);
        }
        k = e + 2;
    }
}

/// How many colours the dots of a JPEG are made of, as it says itself.
fn jpeg_parts(b: &[u8]) -> Option<u8> {
    let mut k = 2;
    loop {
        while *b.get(k)? != 0xFF || matches!(*b.get(k + 1)?, 0xFF | 0) {
            k += 1;
        }
        let kind = b[k + 1];
        if matches!(kind, 0xC0..=0xCF) && !matches!(kind, 0xC4 | 0xC8 | 0xCC) {
            return b.get(k + 9).copied();
        }
        k += 2 + (usize::from(*b.get(k + 2)?) << 8 | usize::from(*b.get(k + 3)?));
    }
}

fn jpeg(dots: &[u8], wide: usize, high: usize, grey: bool) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let pic = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92);
    let kind = if grey { image::ExtendedColorType::L8 } else { image::ExtendedColorType::Rgb8 };
    image::ImageEncoder::write_image(pic, dots, wide as u32, high as u32, kind).ok()?;
    Some(out)
}

/// The outline of a shape on the page, with curves as many short lines.
fn flat(s: &Shape, m: &Matrix) -> Vec<[f64; 2]> {
    let mut out = vec![at(m, s.start)];
    for p in &s.pieces {
        let from = *out.last().unwrap();
        match p {
            Piece::Line(p) => out.push(at(m, *p)),
            Piece::Curve(a, b, c) => {
                let (a, b, c) = (at(m, *a), at(m, *b), at(m, *c));
                let far = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]);
                let n = ((far(from, a) + far(a, b) + far(b, c)).sqrt() * 3.0).clamp(8.0, 200.0) as usize;
                for k in 1..=n {
                    let t = k as f64 / n as f64;
                    let u = 1.0 - t;
                    let at = |d: usize| u * u * u * from[d] + 3.0 * u * u * t * a[d] + 3.0 * u * t * t * b[d] + t * t * t * c[d];
                    out.push([at(0), at(1)]);
                }
            }
        }
    }
    if s.closed {
        out.push(out[0]);
    }
    out
}

/// The part of a line that is inside a mark, from 0 to 1.
fn inside(p: [f64; 2], q: [f64; 2], m: &Mark) -> Option<(f64, f64)> {
    let (mut a, mut z) = (0.0f64, 1.0f64);
    for d in 0..2 {
        let by = q[d] - p[d];
        if by.abs() < 1e-9 {
            if p[d] <= m[d] || p[d] >= m[d + 2] {
                return None;
            }
        } else {
            let (s, t) = ((m[d] - p[d]) / by, (m[d + 2] - p[d]) / by);
            a = a.max(s.min(t));
            z = z.min(s.max(t));
        }
    }
    (z > a).then_some((a, z))
}

fn point(out: &mut Vec<u8>, to: &Matrix, p: [f64; 2], op: &str) {
    let [x, y] = at(to, p);
    say(out, x);
    say(out, y);
    out.extend(op.bytes());
    out.push(b'\n');
}

/// An area without the part under the marks. The plane around them is cut into boxes, and the area with each of those.
fn area(edges: &[Vec<[f64; 2]>], marks: &[Mark], to: &Matrix, out: &mut Vec<u8>) {
    let b = around(edges.iter().flatten().copied());
    let mut boxes = vec![[b[0] - 1.0, b[1] - 1.0, b[2] + 1.0, b[3] + 1.0]];
    for m in marks {
        boxes = boxes.into_iter().flat_map(|c| {
            if !touch(&c, m) {
                return vec![c];
            }
            let (low, high) = (c[1].max(m[1]), c[3].min(m[3]));
            let parts = [[c[0], c[1], c[2], low], [c[0], high, c[2], c[3]], [c[0], low, c[0].max(m[0]), high], [c[2].min(m[2]), low, c[2], high]];
            parts.into_iter().filter(|p| p[2] > p[0] && p[3] > p[1]).collect()
        }).collect();
    }
    let mut any = false;
    for c in &boxes {
        for e in edges {
            let mut p = e.clone();
            for (d, limit, less) in [(0, c[0], false), (1, c[1], false), (0, c[2], true), (1, c[3], true)] {
                let ok = |q: &[f64; 2]| if less { q[d] <= limit } else { q[d] >= limit };
                let mut new = Vec::with_capacity(p.len() + 4);
                for k in 0..p.len() {
                    let (a, z) = (p[k], p[(k + 1) % p.len()]);
                    if ok(&a) {
                        new.push(a);
                    }
                    if ok(&a) != ok(&z) {
                        let t = (limit - a[d]) / (z[d] - a[d]);
                        let mut at = [a[0] + t * (z[0] - a[0]), a[1] + t * (z[1] - a[1])];
                        at[d] = limit;
                        new.push(at);
                    }
                }
                p = new;
            }
            if p.len() < 3 {
                continue;
            }
            for (k, q) in p.iter().enumerate() {
                point(out, to, *q, if k == 0 { "m" } else { "l" });
            }
            out.extend(b"h\n");
            any = true;
        }
    }
    if !any {
        // All of it was under a mark: an area of nothing, and not where it was.
        point(out, to, [marks[0][0], marks[0][1]], "m");
        out.extend(b"h\n");
    }
}

/// Lines without the parts under the marks. Shapes no mark is on keep their curves.
fn lines(shapes: &[Shape], edges: &[Vec<[f64; 2]>], marks: &[Mark], to: &Matrix, out: &mut Vec<u8>) {
    for (s, e) in shapes.iter().zip(edges) {
        if !e.windows(2).any(|p| marks.iter().any(|m| inside(p[0], p[1], m).is_some())) {
            let mut put = |p: &[[f64; 2]], op: &str| {
                p.iter().flatten().for_each(|n| say(out, *n));
                out.extend(op.bytes());
                out.push(b'\n');
            };
            put(&[s.start], "m");
            for p in &s.pieces {
                match p {
                    Piece::Line(p) => put(&[*p], "l"),
                    Piece::Curve(a, b, c) => put(&[*a, *b, *c], "c"),
                }
            }
            if s.closed {
                out.extend(b"h\n");
            }
            continue;
        }
        let mut pen: Option<[f64; 2]> = None;
        for p in e.windows(2) {
            let mut hidden: Vec<(f64, f64)> = marks.iter().filter_map(|m| inside(p[0], p[1], m)).collect();
            hidden.sort_by(|a, b| a.0.total_cmp(&b.0));
            hidden.push((1.0, 1.0));
            let on = |t: f64| [p[0][0] + t * (p[1][0] - p[0][0]), p[0][1] + t * (p[1][1] - p[0][1])];
            let mut done = 0.0;
            for (a, z) in hidden {
                if a > done {
                    let (from, end) = (on(done), on(a));
                    if pen != Some(from) {
                        point(out, to, from, "m");
                    }
                    point(out, to, end, "l");
                    pen = Some(if a == 1.0 { p[1] } else { end });
                }
                done = done.max(z);
            }
        }
    }
}

#[cfg(all(test, windows))]
#[path = "redact_tests.rs"]
mod tests;
