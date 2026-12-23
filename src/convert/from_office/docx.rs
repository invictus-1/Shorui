//! Word documents.

use crate::words::tr;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use super::{Rel, Seen, boxes, chart, each, exact, fresh, linked, on, piece, points, rels};
use crate::{
    books::{
        xml::{El, Node},
        zip::Zip,
    },
    convert::{
        doc::*,
        from_text::{
            by_content, numeral,
            parts::{self, LARGE, Line, MOST_CELLS, Mark, Piece, build, eq_ruby, field_link, hex, math, mono, symbol},
        },
    },
};

/// Text boxes, footnotes and tables in each other.
const DEEPEST: usize = 12;

/// How letters look. None: as without it.
#[derive(Clone, Copy, Default)]
struct Run {
    bold: Option<bool>,
    italic: Option<bool>,
    under: Option<bool>,
    strike: Option<bool>,
    caps: Option<bool>,
    hidden: Option<bool>,
    code: Option<bool>,
    shift: Option<i8>,
    color: Option<Option<u32>>,
    size: Option<f32>,
}

impl Run {
    fn read(e: Option<&El>) -> Self {
        let Some(e) = e else { return Self::default() };
        let is = |n: &str| e.child(n).map(on);
        Self {
            // Dots beside Japanese words are what bold is elsewhere.
            bold: is("b").or(e.child("em").map(|e| e.attr("val") != Some("none"))),
            italic: is("i"),
            under: is("u"),
            strike: is("strike").or(is("dstrike")),
            caps: is("caps"),
            hidden: is("vanish").or(e.child("webHidden").map(|_| false)),
            code: e.child("rFonts").and_then(|f| f.attr("ascii").or(f.attr("hAnsi"))).map(mono),
            shift: e.child("vertAlign").map(|v| match v.attr("val") {
                Some("superscript") => 1,
                Some("subscript") => -1,
                _ => 0,
            })
            // Or by hand: smaller letters, moved up or down.
            .or(e.child("position").filter(|_| e.child("sz").is_some()).and_then(|p| p.attr("val")?.parse::<i32>().ok()).map(|n| n.signum() as i8)),
            color: e.child("color").map(|c| c.attr("val").and_then(hex)),
            size: e.child("sz").and_then(|s| s.attr("val")?.parse::<f32>().ok()).map(|n| n / 2.0),
        }
    }

    fn over(&mut self, o: Run) {
        macro_rules! take { ($($f:ident)*) => { $(self.$f = o.$f.or(self.$f);)* } }
        take!(bold italic under strike caps hidden code shift color size);
    }
}

#[derive(Clone, Default)]
struct Named {
    name: String,
    base: Option<String>,
    head: Option<u8>,
    num: Option<(String, Option<u8>)>,
    align: Option<Align>,
    page: Option<bool>,
    left: Option<i32>,
    run: Run,
    quote: bool,
    toc: bool,
    dots: bool,
    /// With a line above or below.
    ruled: bool,
}

#[derive(Clone, Default)]
pub(super) struct Level {
    pub start: u32,
    pub kind: String,
    pub text: String,
    pub left: i32,
    /// The paragraph style that goes with it.
    pub style: String,
    pub plain: bool,
}

#[derive(Clone, Default)]
pub(super) struct Num {
    pub base: String,
    pub levels: Vec<Level>,
    /// Levels that start again with this list.
    pub starts: HashMap<usize, u32>,
}

#[derive(Default)]
pub(super) struct Lists {
    pub nums: HashMap<String, Num>,
    counts: HashMap<String, [Option<u32>; 9]>,
    used: HashSet<String>,
}

impl Lists {
    /// Counts on, and gives what is shown before the paragraph.
    pub fn number(&mut self, id: &str, at: usize) -> Option<(Mark, String, i32)> {
        let num = self.nums.get(id)?;
        let l = num.levels.get(at)?;
        let counts = self.counts.entry(num.base.clone()).or_default();
        if self.used.insert(id.into()) {
            for (i, s) in &num.starts {
                counts[*i] = None;
                if *i == at {
                    counts[*i] = Some(s.saturating_sub(1));
                }
            }
        }
        for (i, c) in counts.iter_mut().enumerate() {
            let start = num.starts.get(&i).copied().unwrap_or(num.levels.get(i).map_or(1, |l| l.start));
            match i.cmp(&at) {
                std::cmp::Ordering::Less => *c = c.or(Some(start)),
                std::cmp::Ordering::Equal => *c = Some(c.map_or(start, |c| c.saturating_add(1))),
                std::cmp::Ordering::Greater => *c = None,
            }
        }
        if l.kind == "bullet" {
            return Some((Mark::Dot, String::new(), l.left));
        }
        if l.kind == "none" && !l.text.contains(|c: char| c.is_alphanumeric()) || l.text.trim().is_empty() {
            return Some((Mark::None, String::new(), l.left));
        }
        let mut shown = l.text.clone();
        for i in 0..9 {
            let kind = num.levels.get(i).map_or("decimal", |k| if l.plain { "decimal" } else { &k.kind });
            shown = shown.replace(&format!("%{}", i + 1), &if kind == "none" { String::new() } else { figure(counts[i].unwrap_or(1), kind) });
        }
        let shown = shown.trim().to_string();
        let alone = l.text.replace(&format!("%{}", at + 1), "").chars().all(|c| " .)(:、．）（-".contains(c));
        let mark = match counts[at] {
            Some(n) if l.kind.starts_with("decimal") && alone => Mark::Number(n),
            _ => Mark::Label(shown.clone()),
        };
        Some((mark, shown, l.left))
    }
}

struct Field {
    code: String,
    /// Past its instruction: what comes now is shown.
    shown: bool,
    link: Option<Rc<str>>,
    age: usize,
}

impl Field {
    fn contents(&self) -> bool {
        self.code.trim_start().starts_with("TOC")
    }
}

struct Word<'a> {
    zip: &'a Zip,
    doc: Doc,
    rels: Rc<HashMap<String, Rel>>,
    styles: HashMap<String, Named>,
    usual: String,
    size: f32,
    lists: Lists,
    notes: HashMap<(bool, String), Rc<El>>,
    note_rels: [Rc<HashMap<String, Rel>>; 2],
    line: Line,
    /// What was there before a page break in this paragraph.
    before: Vec<Vec<Inline>>,
    /// What hangs on this paragraph: text boxes and pictures beside it.
    after: Vec<Block>,
    fields: Vec<Field>,
    /// The contents ended in this paragraph.
    contents: bool,
    link: Option<Rc<str>>,
    /// The list item above, and how far it is set in.
    item: Option<(u8, i32)>,
    /// The last paragraph's end was deleted.
    open: bool,
    deep: usize,
    cells: usize,
    seen: Seen,
}

pub fn read(zip: &Zip, main: &str, xml: &str) -> Result<Doc, String> {
    let links = rels(zip, main);
    let part = |kind: &str| links.values().find(|r| r.kind == kind).map(|r| r.target.clone());
    let mut w = Word {
        zip,
        doc: Doc::default(),
        rels: Rc::default(),
        styles: HashMap::new(),
        usual: String::new(),
        size: 10.0,
        lists: Lists::default(),
        notes: HashMap::new(),
        note_rels: Default::default(),
        line: Line::default(),
        before: Vec::new(),
        after: Vec::new(),
        fields: Vec::new(),
        contents: false,
        link: None,
        item: None,
        open: false,
        deep: 0,
        cells: 0,
        seen: Seen::new(),
    };
    if let Some(x) = part("styles").and_then(|p| zip.read_xml(&p)) {
        w.read_styles(&x);
    }
    if let Some(x) = part("numbering").and_then(|p| zip.read_xml(&p)) {
        w.read_numbering(&x);
    }
    for (i, kind) in ["footnotes", "endnotes"].into_iter().enumerate() {
        let Some(p) = part(kind) else { continue };
        let Some(x) = zip.read_xml(&p) else { continue };
        for k in x.kids.into_iter().flat_map(|k| if let Node::El(e) = k { e.kids } else { Vec::new() }) {
            let Node::El(e) = k else { continue };
            if let (Some(id), None | Some("normal")) = (e.attr("id"), e.attr("type")) {
                w.notes.insert((i == 1, id.to_string()), Rc::new(e));
            }
        }
        w.note_rels[i] = Rc::new(rels(zip, &p));
    }
    w.rels = Rc::new(links);

    let mut out: Vec<Piece> = Vec::new();
    // Where parts of the document end, and whether the one that starts there does so on a new page.
    let (mut ends, mut upright, mut lying): (Vec<(usize, bool)>, usize, usize) = Default::default();
    let mut chunk = None;
    let mut section = |s: &El, at: usize| {
        let new = !matches!(s.child("type").and_then(|t| t.attr("val")), Some("continuous" | "nextColumn"));
        if let Some(e) = ends.last_mut() {
            e.1 = new;
        }
        ends.push((at, false));
        let down = s.child("textDirection").and_then(|t| t.attr("val")).is_some_and(|v| matches!(v, "tbRl" | "tbRlV" | "tb" | "rl" | "rlV"));
        if down { lying += 1 } else { upright += 1 }
    };
    each(xml, "body", &mut |name, s| {
        match name {
            "sectPr" => section(&piece(s), out.len()),
            "altChunk" => chunk = piece(s).attr("id").map(String::from),
            // Tables can be far too long to be held as a whole.
            "tbl" if s.len() > 4 << 20 => {
                let mut t = Grid::default();
                each(s, "tbl", &mut |_, r| {
                    w.row(&piece(r), &mut t)?;
                    Ok(true)
                })?;
                out.push(Block::Table(t.t).into());
            }
            "sdt" if s.len() > 4 << 20 => each(s, "sdtContent", &mut |_, p| {
                w.block(&piece(p), &mut out)?;
                Ok(true)
            })?,
            _ => {
                let e = piece(s);
                w.block(&e, &mut out)?;
                if let Some(s) = e.child("pPr").and_then(|p| p.child("sectPr")) {
                    section(s, out.len());
                }
            }
        }
        Ok(true)
    })?;
    if w.open {
        w.end(&Named::default(), &mut out);
    }
    if let (Some(id), false) = (chunk, out.iter().any(|p| matches!(&p.block, Some(Block::Para(t, _)) if !plain(t).trim().is_empty()))) {
        // Some programs only wrap a web page.
        if let Some(b) = w.rels.get(&id).and_then(|r| zip.read(&r.target)) {
            if let Some(d) = by_content(&b, std::path::Path::new("")) {
                return d;
            }
        }
    }
    for (at, new) in ends.into_iter().rev() {
        if new && at <= out.len() {
            out.insert(at, Block::PageBreak.into());
        }
    }
    w.doc.vertical = lying > upright;
    w.doc.blocks = build(out, true);
    Ok(w.doc)
}

/// 1 to 9 as Word's styles for headings are called. Inside the file that's English, but other
/// programs don't all know.
fn heading(name: &str) -> Option<u8> {
    let n = ["heading", "überschrift", "titre", "título", "titolo", "kop", "見出し", "标题", "標題", "제목", "заголовок", "nagłówek"].iter().find_map(|h| name.strip_prefix(h)?.trim().parse::<u8>().ok());
    n.filter(|n| (1..=9).contains(n)).or(matches!(name, "title" | "titel" | "表題").then_some(1))
}

fn align(p: &El) -> Option<Align> {
    Some(match p.child("jc")?.attr("val")? {
        "center" => Align::Center,
        "right" | "end" => Align::End,
        "both" | "distribute" | "thaiDistribute" | "lowKashida" | "mediumKashida" | "highKashida" => Align::Justify,
        _ => Align::Start,
    })
}

fn left(p: &El) -> Option<i32> {
    let i = p.child("ind")?;
    i.attr("left").or(i.attr("start"))?.parse().ok()
}

fn outline(p: &El) -> Option<u8> {
    p.child("outlineLvl")?.attr("val")?.parse().ok()
}

fn list_of(p: &El) -> Option<(String, Option<u8>)> {
    let n = p.child("numPr")?;
    let id = n.child("numId").and_then(|i| i.attr("val")).unwrap_or("");
    Some((id.into(), n.child("ilvl").and_then(|l| l.attr("val")?.parse().ok())))
}

/// A number the way a list shows it.
fn figure(n: u32, kind: &str) -> String {
    let nth = |s: &str| s.chars().nth(n.saturating_sub(1) as usize).map(String::from).unwrap_or(n.to_string());
    match kind {
        "lowerLetter" => numeral(n, 'a'),
        "upperLetter" => numeral(n, 'A'),
        "lowerRoman" => numeral(n, 'i'),
        "upperRoman" => numeral(n, 'I'),
        "decimalZero" => format!("{n:02}"),
        "decimalFullWidth" | "decimalFullWidth2" => n.to_string().chars().filter_map(|c| char::from_u32(c as u32 + 0xfee0)).collect(),
        "decimalEnclosedCircle" | "decimalEnclosedCircleChinese" if n <= 20 => nth("①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳"),
        "aiueo" | "aiueoFullWidth" => nth("アイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヲン"),
        "iroha" | "irohaFullWidth" => nth("イロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセスン"),
        "ideographTraditional" => nth("甲乙丙丁戊己庚辛壬癸"),
        "ordinal" => format!(
            "{n}{}",
            match (n % 10, n % 100) {
                (_, 11..=13) => "th",
                (1, _) => "st",
                (2, _) => "nd",
                (3, _) => "rd",
                _ => "th",
            }
        ),
        "japaneseCounting" | "chineseCounting" | "chineseCountingThousand" | "taiwaneseCounting" | "taiwaneseCountingThousand" | "ideographDigital" | "japaneseDigitalTenThousand" if n < 10_000 => {
            let digits = "〇一二三四五六七八九";
            let one = |d: u32| digits.chars().nth(d as usize).unwrap_or('〇');
            if kind == "ideographDigital" || kind == "japaneseDigitalTenThousand" {
                return n.to_string().chars().filter_map(|c| c.to_digit(10)).map(one).collect();
            }
            let mut s = String::new();
            for (v, unit) in [(1000, "千"), (100, "百"), (10, "十")] {
                let d = n / v % 10;
                if d > 1 || d == 1 && kind.starts_with("chinese") && n >= 20 {
                    s.push(one(d));
                }
                if d > 0 {
                    s += unit;
                }
            }
            if n % 10 > 0 || n == 0 {
                s.push(one(n % 10));
            }
            s
        }
        _ => n.to_string(),
    }
}

#[derive(Default)]
struct Grid {
    t: Table,
    /// For each column, the cell that covers it from above: its row and place.
    above: HashMap<usize, (usize, usize)>,
}

impl Word<'_> {
    fn read_styles(&mut self, x: &El) {
        if let Some(d) = x.find("docDefaults") {
            let r = d.find("rPr");
            self.size = Run::read(r).size.unwrap_or(10.0);
            if let Some(l) = r.and_then(|r| r.child("lang")) {
                self.doc.meta.language = l.attr("val").unwrap_or("").into();
            }
        }
        let mut raw: HashMap<String, Named> = HashMap::new();
        for s in x.all("style").into_iter().take(20_000) {
            let Some(id) = s.attr("styleId") else { continue };
            let empty = El::default();
            let p = s.child("pPr").unwrap_or(&empty);
            let name = s.child("name").and_then(|n| n.attr("val")).unwrap_or(id).to_lowercase();
            if s.attr("type") == Some("paragraph") && matches!(s.attr("default"), Some("1" | "true" | "on")) {
                self.usual = id.into();
            }
            raw.insert(
                id.into(),
                Named {
                    head: heading(&name).or(outline(p).map(|n| n + 1)),
                    base: s.child("basedOn").and_then(|b| b.attr("val")).map(String::from),
                    num: list_of(p),
                    align: align(p),
                    page: p.child("pageBreakBefore").map(on),
                    left: left(p),
                    run: Run::read(s.child("rPr")),
                    quote: matches!(name.as_str(), "quote" | "intense quote" | "quotation" | "block quotation" | "block text" | "quotations" | "引用文" | "zitat"),
                    toc: name.starts_with("toc ") || name.starts_with("index ") || name == "table of figures" || name.starts_with("contents "),
                    dots: name.starts_with("list bullet"),
                    ruled: ruled(p),
                    name,
                },
            );
        }
        // Each with all that it takes over from others.
        for id in raw.keys() {
            let (mut all, mut at, mut left) = (Named::default(), Some(id), 20);
            while let (Some(s), 1..) = (at.and_then(|a| raw.get(a)), left) {
                if all.name.is_empty() {
                    all.name = s.name.clone();
                }
                all.head = all.head.or(s.head);
                all.num = match (all.num.take(), &s.num) {
                    // The number of the list may come from further down than the level.
                    (Some((n, l)), Some((m, k))) if n.is_empty() || l.is_none() => Some((if n.is_empty() { m.clone() } else { n }, l.or(*k))),
                    (a, b) => a.or(b.clone()),
                };
                all.align = all.align.or(s.align);
                all.page = all.page.or(s.page);
                all.left = all.left.or(s.left);
                all.quote |= s.quote;
                all.toc |= s.toc;
                all.dots |= s.dots;
                all.ruled |= s.ruled;
                let mut r = s.run;
                r.over(all.run);
                all.run = r;
                at = s.base.as_ref();
                left -= 1;
            }
            self.styles.insert(id.clone(), all);
        }
    }

    fn read_numbering(&mut self, x: &El) {
        let level = |l: &El| -> Option<(usize, Level)> {
            let get = |n: &str| l.child(n).and_then(|e| e.attr("val")).unwrap_or("");
            let kind = l.child("numFmt").map(|f| f.attr("val").unwrap_or("decimal")).unwrap_or("decimal").to_string();
            let i = l.attr("ilvl")?.parse::<usize>().ok().filter(|i| *i < 9)?;
            Some((i, Level { start: get("start").parse().unwrap_or(1), kind, text: get("lvlText").into(), left: l.child("pPr").and_then(left).unwrap_or(720 * (i as i32 + 1)), style: get("pStyle").into(), plain: l.child("isLgl").is_some_and(on) }))
        };
        let fill = |e: &El, out: &mut Vec<Level>| {
            for (i, l) in e.els().filter(|l| l.name == "lvl").filter_map(level) {
                if out.len() <= i {
                    out.resize(i + 1, Level { kind: "none".into(), start: 1, ..Default::default() });
                }
                out[i] = l;
            }
        };
        let abstracts: Vec<&El> = x.all("abstractNum").into_iter().take(20_000).collect();
        let mut bases: HashMap<&str, Vec<Level>> = HashMap::new();
        let mut by_style: HashMap<&str, &str> = HashMap::new();
        for a in &abstracts {
            let id = a.attr("abstractNumId").unwrap_or("");
            let mut v = Vec::new();
            fill(a, &mut v);
            bases.insert(id, v);
            if let Some(s) = a.child("styleLink").and_then(|s| s.attr("val")) {
                by_style.insert(s, id);
            }
        }
        for a in &abstracts {
            // "See the list of that style."
            if let Some(v) = a.child("numStyleLink").and_then(|s| s.attr("val")).and_then(|s| by_style.get(s)).and_then(|b| bases.get(b)).cloned() {
                bases.insert(a.attr("abstractNumId").unwrap_or(""), v);
            }
        }
        for n in x.all("num").into_iter().take(50_000) {
            let Some(id) = n.attr("numId") else { continue };
            let base = n.child("abstractNumId").and_then(|a| a.attr("val")).unwrap_or("");
            let mut num = Num { base: base.into(), levels: bases.get(base).cloned().unwrap_or_default(), starts: HashMap::new() };
            for o in n.els().filter(|o| o.name == "lvlOverride") {
                fill(o, &mut num.levels);
                let at = o.attr("ilvl").and_then(|i| i.parse::<usize>().ok()).filter(|i| *i < 9);
                if let (Some(i), Some(s)) = (at, o.child("startOverride").and_then(|s| s.attr("val")?.parse().ok())) {
                    num.starts.insert(i, s);
                }
            }
            self.lists.nums.insert(id.into(), num);
        }
    }

    fn block(&mut self, e: &El, out: &mut Vec<Piece>) -> Result<(), String> {
        match e.name.as_str() {
            "p" => self.para(e, out)?,
            "tbl" => {
                let mut t = Grid::default();
                for r in e.els() {
                    self.row(r, &mut t)?;
                }
                self.item = None;
                out.push(Block::Table(t.t).into());
            }
            "sdt" => {
                if !prompt(e) {
                    e.child("sdtContent").map(|c| self.blocks(c, out)).transpose()?;
                }
            }
            "AlternateContent" => {
                if let Some(c) = e.child("Choice").or(e.child("Fallback")) {
                    self.blocks(c, out)?;
                }
            }
            "ins" | "moveTo" | "customXml" | "smartTag" | "txbxContent" => self.blocks(e, out)?,
            "oMathPara" | "oMath" => {
                let mut t = Vec::new();
                math(e, Style::default(), &mut t);
                out.push(Block::Para(t, Align::Center).into());
            }
            _ => {}
        }
        Ok(())
    }

    fn blocks(&mut self, e: &El, out: &mut Vec<Piece>) -> Result<(), String> {
        e.els().try_for_each(|k| self.block(k, out))
    }

    /// Everything in a cell, footnote or text box.
    fn inside(&mut self, e: &El) -> Result<Vec<Block>, String> {
        if self.deep >= DEEPEST {
            return Ok(Vec::new());
        }
        self.deep += 1;
        let line = std::mem::take(&mut self.line);
        let (before, after, fields) = (std::mem::take(&mut self.before), std::mem::take(&mut self.after), std::mem::take(&mut self.fields));
        let (link, item, open) = (self.link.take(), self.item.take(), std::mem::take(&mut self.open));
        let mut out = Vec::new();
        self.blocks(e, &mut out)?;
        if self.open {
            self.end(&Named::default(), &mut out);
        }
        self.line = line;
        (self.before, self.after, self.fields) = (before, after, fields);
        (self.link, self.item, self.open) = (link, item, open);
        self.deep -= 1;
        Ok(build(out, false))
    }

    fn row(&mut self, r: &El, g: &mut Grid) -> Result<(), String> {
        match r.name.as_str() {
            "tr" => {}
            "sdt" => return r.child("sdtContent").map_or(Ok(()), |c| c.els().try_for_each(|k| self.row(k, g))),
            "customXml" | "ins" | "moveTo" => return r.els().try_for_each(|k| self.row(k, g)),
            _ => return Ok(()),
        }
        let empty = El::default();
        let pr = r.child("trPr").unwrap_or(&empty);
        if pr.child("del").is_some() || pr.child("hidden").is_some_and(on) {
            return Ok(());
        }
        let y = g.t.rows.len();
        if pr.child("tblHeader").is_some_and(on) && g.t.head == y {
            g.t.head += 1;
        }
        let count = |e: &El, n: &str| e.child(n).and_then(|v| v.attr("val")?.parse::<usize>().ok()).unwrap_or(0).min(1000);
        let (mut row, mut x, mut now): (Vec<Cell>, usize, HashMap<usize, (usize, usize)>) = Default::default();
        if count(pr, "gridBefore") > 0 {
            x = count(pr, "gridBefore");
            row.push(Cell { across: x as u16, down: 1, ..Default::default() });
        }
        let mut cells = Vec::new();
        fn find<'a>(e: &'a El, out: &mut Vec<&'a El>) {
            for k in e.els() {
                match k.name.as_str() {
                    "tc" => out.push(k),
                    "sdt" | "sdtContent" | "customXml" | "ins" | "moveTo" => find(k, out),
                    _ => {}
                }
            }
        }
        find(r, &mut cells);
        for c in cells {
            self.cells += 1;
            if self.cells > MOST_CELLS {
                return Err(tr(LARGE).into());
            }
            let pr = c.child("tcPr").unwrap_or(&empty);
            if pr.child("cellDel").is_some() {
                continue;
            }
            let across = count(pr, "gridSpan").max(1);
            let merge = |n: &str| pr.child(n).map(|m| m.attr("val") == Some("restart"));
            let mut blocks = self.inside(c)?;
            while matches!(blocks.last(), Some(Block::Para(t, _)) if t.is_empty()) {
                blocks.pop();
            }
            let mut home = (y, row.len());
            match (merge("vMerge"), merge("hMerge"), g.above.get(&x)) {
                (Some(false), _, Some(&(a, b))) => {
                    let top = &mut g.t.rows[a][b];
                    top.down = (y - a + 1).min(u16::MAX as usize) as u16;
                    top.blocks.append(&mut blocks);
                    home = (a, b);
                }
                (_, Some(false), _) if !row.is_empty() => {
                    let l = row.len() - 1;
                    row[l].across += across as u16;
                    row[l].blocks.append(&mut blocks);
                    home = (y, l);
                }
                _ => row.push(Cell { blocks, across: across as u16, down: 1 }),
            }
            now.insert(x, home);
            x += across;
        }
        g.above = now;
        g.t.rows.push(row);
        Ok(())
    }

    fn para(&mut self, p: &El, out: &mut Vec<Piece>) -> Result<(), String> {
        let empty = El::default();
        let pr = p.child("pPr").unwrap_or(&empty);
        let id = pr.child("pStyle").and_then(|s| s.attr("val")).unwrap_or(&self.usual).to_string();
        let named = self.styles.get(&id).cloned().unwrap_or_default();
        let head = match outline(pr) {
            Some(n) => Some(n + 1).filter(|n| *n < 10),
            None => named.head.filter(|n| *n < 10),
        };
        let run = if head.is_some() { Run { hidden: named.run.hidden, ..Default::default() } } else { Run { color: None, ..named.run } };
        self.runs(p, &run)?;
        let gone = pr.child("rPr").is_some_and(|r| r.child("del").is_some() || r.child("moveFrom").is_some());
        self.open = gone;
        if !gone {
            let num = list_of(pr).map(|(n, l)| (if n.is_empty() { named.num.as_ref().map(|n| n.0.clone()).unwrap_or_default() } else { n }, l)).or_else(|| {
                let (n, l) = named.num.clone()?;
                // A style's level is the one that names the style.
                let own = self.lists.nums.get(&n).and_then(|x| x.levels.iter().position(|l| l.style == id)).map(|i| i as u8);
                Some((n, own.or(l)))
            });
            let this = Named { head, num, align: align(pr).or(named.align), page: pr.child("pageBreakBefore").map(on).or(named.page), left: left(pr).or(named.left), ruled: ruled(pr) || named.ruled, ..named };
            self.end(&this, out);
        }
        self.fields.iter_mut().for_each(|f| f.age += 1);
        // An instruction that never ends isn't one.
        self.fields.retain(|f| f.shown || f.age < 20);
        Ok(())
    }

    /// The end of a paragraph that looks like `p`.
    fn end(&mut self, p: &Named, out: &mut Vec<Piece>) {
        self.open = false;
        let size = self.line.size();
        let mut t = self.line.done();
        let shows = |t: &[Inline]| !plain(t).trim().is_empty() || t.iter().any(|i| matches!(i, Inline::Picture(_)));
        // A page break at its end comes after it.
        let mut breaks = 0;
        while let Some(b) = if shows(&t) { None } else { self.before.pop() } {
            t.splice(0..0, b);
            breaks += 1;
        }
        let full = shows(&t);
        if p.page == Some(true) {
            out.push(Block::PageBreak.into());
        }
        for b in std::mem::take(&mut self.before) {
            if !b.is_empty() {
                out.push(Piece { block: Some(Block::Para(b, p.align.unwrap_or_default())), size, ..Default::default() });
            }
            out.push(Block::PageBreak.into());
        }
        // Word counts empty paragraphs of a list, but shows nothing there that matters.
        let num = p.num.as_ref().filter(|n| full && !n.0.is_empty() && n.0 != "0").and_then(|(n, l)| self.lists.number(n, l.unwrap_or(0).min(8) as usize).map(|m| (m, l.unwrap_or(0).min(8))));
        let num = num.or((full && p.dots && p.num.is_none()).then(|| ((Mark::Dot, String::new(), 720), 0)));
        let head = p.head.filter(|_| full && plain(&t).chars().count() < 300);
        let listed = std::mem::take(&mut self.contents) || self.fields.iter().any(Field::contents);
        let toc = p.toc || listed && plain(&t).trim_end().ends_with(|c: char| c.is_ascii_digit());
        let mut piece = Piece { size, toc, ..Default::default() };
        if head.is_some() && matches!(p.name.as_str(), "title" | "titel" | "表題") && self.doc.meta.title.is_empty() {
            self.doc.meta.title = plain(&t);
        }
        if let Some(h) = head {
            let mut b = vec![Block::Heading(h.min(6), t)];
            if let Some(((_, shown, _), _)) = num.filter(|n| !n.0.1.is_empty()) {
                parts::label(&mut b, &shown);
            }
            piece.block = b.pop();
            self.item = None;
        } else {
            match num {
                Some(((mark, _, left), level)) if mark != Mark::None => {
                    (piece.mark, piece.level) = (mark, level);
                    self.item = Some((level, p.left.unwrap_or(left)));
                }
                _ => match self.item {
                    // Set in as far as the item above, it belongs to that.
                    Some((level, left)) if full && !p.quote && left > 0 && p.left.unwrap_or(0) >= left => piece.level = level + 1,
                    _ if full => self.item = None,
                    _ => {}
                },
            }
            let line = p.ruled && t.is_empty();
            let para = if full || t.iter().any(|i| !matches!(i, Inline::Text(..) | Inline::Break)) { t } else { Vec::new() };
            let para = Block::Para(para, p.align.unwrap_or_default());
            piece.block = Some(if line { Block::Rule } else if p.quote && full && piece.mark == Mark::None { Block::Quote(vec![para]) } else { para });
        }
        let things = std::mem::take(&mut self.after);
        // A paragraph that only holds something isn't an empty line.
        if !things.is_empty() && matches!(&piece.block, Some(Block::Para(t, _)) if t.is_empty()) {
            piece.block = None;
        }
        out.push(piece);
        out.extend(things.into_iter().map(Piece::from));
        out.extend((0..breaks).map(|_| Piece::from(Block::PageBreak)));
    }

    /// Whether text counts now, and where it links to.
    fn now(&self) -> Option<Option<Rc<str>>> {
        self.fields.iter().all(|f| f.shown).then(|| self.link.clone().or_else(|| self.fields.iter().rev().find_map(|f| f.link.clone())))
    }

    fn add(&mut self, i: Inline) {
        if let Some(link) = self.now() {
            self.line.add(&link, i);
        }
    }

    fn runs(&mut self, e: &El, base: &Run) -> Result<(), String> {
        for k in e.els() {
            match k.name.as_str() {
                "r" => self.run(k, base)?,
                "hyperlink" => {
                    let to = k.attr("id").and_then(|i| self.rels.get(i)).map(|r| r.target.clone());
                    let to = match (to, k.attr("anchor")) {
                        (Some(t), Some(a)) if !t.contains('#') => Some(format!("{t}#{a}")),
                        (None, Some(a)) => Some(format!("#{a}")),
                        (t, _) => t,
                    };
                    let old = std::mem::replace(&mut self.link, to.map(Rc::from));
                    self.runs(k, base)?;
                    self.link = old;
                }
                "ins" | "moveTo" | "smartTag" | "customXml" | "bdo" | "dir" => self.runs(k, base)?,
                "sdt" if !prompt(k) => {
                    if let Some(c) = k.child("sdtContent") {
                        self.runs(c, base)?;
                    }
                }
                "fldSimple" => {
                    let code = k.attr("instr").unwrap_or("").to_string();
                    self.fields.push(Field { link: field_link(&code).map(Rc::from), code, shown: true, age: 0 });
                    self.runs(k, base)?;
                    self.fields.pop();
                }
                "bookmarkStart" => {
                    if let Some(n) = k.attr("name").filter(|n| *n != "_GoBack") {
                        self.line.add(&None, Inline::Anchor(n.into()));
                    }
                }
                "oMathPara" | "oMath" => {
                    let mut t = Vec::new();
                    math(k, Style::default(), &mut t);
                    t.into_iter().for_each(|i| self.add(i));
                }
                "AlternateContent" => {
                    let c = k.child("Choice").or(k.child("Fallback"));
                    c.map(|c| self.runs(c, base)).transpose()?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn run(&mut self, r: &El, base: &Run) -> Result<(), String> {
        let pr = r.child("rPr");
        let own = Run::read(pr);
        let mut all = *base;
        if let Some(s) = pr.and_then(|p| p.child("rStyle")).and_then(|s| s.attr("val")).and_then(|s| self.styles.get(s)) {
            let mut c = s.run;
            // Bold in a bold paragraph is meant to stand out.
            for (a, b) in [(&mut c.bold, base.bold), (&mut c.italic, base.italic), (&mut c.caps, base.caps)] {
                if *a == Some(true) && b == Some(true) {
                    *a = Some(false);
                }
            }
            all.over(c);
        }
        all.over(own);
        if all.hidden == Some(true) && r.child("fldChar").is_none() && r.child("instrText").is_none() {
            return Ok(());
        }
        let shift = all.shift.unwrap_or(0);
        let yes = |o: Option<bool>| o == Some(true);
        let style = Style { bold: yes(all.bold), italic: yes(all.italic), under: yes(all.under), strike: yes(all.strike), code: yes(all.code), raised: shift > 0, lowered: shift < 0, color: all.color.flatten() };
        let size = all.size.unwrap_or(self.size);
        let font = pr.and_then(|p| p.child("rFonts")).and_then(|f| f.attr("ascii").or(f.attr("hAnsi"))).unwrap_or("");
        // A footnote with a sign of its own: the sign comes next.
        let mut own_sign = false;
        for k in r.els() {
            match k.name.as_str() {
                "t" => {
                    let mut t = String::new();
                    exact(k, &mut t);
                    let t = if k.attr("space") == Some("preserve") { &t } else { t.trim_matches([' ', '\n', '\r', '\t']) };
                    if own_sign {
                        continue;
                    }
                    let mut t = t.replace(['\n', '\r'], " ");
                    if t.contains(|c| ('\u{f000}'..='\u{f0ff}').contains(&c)) {
                        t = t.chars().filter_map(|c| if ('\u{f000}'..='\u{f0ff}').contains(&c) { symbol(if font.is_empty() { "symbol" } else { font }, c as u32) } else { Some(c) }).collect();
                    }
                    if yes(all.caps) {
                        t = t.to_uppercase();
                    }
                    self.put(&t, style, size);
                }
                "tab" | "ptab" => self.put("\t", style, size),
                "noBreakHyphen" => self.put("\u{2011}", style, size),
                "sym" => {
                    let code = k.attr("char").and_then(|c| u32::from_str_radix(c, 16).ok()).unwrap_or(0);
                    let c = symbol(k.attr("font").unwrap_or(""), code).map(String::from).unwrap_or_default();
                    self.put(&c, style, size);
                }
                "br" if k.attr("type") == Some("page") => {
                    if self.now().is_some() {
                        let t = self.line.done();
                        self.before.push(t);
                    }
                }
                "br" | "cr" => self.add(Inline::Break),
                "footnoteReference" | "endnoteReference" => {
                    let end = k.name.starts_with('e');
                    own_sign = k.attr("customMarkFollows").is_some_and(|v| v != "0" && v != "false");
                    let note = if self.deep < DEEPEST { self.notes.remove(&(end, k.attr("id").unwrap_or("").to_string())) } else { None };
                    if let Some(n) = note {
                        let links = std::mem::replace(&mut self.rels, self.note_rels[end as usize].clone());
                        let b = self.inside(&n);
                        self.rels = links;
                        self.add(Inline::Note(b?));
                    }
                }
                "ruby" => {
                    let line = std::mem::take(&mut self.line);
                    if let Some(b) = k.child("rubyBase") {
                        self.runs(b, &Run { size: Some(size), ..all })?;
                    }
                    let base_ = std::mem::replace(&mut self.line, line).done();
                    let mut top = String::new();
                    k.child("rt").map(|t| t.all("t")).unwrap_or_default().iter().for_each(|t| exact(t, &mut top));
                    let base_ = base_.into_iter().flat_map(|i| if let Inline::Link(_, t) = i { t } else { vec![i] }).collect();
                    self.add(Inline::Ruby(base_, top));
                }
                "fldChar" => match k.attr("fldCharType") {
                    Some("begin") => {
                        if let Some(c) = k.find("checkBox") {
                            let yes = c.child("checked").or(c.child("default")).is_some_and(on);
                            self.put(if yes { "☑" } else { "☐" }, Style::default(), size);
                        }
                        if self.fields.len() < 200 {
                            self.fields.push(Field { code: String::new(), shown: false, link: None, age: 0 });
                        }
                    }
                    Some("separate") => {
                        if let Some(f) = self.fields.last_mut() {
                            f.shown = true;
                            f.link = field_link(&f.code).map(Rc::from);
                        }
                    }
                    _ => {
                        let f = self.fields.pop();
                        self.contents |= f.as_ref().is_some_and(Field::contents);
                        if let Some((base, top)) = f.and_then(|f| eq_ruby(&f.code)) {
                            self.add(Inline::Ruby(vec![Inline::Text(base, Style { raised: false, lowered: false, ..style })], top));
                        }
                    }
                },
                "instrText" => {
                    if let Some(f) = self.fields.last_mut().filter(|f| !f.shown && f.code.len() < 100_000) {
                        exact(k, &mut f.code);
                    }
                }
                "drawing" | "pict" | "object" => self.drawing(k)?,
                "AlternateContent" => {
                    let before = (self.line.count(), self.after.len());
                    for c in [k.child("Choice"), k.child("Fallback")].into_iter().flatten() {
                        if (self.line.count(), self.after.len()) == before {
                            self.run(c, base)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn put(&mut self, t: &str, style: Style, size: f32) {
        if let Some(link) = self.now() {
            self.line.text(&link, t, style, size);
        }
    }

    /// Pictures, text boxes, charts and lines, in Word's new way or its old one.
    fn drawing(&mut self, e: &El) -> Result<(), String> {
        if self.now().is_none() || self.deep >= DEEPEST {
            return Ok(());
        }
        let info = e.find("docPr");
        if info.and_then(|d| d.attr("hidden")).is_some_and(|h| h == "1" || h == "true") {
            return Ok(());
        }
        let beside = e.child("anchor").is_some();
        let alt = info.and_then(|d| d.attr("descr").or(d.attr("title"))).unwrap_or("");
        let alt = alt.split("Description automatically generated").next().unwrap_or("").split("AI-generated content may be incorrect").next().unwrap_or("").trim();
        // What is in a text box comes through its own paragraphs.
        fn own<'a>(e: &'a El, names: &[&str], out: &mut Vec<&'a El>) {
            for k in e.els() {
                if names.contains(&k.name.as_str()) {
                    out.push(k);
                } else if k.name == "AlternateContent" {
                    if let Some(c) = k.child("Choice").or(k.child("Fallback")) {
                        own(c, names, out);
                    }
                } else {
                    own(k, names, out);
                }
            }
        }
        let mut found = Vec::new();
        own(e, &["blip", "imagedata", "txbxContent", "chart", "relIds", "textpath"], &mut found);
        let one = found.iter().filter(|f| f.name == "blip" || f.name == "imagedata").count() == 1;
        for f in found {
            match f.name.as_str() {
                "blip" | "imagedata" => {
                    let id = f.attr("embed").filter(|i| !i.is_empty()).or(f.attr("id")).or(f.find("svgBlip").and_then(|s| s.attr("embed"))).unwrap_or("");
                    let links = self.rels.clone();
                    let Some(picture) = linked(self.zip, &links, id, &mut self.doc, &mut self.seen) else { continue };
                    let width = if f.name == "blip" { points(e.find("extent").and_then(|x| x.attr("cx"))) } else { shape_width(e) };
                    let shown = Shown { picture, alt: alt.into(), width: width.filter(|_| one) };
                    if beside { self.after.push(Block::Picture(shown)) } else { self.add(Inline::Picture(shown)) }
                }
                "txbxContent" => {
                    let mut b = self.inside(f)?;
                    self.after.append(&mut b);
                }
                "chart" => {
                    if let Some(r) = f.attr("id").and_then(|i| self.rels.get(i)).filter(|r| !r.outside && fresh(&r.target, &mut self.seen)) {
                        self.after.append(&mut chart(self.zip, &r.target));
                    }
                }
                "relIds" => {
                    if let Some(r) = f.attr("dm").and_then(|i| self.rels.get(i)).filter(|r| !r.outside && fresh(&r.target, &mut self.seen)) {
                        self.after.extend(boxes(self.zip, &r.target));
                    }
                }
                _ => {
                    if let Some(t) = f.attr("string").filter(|t| !t.trim().is_empty()) {
                        self.after.push(Block::Para(vec![Inline::Text(t.into(), Style { bold: true, ..Default::default() })], Align::Center));
                    }
                }
            }
        }
        if e.els().any(|s| s.attr("hr") == Some("t")) {
            self.after.push(Block::Rule);
        }
        Ok(())
    }
}

/// "Click here to enter text."
fn prompt(sdt: &El) -> bool {
    sdt.child("sdtPr").and_then(|p| p.child("showingPlcHdr")).is_some_and(on)
}

/// From style="width:200pt;height:...".
fn shape_width(e: &El) -> Option<f32> {
    let s = e.els().find_map(|s| s.attr("style"))?;
    let w = s.split(';').find_map(|p| p.trim().strip_prefix("width:"))?.trim();
    let (n, unit) = w.split_at(w.find(|c: char| c.is_alphabetic()).unwrap_or(w.len()));
    let n: f32 = n.parse().ok()?;
    let n = match unit {
        "in" => n * 72.0,
        "cm" => n * 72.0 / 2.54,
        "mm" => n * 72.0 / 25.4,
        "px" => n * 0.75,
        _ => n,
    };
    Some(n).filter(|n| *n > 1.0 && *n < 10_000.0)
}

fn ruled(p: &El) -> bool {
    p.child("pBdr").is_some_and(|b| b.els().any(|l| matches!(l.name.as_str(), "top" | "bottom" | "between") && on(l) && l.attr("val") != Some("nil")))
}

#[cfg(test)]
mod tests {
    use super::super::made;
    use super::*;

    const STYLES: &str = r#"<w:styles><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="22"/><w:lang w:val="en-GB"/></w:rPr></w:rPrDefault></w:docDefaults>
        <w:style w:type="paragraph" w:default="1" w:styleId="Standard"><w:name w:val="Normal"/></w:style>
        <w:style w:type="paragraph" w:styleId="berschrift1"><w:name w:val="heading 1"/><w:basedOn w:val="Standard"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="Mine"><w:name w:val="My Head"/><w:basedOn w:val="berschrift1"/></w:style>
        <w:style w:type="paragraph" w:styleId="H2"><w:name w:val="heading 2"/><w:pPr><w:numPr><w:numId w:val="2"/></w:numPr></w:pPr></w:style>
        <w:style w:type="paragraph" w:styleId="Q"><w:name w:val="Quote"/></w:style><w:style w:type="character" w:styleId="Fett"><w:name w:val="Strong"/><w:rPr><w:b/></w:rPr></w:style></w:styles>"#;
    const NUMBERS: &str = r#"<w:numbering><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl><w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%2)"/></w:lvl><w:lvl w:ilvl="2"><w:numFmt w:val="bullet"/><w:lvlText w:val="x"/></w:lvl></w:abstractNum>
        <w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1"/></w:lvl><w:lvl w:ilvl="1"><w:start w:val="4"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1.%2"/><w:pStyle w:val="H2"/></w:lvl></w:abstractNum>
        <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num><w:num w:numId="3"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="1"/></w:lvlOverride></w:num></w:numbering>"#;
    const RELS: &str = r#"<Relationships><Relationship Id="s" Type="x/styles" Target="styles.xml"/><Relationship Id="n" Type="x/numbering" Target="numbering.xml"/><Relationship Id="f" Type="x/footnotes" Target="footnotes.xml"/><Relationship Id="p" Type="x/image" Target="media/a.gif"/><Relationship Id="l" Type="x/hyperlink" Target="https://x.y/" TargetMode="External"/></Relationships>"#;

    fn doc(body: &str) -> Doc {
        let xml = format!("<w:document><w:body>{body}</w:body></w:document>");
        made(
            "a.docx",
            &[
                ("_rels/.rels", r#"<Relationships><Relationship Id="1" Type="x/officeDocument" Target="/word/document.xml"/></Relationships>"#),
                ("word/document.xml", &xml),
                ("word/_rels/document.xml.rels", RELS),
                ("word/styles.xml", STYLES),
                ("word/numbering.xml", NUMBERS),
                ("word/footnotes.xml", r#"<w:footnotes><w:footnote w:type="separator" w:id="0"><w:p/></w:footnote><w:footnote w:id="2"><w:p><w:r><w:footnoteRef/></w:r><w:r><w:t xml:space="preserve"> Note</w:t></w:r></w:p></w:footnote></w:footnotes>"#),
                ("word/media/a.gif", "GIF89a----"),
                ("docProps/core.xml", "<cp:coreProperties><dc:title>T</dc:title><dc:creator>A;B</dc:creator></cp:coreProperties>"),
            ],
        )
        .unwrap()
    }

    fn t(s: &str) -> Inline {
        Inline::Text(s.into(), Style::default())
    }

    fn p(s: &str) -> Block {
        Block::Para(vec![t(s)], Align::Start)
    }

    #[test]
    fn styles_and_lists() {
        let l = |num: u8, lvl: u8, s: &str| format!(r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{lvl}"/><w:numId w:val="{num}"/></w:numPr></w:pPr><w:r><w:t>{s}</w:t></w:r></w:p>"#);
        let d = doc(&format!(r#"<w:p><w:pPr><w:pStyle w:val="Mine"/></w:pPr><w:r><w:t>One</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="H2"/></w:pPr><w:r><w:t>Two</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="H2"/></w:pPr><w:r><w:t>Three</w:t></w:r></w:p>{}{}{}{}<w:p><w:r><w:t xml:space="preserve">x </w:t></w:r><w:r><w:rPr><w:rStyle w:val="Fett"/></w:rPr><w:t>b</w:t></w:r></w:p>{}{}"#, l(1, 0, "a"), l(1, 1, "b"), l(1, 2, "c"), l(1, 0, "d"), l(1, 0, "e"), l(3, 0, "f")));
        assert_eq!((d.meta.title.as_str(), d.meta.author.as_str(), d.meta.language.as_str()), ("T", "A, B", "en-GB"));
        assert_eq!(d.blocks[..3], [Block::Heading(1, vec![t("One")]), Block::Heading(2, vec![t("1.4 Two")]), Block::Heading(2, vec![t("1.5 Three")])]);
        assert_eq!(d.blocks[3], Block::List(Some(1), vec![vec![p("a"), p("a) b"), Block::List(None, vec![vec![p("c")]])], vec![p("d")]]));
        assert_eq!(d.blocks[4], Block::Para(vec![t("x "), Inline::Text("b".into(), Style { bold: true, ..Default::default() })], Align::Start));
        assert_eq!(d.blocks[5..], [Block::List(Some(3), vec![vec![p("e")]]), Block::List(Some(1), vec![vec![p("f")]])]);
    }

    #[test]
    fn everything_in_a_line() {
        let d = doc(
            r##"<w:p><w:bookmarkStart w:name="here"/><w:ins><w:r><w:t>new</w:t></w:r></w:ins><w:del><w:r><w:delText>old</w:delText></w:r></w:del><w:r><w:t xml:space="preserve"> a</w:t><w:softHyphen/><w:t>b</w:t><w:footnoteReference w:id="2"/></w:r><w:hyperlink r:id="l"><w:r><w:t>web</w:t></w:r></w:hyperlink>
            <w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> HYPERLINK \l "here" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>up</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>
            <w:r><w:ruby><w:rt><w:r><w:t>かん</w:t></w:r></w:rt><w:rubyBase><w:r><w:t>漢</w:t></w:r></w:rubyBase></w:ruby></w:r><w:r><w:rPr><w:vanish/></w:rPr><w:t>no</w:t></w:r><w:r><w:sym w:font="Wingdings" w:char="F0E0"/></w:r>
            <m:oMath><m:f><m:num><m:r><m:t>1</m:t></m:r></m:num><m:den><m:r><m:t>a+b</m:t></m:r></m:den></m:f></m:oMath></w:p>
            <w:sdt><w:sdtPr/><w:sdtContent><w:p><w:r><w:t>in</w:t><w:br w:type="page"/><w:t>out</w:t></w:r></w:p></w:sdtContent></w:sdt>
            <w:p><w:pPr><w:rPr><w:del/></w:rPr></w:pPr><w:r><w:t>one </w:t></w:r></w:p><w:p><w:r><w:t>line</w:t></w:r></w:p>"##,
        );
        let Block::Para(x, _) = &d.blocks[0] else { panic!() };
        assert_eq!(x[..3], [Inline::Anchor("here".into()), t("new ab"), Inline::Note(vec![p("Note")])]);
        assert_eq!(x[3..], [Inline::Link("https://x.y/".into(), vec![t("web")]), Inline::Link("#here".into(), vec![t("up")]), Inline::Ruby(vec![t("漢")], "かん".into()), t("→1/(a+b)")]);
        assert_eq!(d.blocks[1..], [p("in"), Block::PageBreak, p("out"), p("oneline")]);
    }

    #[test]
    fn tables_and_pictures() {
        let c = |pr: &str, s: &str| format!("<w:tc><w:tcPr>{pr}</w:tcPr><w:p><w:r><w:t>{s}</w:t></w:r></w:p></w:tc>");
        let d = doc(&format!(
            r#"<w:tbl><w:tr><w:trPr><w:tblHeader/></w:trPr>{}{}</w:tr><w:tr>{}{}{}</w:tr><w:tr>{}{}{}</w:tr></w:tbl><w:p><w:r><mc:AlternateContent><mc:Choice><w:drawing><wp:anchor><wps:txbx><w:txbxContent><w:p><w:r><w:t>box</w:t></w:r></w:p></w:txbxContent></wps:txbx></wp:anchor></w:drawing></mc:Choice><mc:Fallback><w:pict><v:textbox><w:txbxContent><w:p><w:r><w:t>box</w:t></w:r></w:p></w:txbxContent></v:textbox></w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p><w:p><w:r><w:drawing><wp:inline><wp:extent cx="1270000"/><wp:docPr descr="alt"/><a:blip r:embed="p"/></wp:inline></w:drawing></w:r></w:p><w:p><w:r><w:t>with </w:t><w:pict><v:shape style="width:20pt;height:3pt"><v:imagedata r:id="p"/></v:shape></w:pict></w:r></w:p>"#,
            c("", "h"),
            c(r#"<w:gridSpan w:val="2"/>"#, "i"),
            c(r#"<w:vMerge w:val="restart"/>"#, "a"),
            c("", "b"),
            c("", "c"),
            c("<w:vMerge/>", ""),
            c("", "d"),
            c("", "e")
        ));
        let Block::Table(x) = &d.blocks[0] else { panic!() };
        assert_eq!((x.head, x.rows[0][1].across, x.rows[1][0].down, x.rows[2].len()), (1, 2, 2, 2));
        assert_eq!(d.blocks[1..3], [p("box"), Block::Picture(Shown { picture: 0, alt: "alt".into(), width: Some(100.0) })]);
        assert_eq!(d.blocks[3], Block::Para(vec![t("with"), Inline::Picture(Shown { picture: 0, alt: String::new(), width: Some(20.0) })], Align::Start));
        assert_eq!(d.pictures.len(), 1);
    }

    #[test]
    fn guessed_headings() {
        let long = "<w:p><w:r><w:t>A paragraph that goes on for quite a while, so that nobody could take it for a heading.</w:t></w:r></w:p>";
        let bold = |s: &str| format!("<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>{s}</w:t></w:r></w:p>");
        let big = r#"<w:p><w:r><w:rPr><w:sz w:val="40"/></w:rPr><w:t>The Title</w:t></w:r></w:p>"#;
        let d = doc(&format!("{big}{long}{}{long}{long}{}{long}{}", bold("First"), bold("Second"), bold("This is important.")));
        let heads: Vec<(u8, String)> = d.blocks.iter().filter_map(|b| if let Block::Heading(n, t) = b { Some((*n, plain(t))) } else { None }).collect();
        assert_eq!(heads, [(1, "The Title".into()), (2, "First".into()), (2, "Second".into())]);
        // All bold is only someone's taste.
        assert!(!doc(&bold("a b c").repeat(9)).blocks.iter().any(|b| matches!(b, Block::Heading(..))));
    }

    #[test]
    fn pauses_and_quotes() {
        let l = r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr><w:ind w:left="425"/></w:pPr><w:r><w:t>one</w:t></w:r></w:p>"#;
        let q = r#"<w:p><w:pPr><w:pStyle w:val="Q"/><w:ind w:left="567"/></w:pPr><w:r><w:t>said</w:t></w:r></w:p>"#;
        let x = |s: &str| format!("<w:p><w:r><w:t>{s}</w:t></w:r></w:p>");
        let d = doc(&format!("<w:p/>{}<w:p/><w:p/>{}{l}{q}<w:p/>", x("a"), x("b")));
        assert_eq!(d.blocks, [p("a"), Block::Para(Vec::new(), Align::Start), p("b"), Block::List(Some(1), vec![vec![p("one")]]), Block::Quote(vec![p("said")])]);
        // Between all of them it's only how someone types.
        assert_eq!(doc(&(x("a") + "<w:p/>").repeat(4)).blocks.len(), 4);
    }

    #[test]
    fn figures() {
        let f = |n, k| figure(n, k);
        assert_eq!([f(3, "lowerRoman"), f(21, "japaneseCounting"), f(110, "japaneseCounting"), f(2, "aiueo"), f(12, "decimalFullWidth"), f(22, "ordinal"), f(3, "decimalEnclosedCircle"), f(0, "upperLetter")], ["iii", "二十一", "百十", "イ", "１２", "22nd", "③", "0"]);
    }
}
