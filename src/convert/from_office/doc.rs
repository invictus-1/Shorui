//! Word 97 to 2003. The text and how it looks lie in many small tables. All of it is written down as
//! RTF, which says the same things in a row, and the reader for that does the rest.

use crate::words::tr;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

use super::{
    OLD,
    docx::{Level, Lists, Num},
    ole::{Ole, n16, n32, wide},
};
use crate::convert::{
    doc::{Doc, Meta},
    from_text::{
        self,
        parts::{DAMAGED, LARGE, LOCKED, Mark},
    },
};

const MOST_LETTERS: usize = 64 << 20;
const MOST_PICTURES: usize = 256 << 20;
/// How deep tables and styles go.
const DEEPEST: usize = 8;

/// How letters look.
#[derive(Clone, Copy, Default, PartialEq)]
struct Look {
    bold: bool,
    italic: bool,
    strike: bool,
    under: bool,
    caps: bool,
    hidden: bool,
    deleted: bool,
    /// Not a letter, but a sign for something.
    special: bool,
    /// The place isn't that of a picture.
    data: bool,
    shift: i8,
    size: u16,
    font: u16,
    color: Option<u32>,
    place: Option<u32>,
    symbol: Option<(u16, u16)>,
}

#[derive(Clone, Default)]
struct Para {
    style: u16,
    align: u8,
    table: bool,
    row_end: bool,
    inner_cell: bool,
    inner_row: bool,
    deep: u32,
    list: u16,
    level: u8,
    page: bool,
    outline: Option<u8>,
    left: i16,
    ruled: bool,
    head: bool,
    /// Right edges of the cells. Covered by the one to the left, or the one above.
    cells: Vec<(i16, bool, bool)>,
}

#[derive(Clone, Default)]
struct Named {
    name: String,
    /// What kind, and the one it's made from.
    kind: u8,
    base: usize,
    para: Vec<u8>,
    look: Vec<u8>,
}

struct Piece {
    from: usize,
    to: usize,
    at: usize,
    /// Bytes to a letter.
    size: usize,
    changes: usize,
    /// Or just one change.
    small: [u8; 3],
}

struct Word<'a> {
    main: &'a [u8],
    data: Vec<u8>,
    table: &'a [u8],
    text: Vec<u16>,
    pieces: Vec<Piece>,
    changes: Vec<&'a [u8]>,
    /// Where it applies in `main`, the style, and the changes to it.
    looks: Vec<(usize, usize, &'a [u8])>,
    paras: Vec<(usize, usize, u16, &'a [u8])>,
    styles: Vec<Named>,
    /// Styles with all that they take over from others.
    ready: HashMap<u16, (Para, Look)>,
    lists: Lists,
    colors: Vec<u32>,
    /// By place in the text.
    notes: HashMap<usize, (usize, usize)>,
    marks: HashMap<usize, Vec<String>>,
    /// Ends of sections, and whether the next one starts a page.
    sections: HashMap<usize, bool>,
    /// Boxes and pictures beside the text, and the names of the shapes they hang on.
    shapes: HashMap<usize, (u32, i32)>,
    /// For each shape the number of its picture and of its text.
    drawn: HashMap<u32, (usize, usize)>,
    blips: Vec<(usize, usize)>,
    boxes: Vec<(usize, usize)>,
    used: HashSet<usize>,
    pictures: usize,
    /// Letters that may still come.
    left: usize,
    work: usize,
    out: Vec<u8>,
}

/// Single changes to how something looks: their code, and what comes with it.
fn changes(b: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let code = n16(b, at)?;
        at += 2;
        let len = match code >> 13 {
            0 | 1 => 1,
            2 | 4 | 5 => 2,
            3 => 4,
            7 => 3,
            _ if code == 0xd608 => {
                at += 2;
                (n16(b, at - 2)? as usize).saturating_sub(1)
            }
            _ => {
                at += 1;
                match *b.get(at - 1)? as usize {
                    // Too many tab stops for one byte to count.
                    255 if code == 0xc615 => {
                        let gone = 1 + *b.get(at)? as usize * 4;
                        gone + 1 + *b.get(at + gone)? as usize * 3
                    }
                    n => n,
                }
            }
        };
        let v = b.get(at..at + len)?;
        at += len;
        Some((code, v))
    })
}

impl Look {
    /// `style`: what "as in the style" and "not as in the style" go by.
    fn change(&mut self, b: &[u8], style: &Look) {
        for (code, v) in changes(b) {
            let one = v.first().copied().unwrap_or(0);
            let two = n16(v, 0).unwrap_or(0);
            let flip = |s: bool| match one {
                0x80 => s,
                0x81 => !s,
                n => n != 0,
            };
            match code {
                0x0800 => self.deleted = one != 0,
                0x0806 | 0x080a => self.data = one != 0,
                0x0855 => self.special = one != 0,
                0x6a03 => (self.place, self.special) = (n32(v, 0), true),
                0x6a09 => (self.symbol, self.special) = (Some((two, n16(v, 2).unwrap_or(0))), true),
                0x0835 => self.bold = flip(style.bold),
                0x0836 => self.italic = flip(style.italic),
                0x0837 => self.strike = flip(style.strike),
                0x2a53 => self.strike |= one != 0,
                0x083b => self.caps = flip(style.caps),
                0x083c => self.hidden = flip(style.hidden),
                0x2a3e => self.under = one != 0 && one != 5,
                0x2a34 => self.bold |= one != 0,
                0x2a48 => self.shift = [0, 1, -1][one.min(2) as usize],
                // Moved up or down by hand.
                0x4845 => self.shift = (two as i16).signum() as i8,
                0x4a43 => self.size = two,
                0x4a4f => self.font = two,
                0x2a42 => self.color = [0, 0, 0xff, 0xffff, 0xff00, 0xff00ff, 0xff0000, 0xffff00, 0xffffff, 0x80, 0x8080, 0x8000, 0x800080, 0x800000, 0x808000, 0x808080, 0xc0c0c0].get(one as usize).copied().filter(|_| one > 0),
                0x6870 => self.color = v.get(3).filter(|a| **a == 0).map(|_| (v[0] as u32) << 16 | (v[1] as u32) << 8 | v[2] as u32),
                _ => {}
            }
        }
    }
}

impl Para {
    fn change(&mut self, b: &[u8], data: &[u8], mut far: u8) {
        for (code, v) in changes(b) {
            let one = v.first().copied().unwrap_or(0);
            let two = n16(v, 0).unwrap_or(0);
            match code {
                0x4600 => self.style = two,
                0x2403 | 0x2461 => self.align = one,
                0x2416 => self.table = one != 0,
                0x2417 => self.row_end = one != 0,
                0x244b => self.inner_cell = one != 0,
                0x244c => self.inner_row = one != 0,
                0x6649 => self.deep = n32(v, 0).unwrap_or(0),
                0x664a => self.deep = self.deep.saturating_add_signed(n32(v, 0).unwrap_or(0) as i32),
                0x260a => self.level = one.min(8),
                0x460b => self.list = two,
                0x2407 => self.page = one != 0,
                0x2640 => self.outline = Some(one),
                0x840f | 0x845e => self.left = two as i16,
                // Lines above and below: old ones have their kind second, new ones sixth.
                0x6424 | 0x6426 => self.ruled |= v.get(1).is_some_and(|k| !matches!(k, 0 | 255)),
                0xc64e | 0xc650 => self.ruled |= v.get(5).is_some_and(|k| !matches!(k, 0 | 255)),
                // Too much to fit in: it's somewhere else.
                0x6645 | 0x6646 | 0x646b if far > 0 => {
                    far -= 1;
                    let at = n32(v, 0).unwrap_or(0) as usize;
                    if let Some(b) = n16(data, at).and_then(|n| data.get(at + 2..at + 2 + n as usize)) {
                        self.change(b, data, far);
                    }
                }
                0x3404 => self.head = one != 0,
                0xd608 => {
                    let n = one as usize;
                    let kinds = v.get(1 + (n + 1) * 2..).unwrap_or(&[]);
                    self.cells = (0..n)
                        .map(|i| {
                            let k = n16(kinds, i * 20).unwrap_or(0);
                            (n16(v, 3 + i * 2).unwrap_or(0) as i16, k & 3 == 2, k & 0x60 == 0x20)
                        })
                        .collect();
                }
                0x5624 => {
                    let to = v.get(1).copied().unwrap_or(0);
                    self.cells.iter_mut().take(to as usize).skip(one as usize + 1).for_each(|c| c.1 = true);
                }
                0xd62b => {
                    if let (Some(c), Some(k)) = (self.cells.get_mut(one as usize), v.get(1)) {
                        c.2 = *k == 1;
                    }
                }
                _ => {}
            }
        }
    }
}

/// A table of places and what belongs to them, `size` bytes each.
fn places(b: &[u8], size: usize) -> impl Iterator<Item = (usize, usize, &[u8])> {
    let n = b.len().saturating_sub(4) / (4 + size);
    (0..n).filter_map(move |i| Some((n32(b, i * 4)? as usize, n32(b, i * 4 + 4)? as usize, b.get((n + 1) * 4 + i * size..)?.get(..size)?)))
}

pub fn read(ole: &Ole) -> Result<Doc, String> {
    let main = ole.read("WordDocument").ok_or(tr(DAMAGED))?;
    let flags = n16(&main, 10).ok_or(tr(DAMAGED))?;
    if flags & 0x100 != 0 {
        return Err(tr(LOCKED).into());
    }
    if n16(&main, 2).ok_or(tr(DAMAGED))? < 0xc0 {
        return Err(tr(OLD).into());
    }
    let table = ole.read(if flags & 0x200 != 0 { "1Table" } else { "0Table" }).ok_or(tr(DAMAGED))?;
    let part = |i: usize| n32(&main, 154 + i * 8).zip(n32(&main, 158 + i * 8)).and_then(|(at, len)| table.get(at as usize..)?.get(..len as usize)).unwrap_or(&[]);

    let mut w = Word {
        main: &main,
        data: ole.read("Data").unwrap_or_default(),
        table: &table,
        text: Vec::new(),
        pieces: Vec::new(),
        changes: Vec::new(),
        looks: Vec::new(),
        paras: Vec::new(),
        styles: Vec::new(),
        ready: HashMap::new(),
        lists: Lists::default(),
        colors: Vec::new(),
        notes: HashMap::new(),
        marks: HashMap::new(),
        sections: HashMap::new(),
        shapes: HashMap::new(),
        drawn: HashMap::new(),
        blips: Vec::new(),
        boxes: Vec::new(),
        used: HashSet::new(),
        pictures: 0,
        left: 0,
        work: 0,
        out: Vec::new(),
    };
    w.read_text(part(33))?;
    w.read_looks(part(12), part(13));
    w.read_styles(part(1));
    w.read_lists(73, part(74));

    // The document comes first, then footnotes, headers, macros, comments, endnotes and boxes.
    let len = |i: usize| (n32(&main, 76 + i * 4).unwrap_or(0) as usize).min(MOST_LETTERS);
    let start = |i: usize| (0..i).map(len).sum::<usize>();
    let all = len(0).min(w.text.len());
    for (refs, texts, from) in [(2, 3, start(1)), (46, 47, start(5))] {
        let spots: Vec<(usize, usize)> = places(part(texts), 0).map(|p| (from + p.0, from + p.1)).collect();
        w.notes.extend(places(part(refs), 2).map(|p| p.0).zip(spots));
    }
    w.boxes = places(part(56), 22).map(|p| (start(6) + p.0, start(6) + p.1)).collect();
    w.shapes = places(part(40), 26).filter_map(|p| Some((p.0, (n32(p.2, 0)?, (n32(p.2, 12)? as i32).saturating_sub(n32(p.2, 4)? as i32))))).collect();
    if !w.shapes.is_empty() {
        w.drawings(part(50), 0, &mut 0);
    }
    let mut at = 6;
    for (from, ..) in places(part(22), 4) {
        let Some(n) = n16(part(21), at) else { break };
        let name = wide(part(21).get(at + 2..).unwrap_or(&[]), n as usize);
        at += 2 + n as usize * 2;
        w.marks.entry(from).or_default().push(name);
    }
    let mut down = 0;
    let mut last = None;
    for (_, to, sed) in places(part(6), 12).take(10_000) {
        let at = n32(sed, 2).unwrap_or(u32::MAX) as usize;
        let sep = n16(&main, at).and_then(|n| main.get(at + 2..at + 2 + n as usize)).unwrap_or(&[]);
        let (mut new, mut flow) = (true, 0);
        for (code, v) in changes(sep) {
            match code {
                0x3009 => new = v[0] > 1,
                0x5033 => flow = v[0],
                _ => {}
            }
        }
        down += if matches!(flow, 1 | 5) { 1 } else { -1 };
        if let Some(l) = last.replace(to) {
            w.sections.insert(l, new);
        }
    }
    if let Some(l) = last {
        w.sections.insert(l, false);
    }
    w.left = w.text.len() * 2 + 1000;
    w.flow(0, all, 0);

    let mut rtf = String::from("{\\rtf1\\uc0{\\fonttbl");
    let (fonts, mut at, mut i) = (part(15), 4, 0);
    while let Some(f) = fonts.get(at).and_then(|n| fonts.get(at + 1..at + 1 + *n as usize)).filter(|f| !f.is_empty()) {
        let name = wide(f.get(39..).unwrap_or(&[]), 60);
        let _ = write!(rtf, "{{\\f{i}\\fcharset{} ", if f.get(3) == Some(&2) { 2 } else { 0 });
        rtf.extend(name.chars().take_while(|c| *c != '\0').filter(|c| c.is_ascii_alphanumeric() || *c == ' '));
        rtf += ";}";
        at += f.len() + 1;
        i += 1;
    }
    rtf += "}{\\colortbl;";
    for c in &w.colors {
        let _ = write!(rtf, "\\red{}\\green{}\\blue{};", c >> 16, c >> 8 & 255, c & 255);
    }
    rtf += "}{\\stylesheet";
    for (i, s) in w.styles.iter().enumerate().filter(|s| s.1.kind == 1) {
        let _ = write!(rtf, "{{\\s{i} ");
        letters(&s.name.replace(';', " "), &mut rtf);
        rtf += ";}";
    }
    rtf += "}";
    if down > 0 {
        rtf += "\\stextflow1 ";
    }
    let mut rtf = rtf.into_bytes();
    rtf.append(&mut w.out);
    rtf.push(b'}');
    drop(w);
    let mut doc = from_text::read_rtf(&rtf)?;
    doc.meta = Meta { language: doc.meta.language, ..Default::default() };
    ole.about(&mut doc.meta);
    Ok(doc)
}

fn letters(s: &str, out: &mut String) {
    for c in s.encode_utf16() {
        match c {
            0x5c | 0x7b | 0x7d => out.extend(['\\', c as u8 as char]),
            0x20..0x7f => out.push(c as u8 as char),
            0..0x20 => {}
            _ => drop(write!(out, "\\u{c} ")),
        }
    }
}

impl<'a> Word<'a> {
    fn read_text(&mut self, clx: &'a [u8]) -> Result<(), String> {
        let mut at = 0;
        while clx.get(at) == Some(&1) {
            let n = n16(clx, at + 1).ok_or(tr(DAMAGED))? as usize;
            self.changes.push(clx.get(at + 3..at + 3 + n).ok_or(tr(DAMAGED))?);
            at += 3 + n;
        }
        for (from, to, p) in places(clx.get(at + 5..).ok_or(tr(DAMAGED))?, 8) {
            // Pieces don't lie on top of each other, so there is no more text than file.
            if from != self.text.len() || to < from || to > self.main.len() {
                break;
            }
            if to > MOST_LETTERS {
                return Err(tr(LARGE).into());
            }
            let (at, change) = (n32(p, 2).unwrap_or(0) as usize, n16(p, 6).unwrap_or(0));
            let small = at & 0x4000_0000 != 0;
            let at = if small { (at & 0x3fff_ffff) / 2 } else { at };
            let size = if small { 1 } else { 2 };
            let b = self.main.get(at..).unwrap_or(&[]);
            let b = &b[..b.len().min((to - from) * size)];
            if small {
                let (s, _) = encoding_rs::WINDOWS_1252.decode_without_bom_handling(b);
                self.text.extend(s.encode_utf16());
            } else {
                self.text.extend(b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])));
            }
            let code: u16 = match change & 0xff {
                0x82 => 0x0800,
                0xaa => 0x0835,
                0xac => 0x0836,
                0xae => 0x0837,
                0xb6 => 0x083b,
                0xb8 => 0x083c,
                0xbc => 0x2a3e,
                _ => 0,
            };
            let small = [code as u8, (code >> 8) as u8, (change >> 8) as u8];
            self.pieces.push(Piece { from, to: self.text.len(), at, size, changes: if change & 1 != 0 { change as usize >> 1 } else { usize::MAX }, small });
        }
        if self.text.is_empty() { Err(tr(DAMAGED).into()) } else { Ok(()) }
    }

    fn read_looks(&mut self, looks: &[u8], paras: &[u8]) {
        let main = self.main;
        let most = main.len() / 512 + 1;
        for (kind, list) in [looks, paras].into_iter().enumerate() {
            for (_, _, p) in places(list, 4).take(most) {
                let at = (n32(p, 0).unwrap_or(0) & 0x3f_ffff) as usize * 512;
                let Some(page) = main.get(at..at + 512) else { continue };
                let n = page[511] as usize;
                for i in 0..n {
                    let (Some(from), Some(to)) = (n32(page, i * 4), n32(page, i * 4 + 4)) else { break };
                    let o = page.get((n + 1) * 4 + i * if kind == 0 { 1 } else { 13 }).map_or(0, |o| *o as usize * 2);
                    let (from, to) = (from as usize, to as usize);
                    if kind == 0 {
                        let b = page.get(o + 1..o + 1 + page[o] as usize).filter(|_| o > 0).unwrap_or(&[]);
                        self.looks.push((from, to, b));
                    } else {
                        let (skip, len) = if page[o] == 0 { (2, page[o + 1] as usize * 2) } else { (1, page[o] as usize * 2 - 1) };
                        let b = page.get(o + skip..o + skip + len).filter(|_| o > 0).unwrap_or(&[]);
                        self.paras.push((from, to, n16(b, 0).unwrap_or(0), b.get(2..).unwrap_or(&[])));
                    }
                }
            }
        }
        self.looks.sort_by_key(|l| l.0);
        self.paras.sort_by_key(|p| p.0);
    }

    fn read_styles(&mut self, b: &[u8]) {
        let (Some(head), Some(base)) = (n16(b, 0), n16(b, 4)) else { return };
        let mut at = 2 + head as usize;
        while let Some(s) = n16(b, at).and_then(|n| b.get(at + 2..at + 2 + n as usize)).filter(|_| self.styles.len() < 4095) {
            at += 2 + s.len();
            self.styles.push(named(s, base as usize).unwrap_or_default());
        }
    }

    /// A style with all that it takes over from others.
    fn style(&mut self, i: u16) -> (Para, Look) {
        if let Some(r) = self.ready.get(&i) {
            return r.clone();
        }
        let mut line: Vec<usize> = Vec::new();
        let mut at = i as usize;
        while let Some(s) = self.styles.get(at).filter(|_| line.len() < 12) {
            line.push(at);
            at = s.base;
        }
        let (mut p, mut l) = (Para::default(), Look { size: 20, ..Default::default() });
        for s in line.into_iter().rev() {
            let s = &self.styles[s];
            p.change(&s.para, &self.data, 2);
            let old = l;
            l.change(&s.look, &old);
        }
        p.style = i;
        self.ready.insert(i, (p.clone(), l));
        (p, l)
    }

    fn read_lists(&mut self, kinds: usize, used: &[u8]) {
        // What the levels look like stands behind the list of lists.
        let Some((from, len)) = n32(self.main, 154 + kinds * 8).zip(n32(self.main, 158 + kinds * 8)).filter(|l| l.1 > 0) else { return };
        let b = self.table.get(from as usize..).unwrap_or(&[]);
        let mut at = len as usize;
        let mut bases: HashMap<u32, Vec<Level>> = HashMap::new();
        for i in 0..n16(b, 0).unwrap_or(0) as usize {
            let Some(l) = b.get(2 + i * 28..30 + i * 28) else { break };
            let mut v = Vec::new();
            for _ in 0..if l[26] & 1 != 0 { 1 } else { 9 } {
                v.extend(level(b, &mut at));
            }
            bases.insert(n32(l, 0).unwrap_or(0), v);
        }
        let n = n32(used, 0).unwrap_or(0).min(4000) as usize;
        let mut at = 4 + n * 16;
        for i in 0..n {
            let Some(l) = used.get(4 + i * 16..20 + i * 16) else { break };
            let id = n32(l, 0).unwrap_or(0);
            let mut num = Num { base: id.to_string(), levels: bases.get(&id).cloned().unwrap_or_default(), starts: HashMap::new() };
            at += 4;
            for _ in 0..l[12].min(9) {
                let (Some(start), Some(flags)) = (n32(used, at), n32(used, at + 4)) else { break };
                at += 8;
                let k = (flags & 15) as usize;
                if flags & 32 != 0 {
                    if let (Some(new), Some(old)) = (level(used, &mut at), num.levels.get_mut(k)) {
                        *old = new;
                    }
                }
                if flags & 16 != 0 && k < 9 {
                    let start = if flags & 32 != 0 { num.levels.get(k).map_or(start, |l| l.start) } else { start };
                    num.starts.insert(k, start);
                }
            }
            self.lists.nums.insert((i + 1).to_string(), num);
        }
    }

    /// Goes through everything drawn. `at` counts pictures, `base` is where `b` starts in the table.
    fn drawings(&mut self, b: &[u8], deep: usize, shape: &mut u32) {
        let mut at = 0;
        while let (Some(kind), Some(len)) = (n16(b, at + 2), n32(b, at + 4)) {
            let head = n16(b, at).unwrap_or(0);
            let body = b.get(at + 8..).unwrap_or(&[]);
            let body = &body[..body.len().min(len as usize)];
            match kind {
                // The pictures themselves lie with the text.
                0xf007 => {
                    let (place, size) = (n32(body, 28).unwrap_or(u32::MAX) as usize, n32(body, 20).unwrap_or(0) as usize);
                    self.blips.push((place, size));
                }
                0xf00a => *shape = n32(body, 0).unwrap_or(0),
                0xf00b => {
                    for p in body.chunks_exact(6).take(head as usize >> 4) {
                        let (kind, v) = (n16(p, 0).unwrap_or(0) & 0x3fff, n32(p, 2).unwrap_or(0) as usize);
                        match kind {
                            0x104 => self.drawn.entry(*shape).or_default().0 = v,
                            0x80 => self.drawn.entry(*shape).or_default().1 = v >> 16,
                            _ => {}
                        }
                    }
                }
                0xf00d => self.drawn.entry(*shape).or_default().1 = n32(body, 0).unwrap_or(0) as usize >> 16,
                _ if head & 15 == 15 && deep < DEEPEST => self.drawings(body, deep + 1, shape),
                _ => {}
            }
            at += 8 + body.len();
            // One byte before each drawing says where it belongs.
            if deep == 0 {
                at += 1;
            }
        }
    }

    /// Where a letter is in the file, up to where that goes on, and the piece it's in.
    fn place(&self, at: usize) -> Option<(usize, &Piece)> {
        let p = self.pieces.get(self.pieces.partition_point(|p| p.to <= at))?;
        Some((p.at + (at - p.from) * p.size, p))
    }

    /// How the letter at `at` looks, and where that may change.
    fn look(&mut self, at: usize, base: &Look) -> (Look, usize) {
        let Some((place, p)) = self.place(at) else { return (*base, at + 1) };
        let (to, size, change, one) = (p.to, p.size, p.changes, p.small);
        let i = self.looks.partition_point(|l| l.0 <= place);
        let Some((_, end, b)) = i.checked_sub(1).map(|i| self.looks[i]).filter(|l| l.1 > place) else {
            let next = self.looks.get(i).map_or(to, |l| at + (l.0 - place).div_ceil(size));
            return (*base, next.clamp(at + 1, to.max(at + 1)));
        };
        if !self.more_work(b.len() + self.changes.get(change).map_or(0, |c| c.len())) {
            return (*base, to.max(at + 1));
        }
        let mut l = *base;
        // A style for letters comes first.
        if let Some(s) = changes(b).find(|c| c.0 == 0x4a30).and_then(|c| n16(c.1, 0)).and_then(|s| self.styles.get(s as usize)).filter(|s| s.kind == 2) {
            l.change(&s.look, base);
        }
        let style = l;
        l.change(b, &style);
        l.change(self.changes.get(change).copied().unwrap_or(&one), &style);
        (l, (at + (end - place).div_ceil(size)).clamp(at + 1, to.max(at + 1)))
    }

    fn para(&mut self, at: usize) -> (Para, Look) {
        let Some((place, p)) = self.place(at) else { return self.style(0) };
        let change = p.changes;
        if !self.more_work(self.changes.get(change).map_or(0, |c| c.len())) {
            return self.style(0);
        }
        let i = self.paras.partition_point(|l| l.0 <= place);
        let Some((_, _, style, b)) = i.checked_sub(1).map(|i| self.paras[i]).filter(|l| l.1 > place) else { return self.style(0) };
        let (mut p, look) = self.style(style);
        p.change(b, &self.data, 2);
        if let Some(c) = self.changes.get(change) {
            p.change(c, &self.data, 2);
        }
        (p, look)
    }

    /// No real file comes near the end of this, however long it is.
    fn more_work(&mut self, bytes: usize) -> bool {
        self.work += 100 + bytes;
        self.work < 4 << 30 && self.out.len() < 1 << 30
    }

    fn put(&mut self, s: &str) {
        self.out.extend(s.as_bytes());
    }

    /// Everything from one place to another. `deep`: in a note or a box.
    fn flow(&mut self, from: usize, to: usize, deep: usize) {
        let to = to.min(self.text.len());
        // Notes can't have more text than there is.
        self.left = self.left.saturating_sub(to.saturating_sub(from));
        if self.left == 0 {
            return;
        }
        let mut at = from;
        // Open fields, and whether their result has begun.
        let mut fields: Vec<bool> = Vec::new();
        while at < to && self.out.len() < 1 << 30 {
            let end = (at..to).find(|i| matches!(self.text[*i], 13 | 7) || self.text[*i] == 12 && deep == 0 && self.sections.contains_key(&(i + 1))).unwrap_or(to - 1);
            let (p, base) = self.para(end);
            if !p.row_end && !p.inner_row {
                self.start(&p, end > at);
                self.line(at, end, &base, deep, &mut fields);
            }
            at = end + 1;
            self.end(end, &p, &base, deep, &fields);
        }
        for shown in fields {
            self.put(if shown { "}}" } else { "}{\\fldrslt }}" });
        }
    }

    fn start(&mut self, p: &Para, full: bool) {
        let nest = if p.table { p.deep.clamp(1, DEEPEST as u32) } else { 0 };
        let mut s = format!("\\pard\\s{}\\q{}\\li{}", p.style, ["l", "c", "r", "j", "j"].get(p.align as usize).unwrap_or(&"l"), p.left);
        if nest > 0 {
            let _ = write!(s, "\\intbl\\itap{nest}");
        }
        if p.page {
            s += "\\pagebb";
        }
        if p.ruled {
            s += "\\brdrb\\brdrs";
        }
        if let Some(o) = p.outline.filter(|o| *o < 9) {
            let _ = write!(s, "\\outlinelevel{o}");
        }
        // 2047 was for lists of Word 6. Numbers are counted only where something is.
        if let Some((mark, shown, _)) = Some(p.list).filter(|l| full && (1..2047).contains(l)).and_then(|l| self.lists.number(&l.to_string(), p.level as usize)) {
            let shown = if mark == Mark::Dot { "•" } else { &shown };
            if mark != Mark::None {
                let _ = write!(s, "\\ls1\\ilvl{}{{\\listtext ", p.level);
                letters(shown, &mut s);
                s += "\\tab}";
                return self.put(&s);
            }
        }
        s += " ";
        self.put(&s);
    }

    fn end(&mut self, at: usize, p: &Para, base: &Look, deep: usize, fields: &[bool]) {
        let nest = if p.table { p.deep.clamp(1, DEEPEST as u32) } else { 0 };
        let row = |p: &Para| {
            let mut s = String::from("\\trowd");
            if p.head {
                s += "\\trhdr";
            }
            for (right, across, down) in &p.cells {
                let _ = write!(s, "{}{}\\cellx{right}", if *across { "\\clmrg" } else { "" }, if *down { "\\clvmrg" } else { "" });
            }
            s
        };
        match self.text[at] {
            // A part of the instruction of a field isn't a paragraph.
            _ if fields.last() == Some(&false) => {}
            7 if p.row_end => {
                let s = row(p) + "\\row ";
                self.put(&s);
            }
            13 if p.inner_row => {
                let s = format!("{{\\*\\nesttableprops{}\\nestrow}}", row(p));
                self.put(&format!("\\itap{nest}"));
                self.put(&s);
            }
            7 if nest > 0 => self.put("\\cell "),
            13 if p.inner_cell && nest > 1 => self.put("\\nestcell "),
            12 => {
                self.put("\\par ");
                if self.sections.get(&(at + 1)) == Some(&true) && deep == 0 {
                    self.put("\\page ");
                }
            }
            _ => {
                // Without its end, a paragraph goes on with the next one.
                if !self.look(at, base).0.deleted {
                    self.put("\\par ");
                }
            }
        }
    }

    fn line(&mut self, from: usize, to: usize, base: &Look, deep: usize, fields: &mut Vec<bool>) {
        let (mut look, mut next) = (*base, from);
        let mut now: Option<Look> = None;
        let mut s = String::new();
        for at in from..to {
            if at >= next {
                (look, next) = self.look(at, base);
            }
            for name in self.marks.remove(&at).unwrap_or_default().into_iter().filter(|_| deep == 0) {
                s += "{\\*\\bkmkstart ";
                letters(&name, &mut s);
                s += "}";
            }
            let c = self.text[at];
            match c {
                19 => {
                    if fields.len() < 50 {
                        s += "{\\field{\\*\\fldinst ";
                    }
                    fields.push(false);
                    now = None;
                    continue;
                }
                20 => {
                    if let Some(f) = fields.last_mut().filter(|f| !**f) {
                        *f = true;
                        if fields.len() <= 50 {
                            s += "}{\\fldrslt ";
                        }
                    }
                    now = None;
                    continue;
                }
                21 => {
                    let n = fields.len();
                    if let Some(shown) = fields.pop().filter(|_| n <= 50) {
                        s += if shown { "}}" } else { "}{\\fldrslt }}" };
                    }
                    now = None;
                    continue;
                }
                _ => {}
            }
            if look.deleted || look.hidden && fields.last() != Some(&false) {
                continue;
            }
            let shown = Look { special: false, data: false, place: None, symbol: None, ..look };
            if now != Some(shown) {
                self.dress(&shown, &mut s);
                now = Some(shown);
            }
            if let Some((a, b)) = self.notes.remove(&at).filter(|_| deep == 0) {
                self.put(&std::mem::take(&mut s));
                self.put("{\\footnote ");
                self.flow(a, b, 1);
                self.put("}");
                continue;
            }
            match c {
                1 if look.special => {
                    if let Some(p) = look.place.filter(|_| !look.data) {
                        self.put(&std::mem::take(&mut s));
                        self.inline(p as usize);
                    }
                }
                8 if look.special => {
                    self.put(&std::mem::take(&mut s));
                    self.beside(at, deep);
                }
                0x28 if look.special && look.symbol.is_some() => {
                    let (font, code) = look.symbol.unwrap_or_default();
                    let _ = write!(s, "{{\\f{font}\\u{} }}", 0xf000 | code & 0xff);
                }
                9 => s += "\\tab ",
                11 => s += "\\line ",
                12 => s += "\\page ",
                14 => s.push(' '),
                30 => s += "\\_",
                0..0x20 => {}
                0xa0 => s += "\\~",
                0x5c | 0x7b | 0x7d => s.extend(['\\', c as u8 as char]),
                0x20..0x7f => s.push(c as u8 as char),
                _ => drop(write!(s, "\\u{c} ")),
            }
        }
        self.put(&s);
    }

    fn dress(&mut self, l: &Look, s: &mut String) {
        let _ = write!(s, "\\plain\\f{}\\fs{}", l.font, l.size);
        for (on, word) in [(l.bold, "\\b"), (l.italic, "\\i"), (l.under, "\\ul"), (l.strike, "\\strike"), (l.caps, "\\caps"), (l.shift > 0, "\\super"), (l.shift < 0, "\\sub")] {
            if on {
                *s += word;
            }
        }
        if let Some(c) = l.color {
            let i = self.colors.iter().position(|k| *k == c).unwrap_or_else(|| {
                if self.colors.len() < 1000 {
                    self.colors.push(c);
                }
                self.colors.len() - 1
            });
            let _ = write!(s, "\\cf{}", i + 1);
        }
        s.push(' ');
    }

    /// A picture in the line.
    fn inline(&mut self, at: usize) {
        if self.pictures > MOST_PICTURES {
            return;
        }
        let Some((len, head)) = n32(&self.data, at).zip(n16(&self.data, at + 4)) else { return };
        let Some(b) = self.data.get(at..).map(|b| &b[..b.len().min(len as usize)]) else { return };
        let (wide, scale) = (n16(b, 28).unwrap_or(0), n16(b, 32).unwrap_or(0));
        let name = if n16(b, 6) == Some(0x66) { b.get(head as usize).map_or(0, |n| *n as usize + 1) } else { 0 };
        let Some(p) = b.get(head as usize + name..).and_then(|b| blip(b, 0)) else { return };
        let width = (wide as f32 * if scale > 0 { scale as f32 / 1000.0 } else { 1.0 }) as i32;
        self.picture(&p, width);
    }

    fn picture(&mut self, (kind, b): &(u16, Vec<u8>), width: i32) {
        self.pictures += b.len();
        if self.pictures > MOST_PICTURES {
            return;
        }
        let s = format!("{{\\pict{}\\picwgoal{width}\\bin{} ", if *kind == 0xf01f { "\\dibitmap0" } else { "" }, b.len());
        self.put(&s);
        self.out.extend(b);
        self.put("}");
    }

    /// Pictures and boxes that lie beside the text.
    fn beside(&mut self, at: usize, deep: usize) {
        let Some((shape, width)) = self.shapes.get(&at).copied().filter(|_| deep == 0) else { return };
        let Some((pic, text)) = self.drawn.get(&shape).copied() else { return };
        if let Some((place, size)) = pic.checked_sub(1).and_then(|i| self.blips.get(i)).copied() {
            if let Some(p) = self.main.get(place..).filter(|_| self.pictures < MOST_PICTURES).and_then(|b| blip(&b[..b.len().min(size)], 0)) {
                self.put(&format!("{{\\shp{{\\*\\shpinst\\shpleft0\\shpright{width}{{\\sp{{\\sn pib}}{{\\sv "));
                self.picture(&p, 0);
                self.put("}}}}");
            }
        }
        if let Some((a, b)) = text.checked_sub(1).and_then(|i| self.boxes.get(i)).copied().filter(|_| self.used.insert(text)) {
            self.put("{\\shp{\\*\\shpinst{\\shptxt ");
            self.flow(a, b, 1);
            self.put("}}}");
        }
    }
}

fn named(s: &[u8], base: usize) -> Option<Named> {
    let (id, kind, parts) = (n16(s, 0)? & 0xfff, n16(s, 2)?, n16(s, 4)? & 15);
    let n = n16(s, base)? as usize;
    let mut name = wide(s.get(base + 2..)?, n);
    // Some of them have a number, whatever they are called.
    if (1..=9).contains(&id) {
        name = format!("heading {id}");
    } else if (19..=27).contains(&id) {
        name = format!("toc {}", id - 18);
    }
    let mut at = base + 2 + n * 2 + 2;
    let mut next = || {
        let n = n16(s, at)? as usize;
        let b = s.get(at + 2..at + 2 + n)?.to_vec();
        at += (2 + n).next_multiple_of(2);
        Some(b)
    };
    let mut out = Named { name, kind: (kind & 15) as u8, base: (kind >> 4) as usize, ..Default::default() };
    if out.kind == 1 && parts > 0 {
        out.para = next().and_then(|b| Some(b.get(2..)?.to_vec())).unwrap_or_default();
    }
    if out.kind < 3 {
        out.look = next().unwrap_or_default();
    }
    Some(out)
}

/// What stands before the items on one level of a list.
fn level(b: &[u8], at: &mut usize) -> Option<Level> {
    let l = b.get(*at..*at + 28)?;
    let (looks, paras) = (l[24] as usize, l[25] as usize);
    let text = *at + 28 + paras + looks;
    let n = n16(b, text)? as usize;
    let mut p = Para::default();
    p.change(b.get(*at + 28..*at + 28 + paras)?, &[], 0);
    let shown = b.get(text + 2..text + 2 + n * 2)?;
    *at = text + 2 + n * 2;
    let kind = match l[4] {
        1 => "upperRoman",
        2 => "lowerRoman",
        3 => "upperLetter",
        4 => "lowerLetter",
        5 => "ordinal",
        10 => "ideographDigital",
        11 | 16 => "japaneseCounting",
        12 => "aiueoFullWidth",
        13 => "irohaFullWidth",
        14 => "decimalFullWidth",
        18 => "decimalEnclosedCircle",
        20 => "aiueo",
        21 => "iroha",
        22 => "decimalZero",
        23 => "bullet",
        30 => "ideographTraditional",
        255 => "none",
        _ => "decimal",
    };
    // Letters below 9 stand for the number of that level.
    let text = wide(shown, n.min(200)).chars().map(|c| if (c as u32) < 9 { format!("%{}", c as u32 + 1) } else { c.to_string() }).collect();
    Some(Level { start: n32(l, 0)?.min(1 << 30), kind: kind.into(), text, left: p.left as i32, style: String::new(), plain: l[5] & 4 != 0 })
}

/// The first picture in there, and its kind.
fn blip(b: &[u8], deep: usize) -> Option<(u16, Vec<u8>)> {
    let mut at = 0;
    while let (Some(head), Some(kind), Some(len)) = (n16(b, at), n16(b, at + 2), n32(b, at + 4)) {
        let body = b.get(at + 8..)?;
        let body = &body[..body.len().min(len as usize)];
        let found = match kind {
            0xf01a..=0xf01c => {
                // Drawings, packed. Photos in them are taken out later.
                let skip = if matches!(head >> 4, 0x3d5 | 0x217 | 0x543) { 32 } else { 16 };
                let packed = body.get(skip + 34..)?;
                if body.get(skip + 32) == Some(&0) { miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(packed, 64 << 20).ok() } else { Some(packed.to_vec()) }
            }
            0xf01d..=0xf02a => {
                let skip = if matches!(head >> 4, 0x46b | 0x6e3 | 0x6e1 | 0x7a9 | 0x6e5) { 33 } else { 17 };
                body.get(skip..).map(<[u8]>::to_vec)
            }
            // A picture with a description before it.
            0xf007 if deep < DEEPEST => return blip(body.get(36 + body.get(33).map_or(0, |n| *n as usize)..)?, deep + 1),
            _ if head & 15 == 15 && deep < DEEPEST => {
                let inner = blip(body, deep + 1);
                if inner.is_some() {
                    return inner;
                }
                None
            }
            _ => None,
        };
        if let Some(f) = found {
            return Some((kind, f));
        }
        at += 8 + body.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::{doc::*, from_office::ole::tests::made};

    /// A page of looks: where each begins, the last end, and the changes.
    fn page(ends: &[u32], changes: &[Vec<u8>], kind: usize) -> Vec<u8> {
        let mut p = vec![0u8; 512];
        p[511] = changes.len() as u8;
        ends.iter().enumerate().for_each(|(i, n)| p[i * 4..i * 4 + 4].copy_from_slice(&n.to_le_bytes()));
        let mut at = 300;
        for (i, c) in changes.iter().enumerate() {
            p[ends.len() * 4 + i * if kind == 0 { 1 } else { 13 }] = (at / 2) as u8;
            let len = if kind == 0 { c.len() } else { c.len().div_ceil(2) };
            let skip = if kind == 0 { 1 } else { p[at + 1] = len as u8; 2 };
            if kind == 0 {
                p[at] = len as u8;
            }
            p[at + skip..at + skip + c.len()].copy_from_slice(c);
            at += (skip + c.len()).next_multiple_of(2);
        }
        p
    }

    /// The main part, the table and the pictures of a small document.
    fn small() -> [Vec<u8>; 3] {
        let (one, two): (&[u8], &str) = (b"Title\rSome bold \x93x\x94 gone\x01\r", "日本{a\\b}\u{2}\rA\u{7}B\u{7}\u{7}n\r");
        let wide: Vec<u8> = two.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let (n, m) = (one.len() as u32, two.encode_utf16().count() as u32);
        let mut main = vec![0u8; 1024];
        main[2] = 0xc1;
        main[..2].copy_from_slice(&[0xec, 0xa5]);
        main[76..80].copy_from_slice(&(n + m - 2).to_le_bytes());
        main[80..84].copy_from_slice(&2u32.to_le_bytes());
        main.extend(one);
        main.resize(1100, 0);
        main.extend(&wide);
        main.resize(1536, 0);
        let end = 1100 + wide.len() as u32;
        // "bold", "gone" and the picture.
        main.extend(page(&[1024, 1035, 1039, 1044, 1048, 1049, 1100, end], &[vec![], vec![0x35, 8, 1], vec![], vec![0, 8, 1], vec![3, 0x6a, 0, 0, 0, 0], vec![], vec![]], 0));
        let cell = vec![0, 0, 0x16, 0x24, 1, 0];
        let mut row = vec![0, 0, 0x16, 0x24, 1, 0x17, 0x24, 1, 8, 0xd6, 48, 0, 2, 0, 0, 100, 0, 200, 0];
        row.resize(59, 0);
        // The title is of style 1, then two paragraphs, two cells, the end of the row and the note.
        let w = |i: u32| 1100 + i * 2;
        main.extend(page(&[1024, 1030, 1050, w(9), w(11), w(13), w(14), end], &[vec![1, 0], vec![0, 0], vec![0, 0], cell.clone(), cell, row, vec![0, 0]], 1));

        let mut table = Vec::new();
        let mut add = |i: usize, b: &[u8]| {
            main[154 + i * 8..][..4].copy_from_slice(&(table.len() as u32).to_le_bytes());
            main[158 + i * 8..][..4].copy_from_slice(&(b.len() as u32).to_le_bytes());
            table.extend(b);
        };
        let list = |v: &[u32]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let mut pieces = vec![2, 28, 0, 0, 0];
        pieces.extend(list(&[0, n, n + m]));
        for at in [1024 * 2 | 0x4000_0000, 1100u32] {
            pieces.extend([0, 0]);
            pieces.extend(at.to_le_bytes());
            pieces.extend([0, 0]);
        }
        add(33, &pieces);
        add(12, &list(&[1024, end, 3]));
        add(13, &list(&[1024, end, 4]));
        // A note at the sign.
        add(2, &[list(&[n + 8 - 1, n + m]), vec![0, 0]].concat());
        add(3, &list(&[0, 2, 3]));
        let style = |id: u8| [vec![16, 0, id, 0, 1, 0xff, 2, 0, 0, 0, 0, 0, 1, 0, b'a', 0, 0, 0], vec![]].concat();
        add(1, &[vec![4, 0, 2, 0, 10, 0], style(0), style(1)].concat());

        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0";
        let mut data = vec![0u8; 68];
        data[4] = 68;
        data[28..30].copy_from_slice(&200u16.to_le_bytes());
        data.extend([0, 0x6e, 0x1e, 0xf0]);
        data.extend((17 + png.len() as u32).to_le_bytes());
        data.extend([0; 17]);
        data.extend(png);
        let len = data.len() as u32;
        data[..4].copy_from_slice(&len.to_le_bytes());
        [main, table, data]
    }

    fn open([main, table, data]: &[Vec<u8>; 3]) -> Result<Doc, String> {
        read(&Ole::open(made(&[("WordDocument", main), ("0Table", table), ("Data", data)])).unwrap())
    }

    #[test]
    fn word() {
        let d = open(&small()).unwrap();
        let s = format!("{:?}", d.blocks);
        assert!(matches!(&d.blocks[0], Block::Heading(1, _)), "{s}");
        assert!(matches!(&d.blocks[1], Block::Para(t, _) if matches!(&t[1], Inline::Text(b, Style { bold: true, .. }) if b == "bold")), "{s}");
        assert!(s.contains("“x”") && s.contains("日本{a\\\\b}") && !s.contains("gone"), "{s}");
        assert!(s.contains("Note(") && d.pictures.len() == 1, "{s}");
        assert!(matches!(d.blocks.last(), Some(Block::Table(t)) if t.rows.len() == 1 && t.rows[0].len() == 2), "{s}");
    }

    #[test]
    fn broken() {
        let good = small();
        let mut locked = good.clone();
        locked[0][11] = 1;
        assert_eq!(open(&locked).unwrap_err(), LOCKED);
        let mut old = good.clone();
        old[0][2] = 101;
        assert_eq!(open(&old).unwrap_err(), OLD);
        // Every byte of the tables once as large as it can be.
        for part in 0..3 {
            for i in 0..good[part].len() {
                let mut bad = good.clone();
                bad[part][i] = 0xff;
                let _ = open(&bad);
            }
        }
    }
}
