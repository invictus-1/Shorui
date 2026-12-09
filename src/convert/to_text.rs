//! HTML, Markdown and plain text.

use std::collections::{HashMap, HashSet};

use super::{
    doc::{Align, Block, Cell, Doc, Inline, Picture, Shown, Style, Table, plain},
    to_book::{safe_svg, sniff},
};
use crate::books::xml::escape;

// ---- what all writers need -----------------------------------------------------------------------

pub(super) enum Thing<'a> {
    Block(&'a Block),
    Inline(&'a Inline),
}

/// Everything in there, at any depth, in order.
pub(super) fn each<'a>(blocks: &'a [Block], f: &mut dyn FnMut(Thing<'a>)) {
    for b in blocks {
        f(Thing::Block(b));
        match b {
            Block::Heading(_, t) | Block::Para(t, _) => each_inline(t, f),
            Block::Quote(b) => each(b, f),
            Block::List(_, items) => items.iter().for_each(|i| each(i, f)),
            Block::Table(t) => t.rows.iter().flatten().for_each(|c| each(&c.blocks, f)),
            Block::Code(_) | Block::Picture(_) | Block::Rule | Block::PageBreak => {}
        }
    }
}

fn each_inline<'a>(text: &'a [Inline], f: &mut dyn FnMut(Thing<'a>)) {
    for i in text {
        f(Thing::Inline(i));
        match i {
            Inline::Link(_, t) | Inline::Ruby(t, _) => each_inline(t, f),
            Inline::Note(b) => each(b, f),
            _ => {}
        }
    }
}

/// The anchors that a link leads to, with a number for each.
pub(super) fn places(doc: &Doc) -> HashMap<&str, usize> {
    let (mut wanted, mut out) = (HashSet::new(), HashMap::new());
    each(&doc.blocks, &mut |t| {
        if let Thing::Inline(Inline::Link(to, _)) = t {
            wanted.extend(to.strip_prefix('#'));
        }
    });
    each(&doc.blocks, &mut |t| {
        if let Thing::Inline(Inline::Anchor(n)) = t {
            if wanted.contains(n.as_str()) {
                let i = out.len() + 1;
                out.entry(n.as_str()).or_insert(i);
            }
        }
    });
    out
}

/// The pictures that are really shown, the cover first.
pub(super) fn shown(doc: &Doc) -> Vec<usize> {
    let mut seen = HashSet::new();
    let mut out: Vec<usize> = doc.cover.into_iter().filter(|c| seen.insert(*c)).collect();
    each(&doc.blocks, &mut |t| {
        if let Thing::Block(Block::Picture(s)) | Thing::Inline(Inline::Picture(s)) = t {
            if seen.insert(s.picture) {
                out.push(s.picture);
            }
        }
    });
    out.retain(|i| *i < doc.pictures.len());
    out
}

/// The text of some blocks in one line.
pub(super) fn words(blocks: &[Block]) -> String {
    let mut out: Vec<String> = Vec::new();
    for b in blocks {
        out.push(match b {
            Block::Heading(_, t) | Block::Para(t, _) => plain(t),
            Block::Code(t) => t.clone(),
            Block::Quote(b) => words(b),
            Block::List(_, items) => items.iter().map(|i| words(i)).collect::<Vec<_>>().join("; "),
            Block::Table(t) => t.rows.iter().flatten().map(|c| words(&c.blocks)).collect::<Vec<_>>().join(", "),
            Block::Picture(s) => s.alt.clone(),
            Block::Rule | Block::PageBreak => String::new(),
        });
    }
    out.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether there is anything to see in a line of text.
pub(super) fn blank(text: &[Inline]) -> bool {
    text.iter().all(|i| match i {
        Inline::Text(t, _) => t.trim().is_empty(),
        Inline::Break | Inline::Anchor(_) => true,
        Inline::Link(_, t) | Inline::Ruby(t, _) => blank(t),
        Inline::Picture(_) | Inline::Note(_) => false,
    })
}

/// A web or mail address without anything that programs stumble over, or none if it is something
/// else: nothing in a document may lead to a file or run anything.
pub(super) fn web(href: &str) -> Option<String> {
    let href = href.trim();
    let (kind, rest) = href.split_once(':')?;
    let kind = kind.to_ascii_lowercase();
    let mut out = format!("{kind}:");
    let rest = match kind.as_str() {
        "http" | "https" | "ftp" => {
            let rest = rest.strip_prefix("//")?;
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            let host = &rest[..end];
            let (name, port) = host.rsplit_once(':').unwrap_or((host, ""));
            if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c)) || port.parse::<u16>().is_err() && !port.is_empty() {
                return None;
            }
            out.push_str("//");
            out.push_str(host.trim_end_matches(':'));
            &rest[end..]
        }
        "mailto" if rest.contains('@') => rest,
        "tel" if !rest.is_empty() => rest,
        _ => return None,
    };
    let b = rest.as_bytes();
    let mut hash = false;
    for (i, c) in b.iter().enumerate() {
        let hex = |n: usize| b.get(i + n).is_some_and(u8::is_ascii_hexdigit);
        let keep = match c {
            b'%' => hex(1) && hex(2),
            b'#' => !std::mem::replace(&mut hash, true),
            c => c.is_ascii_alphanumeric() || b"-._~/?@!$&'()*+,;=:".contains(c),
        };
        if keep { out.push(*c as char) } else { out += &format!("%{c:02X}") }
    }
    (out.len() < 2000).then_some(out)
}

/// The language as "en" or "ja-JP". Where the document doesn't say, the letters often do.
pub(super) fn language(doc: &Doc) -> String {
    let l = doc.meta.language.trim().replace('_', "-");
    let mut parts = l.split('-');
    let first = parts.next().unwrap_or("").to_lowercase();
    let first = match first.as_str() {
        "eng" | "english" => "en",
        "jpn" | "japanese" => "ja",
        "deu" | "ger" => "de",
        "fra" | "fre" => "fr",
        "spa" => "es",
        "ita" => "it",
        "rus" => "ru",
        "zho" | "chi" => "zh",
        "kor" => "ko",
        "nld" | "dut" => "nl",
        "por" => "pt",
        f => f,
    };
    if (2..=3).contains(&first.len()) && first != "und" && first.bytes().all(|b| b.is_ascii_lowercase()) {
        let rest: String = parts.take_while(|p| matches!(p.len(), 2..=4) && p.bytes().all(|b| b.is_ascii_alphanumeric())).take(2).map(|p| format!("-{p}")).collect();
        return format!("{first}{rest}");
    }
    let (mut n, mut left) = ([0usize; 6], 20_000usize);
    each(&doc.blocks, &mut |t| {
        if let Thing::Inline(Inline::Text(t, _)) = t {
            for c in t.chars().take(left) {
                left -= 1;
                match c {
                    '\u{3041}'..='\u{30fa}' => n[0] += 1,
                    '\u{ac00}'..='\u{d7a3}' => n[1] += 1,
                    '\u{4e00}'..='\u{9fff}' => n[2] += 1,
                    '\u{0400}'..='\u{04ff}' => n[3] += 1,
                    '\u{0600}'..='\u{06ff}' => n[4] += 1,
                    '\u{05d0}'..='\u{05ea}' => n[5] += 1,
                    _ => {}
                }
            }
        }
    });
    let all = 20_000 - left;
    match n {
        // Kana are never all of a text.
        [k, ..] if k * 10 > all && k > 3 => "ja",
        [_, k, ..] if k * 4 > all => "ko",
        [k, _, h, ..] if h * 4 > all && k * 50 < h => "zh",
        [.., r, _, _] if r * 2 > all => "ru",
        [.., a, _] if a * 2 > all => "ar",
        [.., h] if h * 2 > all => "he",
        _ => "",
    }
    .into()
}

/// Written from right to left.
pub(super) fn leftward(lang: &str) -> bool {
    matches!(lang.split('-').next(), Some("ar" | "he" | "fa" | "ur" | "yi"))
}

/// How paragraphs are told apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Manner {
    /// As in a novel: no space between them.
    pub tight: bool,
    /// The first line starts further in.
    pub indent: bool,
}

pub(super) fn manner(doc: &Doc) -> Manner {
    let (mut paras, mut own, mut heads, mut others, mut tables) = (0, 0, 0, 0, 0);
    for b in &doc.blocks {
        match b {
            Block::Para(t, _) if !blank(t) => {
                paras += 1;
                own += usize::from(plain(t).starts_with(['\u{3000}', '「', '『', '（', '\u{a0}', '\u{2003}']));
            }
            Block::Heading(..) => heads += 1,
            Block::Table(_) => tables += 1,
            Block::Code(_) | Block::Quote(_) | Block::List(..) => others += 1,
            _ => {}
        }
    }
    let tight = doc.vertical && !paged(doc) || paras >= 150 && heads * 12 < paras && others * 30 < paras && tables == 0;
    Manner { tight, indent: tight && own * 3 < paras }
}

/// Nothing but pictures, one to a page: a comic.
pub(super) fn paged(doc: &Doc) -> bool {
    let pictures = doc.blocks.iter().filter(|b| matches!(b, Block::Picture(_))).count();
    let breaks = doc.blocks.iter().filter(|b| matches!(b, Block::PageBreak)).count();
    pictures > 1 && pictures + breaks == doc.blocks.len() && !doc.blocks.windows(2).any(|w| matches!(w, [Block::Picture(_), Block::Picture(_)]))
}

/// One place in a table.
#[derive(Clone, Copy)]
pub(super) enum Slot<'a> {
    Cell(&'a Cell, u16, u16),
    /// Part of a cell that starts further up, and how many columns that one has.
    Below(u16),
    /// Part of the one on its left.
    Covered,
    Empty,
}

pub(super) const MOST_COLUMNS: usize = 1000;

/// Where each cell of a table is, with cells that reach over the edge or each other cut short.
pub(super) fn grid(t: &Table) -> Vec<Vec<Slot<'_>>> {
    let mut rows: Vec<Vec<Slot>> = vec![Vec::new(); t.rows.len()];
    let mut left = 4_000_000usize;
    let put = |row: &mut Vec<Slot<'_>>, at: usize| {
        if row.len() <= at {
            row.resize(at + 1, Slot::Empty);
        }
    };
    for (r, cells) in t.rows.iter().enumerate() {
        let mut c = 0;
        for cell in cells {
            while rows[r].get(c).is_some_and(|s| !matches!(s, Slot::Empty)) {
                c += 1;
            }
            if c >= MOST_COLUMNS {
                break;
            }
            let free = (c..MOST_COLUMNS).take(cell.across.max(1) as usize).take_while(|c| matches!(rows[r].get(*c), None | Some(Slot::Empty))).count();
            let (mut across, mut down) = (free.max(1), (cell.down.max(1) as usize).min(t.rows.len() - r));
            // The head of a table is a part of its own.
            if r < t.head {
                down = down.min(t.head - r);
            }
            if across * down > left {
                (across, down) = (1, 1);
            }
            left = left.saturating_sub(across * down - 1);
            for (y, row) in rows[r..r + down].iter_mut().enumerate() {
                put(row, c + across - 1);
                row[c..c + across].fill(Slot::Covered);
                row[c] = if y == 0 { Slot::Cell(cell, across as u16, down as u16) } else { Slot::Below(across as u16) };
            }
            c += across;
        }
    }
    let wide = rows.iter().map(Vec::len).max().unwrap_or(0);
    // Columns that no cell starts in are only there because another one reaches too far.
    let mut before = vec![0; wide + 1];
    for row in &rows {
        row.iter().enumerate().filter(|(_, s)| matches!(s, Slot::Cell(..) | Slot::Below(_))).for_each(|(c, _)| before[c + 1] = 1);
    }
    (0..wide).for_each(|c| before[c + 1] += before[c]);
    for row in &mut rows {
        for (c, s) in row.iter_mut().enumerate() {
            if let Slot::Cell(_, n, _) | Slot::Below(n) = s {
                *n = (before[c + *n as usize] - before[c]) as u16;
            }
        }
        let mut c = 0;
        row.retain(|_| {
            c += 1;
            before[c] > before[c - 1]
        });
    }
    let wide = before[wide];
    if wide * rows.len() < 4_000_000 {
        rows.iter_mut().for_each(|r| r.resize(wide, Slot::Empty));
    }
    rows
}

/// The cells of a row between two columns: what it is, and how many columns it has.
pub(super) fn cells<'a>(row: &[Slot<'a>], from: usize, to: usize) -> Vec<(Slot<'a>, usize)> {
    let (mut out, mut c) = (Vec::new(), from);
    while c < to {
        let s = row.get(c).copied().unwrap_or(Slot::Empty);
        let n = match s {
            Slot::Cell(_, a, _) | Slot::Below(a) => (a as usize).clamp(1, to - c),
            _ => 1,
        };
        out.push((s, n));
        c += n;
    }
    out
}

/// How many letters the longest words of these columns need side by side, with some space between.
fn longest(grid: &[Vec<Slot>], from: usize, to: usize) -> usize {
    let mut most = vec![0; to - from];
    for row in grid {
        for (s, m) in row.iter().skip(from).zip(&mut most) {
            if let Slot::Cell(c, ..) = s {
                for b in &c.blocks {
                    let (Block::Para(t, _) | Block::Heading(_, t)) = b else { return usize::MAX };
                    // Japanese and Chinese can break anywhere.
                    let words = plain(t);
                    let words = words.split(|c: char| c.is_whitespace() || c == '-' || c >= '\u{2e80}');
                    *m = words.map(|w| w.chars().count()).max().unwrap_or(0).max(*m);
                }
            }
        }
    }
    most.iter().map(|m| m + 2).sum()
}

/// A table that is too wide for any page comes in parts, one after the other. Word takes no more
/// than 63 columns anyway.
pub(super) fn spans(wide: usize) -> impl Iterator<Item = (usize, usize)> {
    let step = if wide > 24 { 14 } else { wide.max(1) };
    (0..wide).step_by(step).map(move |from| (from, (from + step).min(wide)))
}

pub(super) fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { LETTERS[(v >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

// ---- pages for the web, for EPUB and for Kindles -----------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub(super) enum For {
    Web,
    Epub,
    Kindle,
}

pub(super) struct Page<'a> {
    pub how: For,
    pub out: String,
    /// The address of a picture, if it can be shown.
    pub src: &'a dyn Fn(usize) -> Option<String>,
    /// For each anchor, the file it is in and its number.
    pub places: &'a HashMap<&'a str, (usize, usize)>,
    pub file: usize,
    /// How many headings there were so far, and how many notes.
    pub heads: usize,
    pub noted: usize,
    notes: Vec<(usize, &'a [Block])>,
    seen: HashSet<usize>,
    deep: usize,
    note: bool,
    link: bool,
    turn: bool,
}

pub(super) fn file_name(n: usize) -> String {
    format!("c{n}.xhtml")
}

impl<'a> Page<'a> {
    pub fn new(how: For, src: &'a dyn Fn(usize) -> Option<String>, places: &'a HashMap<&'a str, (usize, usize)>) -> Self {
        Self { how, out: String::new(), src, places, file: 0, heads: 0, noted: 0, notes: Vec::new(), seen: HashSet::new(), deep: 0, note: false, link: false, turn: false }
    }

    pub fn inline(&mut self, text: &'a [Inline]) {
        for i in text {
            match i {
                Inline::Text(t, s) => self.text(t, *s),
                Inline::Break => self.out += "<br/>",
                Inline::Link(to, t) => {
                    let to = match to.strip_prefix('#') {
                        Some(n) => self.places.get(n).map(|(file, n)| if *file == self.file { format!("#a{n}") } else { format!("{}#a{n}", file_name(*file)) }),
                        None => web(to),
                    };
                    match to.filter(|_| !self.link && !blank(t)) {
                        Some(to) => {
                            self.out += &format!("<a href=\"{}\">", escape(&to));
                            self.link = true;
                            self.inline(t);
                            self.link = false;
                            self.out += "</a>";
                        }
                        None => self.inline(t),
                    }
                }
                Inline::Anchor(n) => {
                    if let Some((_, n)) = self.places.get(n.as_str()).filter(|p| self.seen.insert(p.1)) {
                        self.out += &format!("<span id=\"a{n}\"></span>");
                    }
                }
                Inline::Ruby(t, r) => {
                    self.out += "<ruby>";
                    self.inline(t);
                    self.out += &format!("<rp>（</rp><rt>{}</rt><rp>）</rp></ruby>", escape(r));
                }
                Inline::Picture(s) => self.picture(s),
                Inline::Note(b) if self.note => self.out += &format!(" [{}]", escape(&words(b))),
                Inline::Note(b) => {
                    self.noted += 1;
                    let n = self.noted;
                    self.notes.push((n, b));
                    let kind = if self.how == For::Epub { " epub:type=\"noteref\" role=\"doc-noteref\"" } else { "" };
                    self.out += &if self.link { format!("<sup id=\"r{n}\">{n}</sup>") } else { format!("<sup class=\"n\"><a{kind} id=\"r{n}\" href=\"#n{n}\">{n}</a></sup>") };
                }
            }
        }
    }

    fn text(&mut self, t: &str, s: Style) {
        let color = s.color.map(|c| format!("span style=\"color:#{:06x}\"", c & 0xff_ffff));
        let tags = [(s.bold, "b"), (s.italic, "i"), (s.under, "u"), (s.strike, "s"), (s.raised, "sup"), (s.lowered && !s.raised, "sub"), (s.code, "code"), (color.is_some(), "span")];
        for (_, tag) in tags.iter().filter(|t| t.0) {
            self.out += &format!("<{}>", if *tag == "span" { color.as_deref().unwrap_or(tag) } else { tag });
        }
        self.out += &escape(t);
        for (_, tag) in tags.iter().rev().filter(|t| t.0) {
            self.out += &format!("</{tag}>");
        }
    }

    fn picture(&mut self, s: &Shown) {
        if let Some(src) = (self.src)(s.picture) {
            let width = s.width.filter(|w| w.is_finite() && *w >= 1.0).map(|w| format!(" style=\"width:{:.1}pt\"", w.min(2000.0))).unwrap_or_default();
            self.out += "<img src=\"";
            self.out += &src;
            self.out += &format!("\" alt=\"{}\"{width}/>", escape(&s.alt));
        }
    }

    /// Some blocks in a list item or a cell: one paragraph needs no tags.
    fn within(&mut self, blocks: &'a [Block]) {
        self.deep += 1;
        match blocks {
            [Block::Para(t, Align::Start)] => self.inline(t),
            [Block::Para(t, Align::Start), l @ Block::List(..)] => {
                self.inline(t);
                self.blocks(std::slice::from_ref(l));
            }
            b => self.blocks(b),
        }
        self.deep -= 1;
    }

    pub fn blocks(&mut self, blocks: &'a [Block]) {
        for b in blocks {
            if self.turn && !matches!(b, Block::PageBreak) {
                self.out += "<div class=\"turn\"></div>\n";
                self.turn = false;
            }
            match b {
                Block::Heading(_, t) | Block::Para(t, _) if t.is_empty() => {
                    if matches!(b, Block::Para(..)) {
                        self.out += "<p class=\"gap\"><br/></p>\n";
                    }
                }
                Block::Heading(n, t) => {
                    let n = (*n).clamp(1, 6);
                    self.out += &if self.deep > 0 { format!("<h{n}>") } else { format!("<h{n} id=\"h{}\">", self.heads) };
                    self.heads += usize::from(self.deep == 0);
                    self.inline(t);
                    self.out += &format!("</h{n}>\n");
                }
                Block::Para(t, a) => {
                    self.out += match a {
                        Align::Start => "<p>",
                        Align::Center => "<p class=\"c\">",
                        Align::End => "<p class=\"r\">",
                        Align::Justify => "<p class=\"j\">",
                    };
                    self.inline(t);
                    self.out += "</p>\n";
                }
                Block::Code(t) => self.out += &format!("<pre>{}</pre>\n", escape(t)),
                Block::Quote(b) => {
                    self.deep += 1;
                    self.out += "<blockquote>\n";
                    self.blocks(b);
                    self.out += "</blockquote>\n";
                    self.deep -= 1;
                }
                Block::List(_, items) if items.is_empty() => {}
                Block::List(start, items) => {
                    self.out += &match start {
                        None => "<ul>\n".to_string(),
                        Some(1) => "<ol>\n".into(),
                        Some(n) => format!("<ol start=\"{n}\">\n"),
                    };
                    for i in items {
                        self.out += "<li>";
                        self.within(i);
                        self.out += "</li>\n";
                    }
                    self.out += if start.is_some() { "</ol>\n" } else { "</ul>\n" };
                }
                Block::Table(t) => self.table(t),
                Block::Picture(s) => {
                    self.out += "<div class=\"pic\">";
                    self.picture(s);
                    self.out += "</div>\n";
                }
                Block::Rule => self.out += "<hr/>\n",
                Block::PageBreak => self.turn = self.how == For::Web && self.deep == 0 && !self.out.is_empty(),
            }
        }
    }

    fn table(&mut self, t: &'a Table) {
        let grid = grid(t);
        if grid.iter().all(|r| r.is_empty()) {
            return;
        }
        let wide = grid.iter().map(Vec::len).max().unwrap_or(0);
        let head = t.head.min(grid.len());
        for (from, to) in spans(wide) {
            let (size, room) = match to - from {
                0..=8 => ("", 56),
                9..=14 => ("small", 72),
                _ => ("tiny", 88),
            };
            // Only where the words don't fit side by side may they be cut on paper.
            let whole = if longest(&grid, from, to) <= room { "whole" } else { "" };
            self.out += "<div class=\"wide\"><table";
            if !(size.is_empty() && whole.is_empty()) {
                self.out += &format!(" class=\"{}\"", format!("{size} {whole}").trim());
            }
            self.out += ">\n";
            for (rows, part, cell) in [(&grid[..head], "thead", "th"), (&grid[head..], "tbody", "td")] {
                if rows.is_empty() {
                    continue;
                }
                self.out += &format!("<{part}>\n");
                for row in rows {
                    self.out += "<tr>";
                    for (s, across) in cells(row, from, to) {
                        let a = if across > 1 { format!(" colspan=\"{across}\"") } else { String::new() };
                        match s {
                            Slot::Cell(c, _, down) => {
                                let d = if down > 1 { format!(" rowspan=\"{down}\"") } else { String::new() };
                                self.out += &format!("<{cell}{a}{d}>");
                                self.within(&c.blocks);
                                self.out += &format!("</{cell}>");
                            }
                            Slot::Below(_) => {}
                            Slot::Empty | Slot::Covered => self.out += &format!("<{cell}></{cell}>"),
                        }
                    }
                    self.out += "</tr>\n";
                }
                self.out += &format!("</{part}>\n");
            }
            self.out += "</table></div>\n";
        }
    }

    /// The notes of this page, at its end.
    pub fn footnotes(&mut self) {
        let notes = std::mem::take(&mut self.notes);
        if notes.is_empty() {
            return;
        }
        (self.note, self.deep) = (true, self.deep + 1);
        if self.how == For::Web {
            self.out += "<section class=\"notes\">\n<ol>\n";
            for (n, b) in notes {
                self.out += &format!("<li id=\"n{n}\">");
                let back = format!(" <a class=\"back\" href=\"#r{n}\">↩\u{fe0e}</a>");
                match b.split_last() {
                    Some((Block::Para(t, _), [])) => self.inline(t),
                    _ => self.blocks(b),
                }
                self.out += &back;
                self.out += "</li>\n";
            }
            self.out += "</ol>\n</section>\n";
        } else {
            self.out += "<div class=\"notes\">\n";
            for (n, b) in notes {
                let epub = self.how == For::Epub;
                self.out += &if epub { format!("<aside epub:type=\"footnote\" role=\"doc-footnote\" id=\"n{n}\">") } else { format!("<div id=\"n{n}\">") };
                self.out += &format!("<p><a href=\"#r{n}\">{n}</a> ");
                let rest = match b.split_first() {
                    Some((Block::Para(t, _), rest)) => {
                        self.inline(t);
                        rest
                    }
                    _ => b,
                };
                self.out += "</p>\n";
                self.blocks(rest);
                self.out += if epub { "</aside>\n" } else { "</div>\n" };
            }
            self.out += "</div>\n";
        }
        (self.note, self.deep) = (false, self.deep - 1);
    }
}

/// How paragraphs look, for any page.
pub(super) fn paragraphs(m: Manner, lang: &str) -> String {
    let (own, ja) = (if leftward(lang) { "left" } else { "right" }, lang.starts_with("ja") || lang.starts_with("zh"));
    let mut css = format!(".c,.pic{{text-align:center;text-indent:0}}.r{{text-align:{own};text-indent:0}}.j{{text-align:justify}}.gap{{margin:0;text-indent:0}}");
    if m.indent {
        css += if ja { "p{margin:0;text-indent:1em}" } else { "p{margin:0;text-indent:1.3em}h1+p,h2+p,h3+p,h4+p,h5+p,h6+p,hr+p,.gap+p,.pic+p{text-indent:0}" };
        css += "p.c,p.r,p.gap,li p,td p,.notes p{text-indent:0}";
    } else if m.tight {
        css += "p{margin:0}";
    }
    css
}

const LOOK: &str = "
:root{color-scheme:light dark}
body{max-width:42em;margin:0 auto;padding:3em 1.5em 5em;font:17px/1.65 Georgia,Cambria,FONT,serif;color:#222;background:#fdfcfa;overflow-wrap:break-word}
h1,h2,h3,h4,h5,h6{line-height:1.3;margin:1.8em 0 .7em;font-weight:600}
h1{font-size:1.7em}h2{font-size:1.4em}h3{font-size:1.2em}h4,h5,h6{font-size:1.05em}
p,.pic,.wide{margin:0 0 .9em}
img{max-width:100%;height:auto;vertical-align:middle}
.cover{text-align:center;margin:0 0 3em}.cover img{max-height:90vh}
a{color:#2d5f8b;text-underline-offset:.15em}
blockquote{margin:1em 0 1em 1.6em;padding:0;color:#555}
li>p{margin:.2em 0}
pre,code{font:.86em/1.5 Consolas,\"Cascadia Mono\",Menlo,monospace,FONT}
pre{white-space:pre-wrap;background:#f3f1ec;padding:.8em 1em;border-radius:4px}
hr{border:0;border-top:1px solid #bbb;width:30%;margin:2em auto}
.wide{overflow-x:auto}
table{border-collapse:collapse;font:.88em/1.45 \"Segoe UI\",system-ui,FONTS,sans-serif}
table.small{font-size:.75em}table.tiny{font-size:.62em}
th,td{border:1px solid #ccc;padding:.35em .6em;text-align:start;vertical-align:top}
th{background:#f3f1ec;font-weight:600}
td p,th p{margin:0 0 .3em}
sup,sub{line-height:0;font-size:.75em}
sup.n a,.back{text-decoration:none}
rt{font-size:.5em}
.notes{border-top:1px solid #ccc;margin-top:3em;padding-top:1em;font-size:.88em}
@media screen and (prefers-color-scheme:dark){body{color:#d8d5cf;background:#1b1b1d}a{color:#8fb8dc}blockquote{color:#aaa}pre,th{background:#28282b}th,td,.notes,hr{border-color:#48484c}span[style]{filter:invert(1) hue-rotate(180deg)}}
@media print{:root{color-scheme:light}body{max-width:none;margin:0;padding:0;font-size:11pt;line-height:1.5;color:#000;background:none}a{color:inherit;text-decoration:none}.turn{break-after:page}.cover{break-after:page;margin:0}.cover img{max-height:96vh}h1,h2,h3,h4,h5,h6{break-after:avoid}h1:first-child,.turn+h1,.turn+h2,.turn+h3{margin-top:0}img{break-inside:avoid;max-height:92vh}tr{break-inside:avoid}thead{display:table-header-group}.wide{overflow:visible;padding:0 1px}td,th{overflow-wrap:anywhere}.whole td,.whole th{overflow-wrap:break-word}table.small td,table.small th{padding:.25em .35em}table.tiny td,table.tiny th{padding:.15em .2em}p{orphans:2;widows:2}.back{display:none}}
";

/// Vertical lines: the page grows to the left.
const VERTICAL: &str = "
html{writing-mode:vertical-rl}
body{max-width:none;max-height:38em;margin:auto 0;padding:1.5em 3em}
h1,h2,h3,h4,h5,h6{margin:0 1.8em 0 1em}
blockquote{margin:0 1em;padding:1.6em 0 0}
.gap{margin:0}.pic{margin:0 1em}
hr{border:0;border-right:1px solid #bbb;width:auto;height:30%;margin:auto 2em}
.cover{margin:0 0 0 3em}
img{max-height:100%;width:auto}
.notes{border:0;border-right:1px solid #ccc;margin:0 3em 0 0;padding:0 1em 0 0}
@media print{body{max-height:none;margin:0;padding:0}.cover{margin:0}img{max-width:92vw}.cover img{max-width:96vw}}
";

/// The whole document in one file.
pub fn html(doc: &Doc) -> String {
    let lang = language(doc);
    let vertical = doc.vertical && !paged(doc);
    let cjk = match lang.get(..2) {
        Some("zh") => ["SimSun,\"Songti SC\",\"Noto Serif CJK SC\"", "\"Microsoft YaHei\",\"PingFang SC\",\"Noto Sans CJK SC\""],
        Some("ko") => ["Batang,\"AppleMyungjo\",\"Noto Serif CJK KR\"", "\"Malgun Gothic\",\"Apple SD Gothic Neo\",\"Noto Sans CJK KR\""],
        _ => ["\"Yu Mincho\",YuMincho,\"Hiragino Mincho ProN\",\"Noto Serif CJK JP\"", "\"Yu Gothic UI\",\"Yu Gothic\",\"Hiragino Sans\",\"Noto Sans CJK JP\""],
    };
    let mut css = LOOK.replace("FONTS", cjk[1]).replace("FONT", cjk[0]);
    // Latin letters in a Japanese text look best from the same font.
    if matches!(lang.get(..2), Some("ja" | "zh")) {
        css = css.replace("Georgia,Cambria,", "");
    }
    let places: HashMap<&str, (usize, usize)> = places(doc).into_iter().map(|(k, n)| (k, (0, n))).collect();
    let src = |i: usize| {
        let p = doc.pictures.get(i)?;
        let mime = sniff(&p.bytes)?;
        (mime != "image/svg+xml" || safe_svg(&p.bytes)).then(|| format!("data:{mime};base64,{}", base64(&p.bytes)))
    };
    let mut page = Page::new(For::Web, &src, &places);
    if let Some(src) = doc.cover.and_then(src) {
        page.out += &format!("<div class=\"cover\"><img src=\"{src}\" alt=\"\"/></div>\n");
    }
    page.blocks(&doc.blocks);
    page.footnotes();
    let title = if doc.meta.title.trim().is_empty() { title(doc) } else { doc.meta.title.trim().to_string() };
    let attrs = if lang.is_empty() { String::new() } else { format!(" lang=\"{lang}\"") } + if leftward(&lang) { " dir=\"rtl\"" } else { "" };
    let author = if doc.meta.author.is_empty() { String::new() } else { format!("<meta name=\"author\" content=\"{}\">\n", escape(&doc.meta.author)) };
    format!(
        "<!DOCTYPE html>\n<html{attrs}>\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none';img-src data: 'self';style-src 'unsafe-inline'\">\n<title>{}</title>\n{author}<style>{css}{}{}</style>\n</head>\n<body>\n{}</body>\n</html>\n",
        escape(&title),
        paragraphs(manner(doc), &lang),
        if vertical { VERTICAL } else { "" },
        page.out
    )
}

/// What to call a document that has no name: its first heading.
pub(super) fn title(doc: &Doc) -> String {
    doc.blocks.iter().find_map(|b| if let Block::Heading(_, t) = b { Some(plain(t).trim().chars().take(200).collect::<String>()).filter(|t| !t.is_empty()) } else { None }).unwrap_or_else(|| "Document".into())
}

// ---- Markdown ------------------------------------------------------------------------------------------

struct Markdown<'a> {
    doc: &'a Doc,
    places: HashMap<&'a str, usize>,
    stem: String,
    names: HashMap<usize, Option<String>>,
    pictures: Vec<(String, Picture)>,
    notes: Vec<&'a [Block]>,
    note: bool,
    cell: bool,
}

/// Markdown, and the pictures that go beside it by name.
pub fn markdown(doc: &Doc) -> (String, Vec<(String, Picture)>) {
    let stem: String = doc.meta.title.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).take(40).collect();
    let stem = stem.split_whitespace().collect::<Vec<_>>().join("-");
    let mut m = Markdown { doc, places: places(doc), stem: if stem.is_empty() { "picture".into() } else { stem }, names: HashMap::new(), pictures: Vec::new(), notes: Vec::new(), note: false, cell: false };
    let mut out = String::new();
    if let Some(name) = doc.cover.and_then(|c| m.name(c)) {
        out += &format!("![]({name})\n\n");
    }
    out += &m.blocks(&doc.blocks);
    m.note = true;
    for (i, b) in std::mem::take(&mut m.notes).into_iter().enumerate() {
        let text = m.blocks(b);
        out += &format!("\n\n[^{}]: {}", i + 1, shift(text.trim(), "    "));
    }
    (out.trim().to_string() + "\n", m.pictures)
}

/// Every line but the first moved in.
fn shift(text: &str, by: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, l) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
            if !l.is_empty() {
                out += by;
            }
        }
        out += l;
    }
    out
}

fn odd(c: char) -> bool {
    !c.is_alphanumeric() && !c.is_whitespace()
}

impl<'a> Markdown<'a> {
    fn name(&mut self, i: usize) -> Option<String> {
        if let Some(n) = self.names.get(&i) {
            return n.clone();
        }
        let name = self.doc.pictures.get(i).and_then(|p| {
            let mime = sniff(&p.bytes).filter(|m| *m != "image/svg+xml" || safe_svg(&p.bytes))?;
            let name = format!("{}-{}.{}", self.stem, self.pictures.len() + 1, super::to_book::ending(mime));
            self.pictures.push((name.clone(), Picture { bytes: p.bytes.clone(), mime }));
            Some(name)
        });
        self.names.insert(i, name.clone());
        name
    }

    /// Letters that would mean something get a backslash.
    fn safe(&self, t: &str, out: &mut String) {
        let all: Vec<char> = t.chars().collect();
        for (i, &c) in all.iter().enumerate() {
            let next = all.get(i + 1).copied().unwrap_or(' ');
            let start = out.is_empty() || out.ends_with('\n');
            let mark = match c {
                '\\' | '`' | '*' | '[' | ']' | '<' => true,
                '_' => !(i > 0 && all[i - 1].is_alphanumeric() && next.is_alphanumeric()),
                '~' => next == '~' || i > 0 && all[i - 1] == '~',
                '|' => self.cell,
                '&' => next == '#' || next.is_ascii_alphabetic(),
                '#' | '>' | '+' | '-' | '=' => start,
                '.' | ')' => {
                    let line = out.rsplit('\n').next().unwrap_or("");
                    (1..10).contains(&line.len()) && line.bytes().all(|b| b.is_ascii_digit())
                }
                _ => false,
            };
            if mark {
                out.push('\\');
            }
            match c {
                '\n' | '\r' | '\t' => out.push(' '),
                // Spaces at the start of a line mean something.
                ' ' if start => {}
                c if c.is_control() || c == '\u{ad}' => {}
                c => out.push(c),
            }
        }
    }

    fn inline(&mut self, text: &'a [Inline], out: &mut String) {
        for (i, t) in text.iter().enumerate() {
            match t {
                Inline::Text(t, s) => {
                    let after = text[i + 1..].iter().find_map(|n| match n {
                        Inline::Break => Some(' '),
                        Inline::Note(_) | Inline::Picture(_) => Some('['),
                        Inline::Anchor(_) => None,
                        n => plain(std::slice::from_ref(n)).chars().next(),
                    });
                    self.text(t, *s, after.unwrap_or(' '), out);
                }
                Inline::Break => *out += if self.cell { "<br>" } else { "\\\n" },
                Inline::Link(to, t) => {
                    let to = match to.strip_prefix('#') {
                        Some(n) => self.places.get(n).map(|n| format!("#a{n}")),
                        None => web(to).map(|w| w.replace('(', "%28").replace(')', "%29")),
                    };
                    let mut label = String::new();
                    // Not the start of a line.
                    out.push('[');
                    self.inline(t, &mut label);
                    match to.filter(|_| !label.trim().is_empty()) {
                        Some(to) => *out += &format!("{label}]({to})"),
                        None => {
                            out.pop();
                            *out += &label;
                        }
                    }
                }
                Inline::Anchor(n) => {
                    if let Some(n) = self.places.get(n.as_str()) {
                        *out += &format!("<a id=\"a{n}\"></a>");
                    }
                }
                Inline::Ruby(t, r) => {
                    *out += "<ruby>";
                    self.inline(t, out);
                    *out += &format!("<rt>{}</rt></ruby>", escape(r));
                }
                Inline::Picture(s) => self.picture(s, out),
                Inline::Note(b) if self.note => {
                    *out += " (";
                    self.safe(&words(b), out);
                    out.push(')');
                }
                Inline::Note(b) => {
                    self.notes.push(b);
                    *out += &format!("[^{}]", self.notes.len());
                }
            }
        }
    }

    fn text(&self, t: &str, s: Style, after: char, out: &mut String) {
        let inner = t.trim();
        if inner.is_empty() {
            return if !out.is_empty() && !out.ends_with([' ', '\n']) { out.push(' ') };
        }
        let (lead, tail) = (t.len() > t.trim_start().len(), t.len() > t.trim_end().len());
        if lead && !out.is_empty() && !out.ends_with('\n') {
            out.push(' ');
        }
        // Whether "**" counts as a mark depends on the letters around it.
        let before = out.chars().last().unwrap_or(' ');
        let after = if tail { ' ' } else { after };
        let (first, last) = (inner.chars().next().unwrap_or(' '), inner.chars().last().unwrap_or(' '));
        let works = !matches!(before, '*' | '~') && (!odd(first) && first != '\\' || before.is_whitespace() || odd(before)) && (!odd(last) || after.is_whitespace() || odd(after));
        let mut tags: Vec<(&str, &str)> = Vec::new();
        for (on, open, close) in [(s.under, "<u>", "</u>"), (s.raised, "<sup>", "</sup>"), (s.lowered && !s.raised, "<sub>", "</sub>")] {
            if on {
                tags.push((open, close));
            }
        }
        // Code is marked by itself, and what is around those marks isn't a letter.
        let works = works && !(s.code && tags.is_empty() && !(before.is_whitespace() && after.is_whitespace()));
        for (on, mark, tag) in [(s.strike, "~~", ("<s>", "</s>")), (s.bold, "**", ("<b>", "</b>")), (s.italic, "*", ("<i>", "</i>"))] {
            if on {
                tags.push(if works && (tags.is_empty() || !tags[0].0.starts_with('<')) { (mark, mark) } else { tag });
            }
        }
        tags.iter().for_each(|t| *out += t.0);
        if s.code {
            let run = inner.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let (fence, pad) = ("`".repeat(run + 1), if run > 0 { " " } else { "" });
            let inner = inner.replace(['\n', '\r'], " ");
            *out += &format!("{fence}{pad}{}{pad}{fence}", if self.cell { inner.replace('|', "\\|") } else { inner });
        } else {
            self.safe(inner, out);
        }
        tags.iter().rev().for_each(|t| *out += t.1);
        if tail {
            out.push(' ');
        }
    }

    fn picture(&mut self, s: &Shown, out: &mut String) {
        if let Some(name) = self.name(s.picture) {
            let mut alt = String::from(".");
            self.safe(&s.alt, &mut alt);
            *out += &format!("![{}]({name})", &alt[1..]);
        }
    }

    fn line(&mut self, text: &'a [Inline]) -> String {
        let mut out = String::new();
        self.inline(text, &mut out);
        out.trim_matches([' ', '\n']).trim_end_matches('\\').to_string()
    }

    fn blocks(&mut self, blocks: &'a [Block]) -> String {
        let mut out: Vec<String> = Vec::new();
        let mut list: Option<(bool, bool)> = None;
        for b in blocks {
            let last = list.take();
            let made = match b {
                // A blank paragraph: the space that doesn't break is no blank to Markdown.
                Block::Para(t, _) if t.is_empty() => "\u{a0}".into(),
                Block::Para(t, _) => self.line(t),
                Block::Heading(n, t) => {
                    let t = self.line(t).replace("\\\n", " ");
                    if t.is_empty() { t } else { format!("{} {t}", "#".repeat((*n).clamp(1, 6) as usize)) }
                }
                Block::Code(t) => {
                    let run = t.split(|c| c != '`').map(str::len).max().unwrap_or(0).max(2);
                    let fence = "`".repeat(run + 1);
                    format!("{fence}\n{}\n{fence}", t.replace("\r\n", "\n").trim_end_matches('\n'))
                }
                Block::Quote(b) => {
                    let t = self.blocks(b);
                    if t.is_empty() { t } else { t.split('\n').map(|l| if l.is_empty() { ">".into() } else { format!("> {l}") }).collect::<Vec<_>>().join("\n") }
                }
                Block::List(start, items) => {
                    // A list right behind another one needs other marks.
                    let other = last.is_some_and(|(n, o)| n == start.is_some() && !o);
                    list = Some((start.is_some(), other));
                    let loose = items.iter().any(|i| i.len() > 1 && !matches!(&i[..], [Block::Para(..), Block::List(..)]));
                    let mut all = Vec::new();
                    for (n, i) in items.iter().enumerate() {
                        let mark = match start {
                            Some(s) => format!("{}{} ", s.saturating_add(n as u32).min(999_999_999), if other { ')' } else { '.' }),
                            None => if other { "* " } else { "- " }.into(),
                        };
                        let mut t = self.blocks(i);
                        if !loose {
                            t = t.replace("\n\n", "\n");
                        }
                        all.push(format!("{mark}{}", shift(&t, &" ".repeat(mark.len()))).trim_end().to_string());
                    }
                    all.join(if loose { "\n\n" } else { "\n" })
                }
                Block::Table(t) => self.table(t),
                Block::Picture(s) => {
                    let mut t = String::new();
                    self.picture(s, &mut t);
                    t
                }
                Block::Rule => "---".into(),
                Block::PageBreak => String::new(),
            };
            if made.is_empty() {
                list = list.or(last);
            } else {
                out.push(made);
            }
        }
        out.join("\n\n")
    }

    fn table(&mut self, t: &'a Table) -> String {
        let grid = grid(t);
        let wide = grid.iter().map(Vec::len).max().unwrap_or(0);
        if wide == 0 {
            return String::new();
        }
        let was = std::mem::replace(&mut self.cell, true);
        let mut out = Vec::new();
        for (r, row) in grid.iter().enumerate() {
            let mut line = String::from("|");
            for s in row {
                if let Slot::Cell(c, ..) = s {
                    line.push(' ');
                    let mut parts = Vec::new();
                    self.cells(&c.blocks, &mut parts);
                    line += &parts.join("<br>");
                }
                line += " |";
            }
            out.push(line);
            if r == 0 {
                out.push(format!("|{}", " --- |".repeat(wide)));
            }
        }
        self.cell = was;
        out.join("\n")
    }

    /// What is in a cell, as lines.
    fn cells(&mut self, blocks: &'a [Block], out: &mut Vec<String>) {
        for b in blocks {
            match b {
                Block::Para(t, _) | Block::Heading(_, t) => out.push(self.line(t)),
                Block::Quote(b) => self.cells(b, out),
                Block::List(start, items) => {
                    for (n, i) in items.iter().enumerate() {
                        let at = out.len();
                        self.cells(i, out);
                        if let Some(l) = out.get_mut(at) {
                            *l = format!("{} {l}", start.map_or("•".into(), |s| format!("{}.", s.saturating_add(n as u32))));
                        }
                    }
                }
                Block::Picture(s) => {
                    let mut t = String::new();
                    self.picture(s, &mut t);
                    out.push(t);
                }
                Block::Table(t) => {
                    for r in &t.rows {
                        let at = out.len();
                        r.iter().for_each(|c| self.cells(&c.blocks, out));
                        let row = out.split_off(at).join(", ");
                        out.push(row);
                    }
                }
                Block::Code(t) => t.lines().for_each(|l| {
                    let mut s = String::from(".");
                    self.safe(l, &mut s);
                    out.push(s[1..].to_string());
                }),
                Block::Rule | Block::PageBreak => {}
            }
        }
        out.retain(|l| !l.is_empty());
    }
}

// ---- plain text --------------------------------------------------------------------------------------------

struct Plain<'a> {
    out: String,
    notes: Vec<&'a [Block]>,
    note: bool,
    /// Furigana are in the text, so 《 means something.
    ruby: bool,
    dense: bool,
    started: bool,
}

/// Plain text, with the lines of a table under each other and the notes at the end.
pub fn text(doc: &Doc) -> String {
    let mut ruby = false;
    each(&doc.blocks, &mut |t| ruby |= matches!(t, Thing::Inline(Inline::Ruby(..))));
    let mut p = Plain { out: String::new(), notes: Vec::new(), note: false, ruby, dense: manner(doc).tight && language(doc).starts_with("ja"), started: false };
    // A book says what it is at the start, if it doesn't anyway.
    let start: String = doc.blocks.iter().take(6).map(|b| words(std::slice::from_ref(b))).collect();
    if !doc.meta.author.is_empty() && !doc.meta.title.is_empty() && !start.contains(doc.meta.title.trim()) {
        p.out += &format!("{}\n{}\n\n", doc.meta.title.trim(), doc.meta.author.trim());
    }
    p.blocks(&doc.blocks, "");
    if !p.notes.is_empty() {
        (p.note, p.dense) = (true, false);
        p.gap(2);
        for (i, b) in std::mem::take(&mut p.notes).into_iter().enumerate() {
            p.gap(1);
            let mark = format!("[{}] ", i + 1);
            p.item(&mark, b, "");
        }
    }
    let lines: Vec<&str> = p.out.trim_end().lines().map(str::trim_end).collect();
    lines.join("\r\n").trim_start_matches(['\r', '\n']).to_string() + "\r\n"
}

/// How many columns a letter takes.
fn columns(c: char) -> usize {
    match c {
        '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{ad}' => 0,
        '\u{1100}'..='\u{115f}' | '\u{2e80}'..='\u{303e}' | '\u{3041}'..='\u{a4cf}' | '\u{ac00}'..='\u{d7a3}' | '\u{f900}'..='\u{faff}' | '\u{fe30}'..='\u{fe6f}' | '\u{ff00}'..='\u{ff60}' | '\u{ffe0}'..='\u{ffe6}' | '\u{1f300}'..='\u{1faff}' | '\u{20000}'..='\u{3fffd}' => 2,
        _ => 1,
    }
}

fn width(s: &str) -> usize {
    s.chars().map(columns).sum()
}

fn wrap(line: &str, most: usize, out: &mut Vec<String>) {
    let (mut now, mut wide) = (String::new(), 0);
    for word in line.split_inclusive(|c: char| c == ' ' || columns(c) == 2) {
        let w = width(word.trim_end());
        if wide + w > most && wide > 0 {
            out.push(std::mem::take(&mut now));
            wide = 0;
        }
        if w > most {
            for c in word.chars() {
                if wide + columns(c) > most && wide > 0 {
                    out.push(std::mem::take(&mut now));
                    wide = 0;
                }
                now.push(c);
                wide += columns(c);
            }
        } else {
            now += word;
            wide += width(word);
        }
    }
    out.push(now);
}

impl<'a> Plain<'a> {
    /// At least this many empty lines before what comes next.
    fn gap(&mut self, lines: usize) {
        if self.out.is_empty() {
            return;
        }
        let have = self.out.len() - self.out.trim_end_matches('\n').len();
        for _ in have..lines + 1 {
            self.out.push('\n');
        }
    }

    fn inline(&mut self, text: &'a [Inline], out: &mut String) {
        for i in text {
            match i {
                Inline::Text(t, _) => {
                    for c in t.chars() {
                        match c {
                            '《' if self.ruby => out.push('≪'),
                            '》' if self.ruby => out.push('≫'),
                            '\n' | '\r' => out.push(' '),
                            '\u{ad}' => {}
                            c if c.is_control() && c != '\t' => {}
                            c => out.push(c),
                        }
                    }
                }
                Inline::Break => out.push('\n'),
                Inline::Link(to, t) => {
                    let at = out.len();
                    self.inline(t, out);
                    // The address, unless it is what's written.
                    if let Some(w) = web(to) {
                        let bare = w.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("mailto:").trim_end_matches('/');
                        if !out[at..].contains(bare) && !out[at..].contains(to.as_str()) {
                            *out += &format!(" ({})", w.trim_start_matches("mailto:"));
                        }
                    }
                }
                Inline::Anchor(_) => {}
                Inline::Ruby(t, r) => {
                    let mut base = String::new();
                    self.inline(t, &mut base);
                    let kanji = |c: char| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}' | '々' | '〆' | '〇' | 'ヶ' | '※');
                    if !base.chars().all(kanji) || out.ends_with(kanji) {
                        out.push('｜');
                    }
                    let r: String = r.chars().filter(|c| !c.is_control() && !"《》".contains(*c)).collect();
                    *out += &if r.is_empty() || base.is_empty() { base } else { format!("{base}《{r}》") };
                }
                Inline::Picture(s) if s.alt.trim().is_empty() => {}
                Inline::Picture(s) => *out += &format!("[{}]", s.alt.split_whitespace().collect::<Vec<_>>().join(" ")),
                Inline::Note(b) if self.note => *out += &format!(" ({})", words(b)),
                Inline::Note(b) => {
                    self.notes.push(b);
                    *out += &format!("[{}]", self.notes.len());
                }
            }
        }
    }

    /// Some blocks behind a mark such as "1. ".
    fn item(&mut self, mark: &str, blocks: &'a [Block], lead: &str) {
        let deeper = format!("{lead}{}", " ".repeat(mark.len()));
        let mut inner = Plain { out: String::new(), notes: std::mem::take(&mut self.notes), note: self.note, ruby: self.ruby, dense: self.dense, started: false };
        inner.blocks(blocks, &deeper);
        self.notes = inner.notes;
        let text = inner.out.trim_end();
        self.out += lead;
        self.out += mark;
        self.out += text.strip_prefix(&deeper).unwrap_or(text).trim_start_matches(' ');
        self.out.push('\n');
    }

    fn put(&mut self, text: &str, lead: &str) {
        for l in text.split('\n') {
            self.out += lead;
            self.out += l;
            self.out.push('\n');
        }
    }

    fn blocks(&mut self, blocks: &'a [Block], lead: &str) {
        for b in blocks {
            let between = usize::from(!self.dense);
            match b {
                Block::Para(t, _) if t.is_empty() => self.gap(between + 1),
                Block::Heading(_, t) | Block::Para(t, _) => {
                    let mut line = String::new();
                    self.inline(t, &mut line);
                    let head = matches!(b, Block::Heading(..));
                    if line.trim().is_empty() {
                        continue;
                    }
                    // The space at the start of a Japanese paragraph stays.
                    let line = line.trim_matches([' ', '\n']);
                    self.gap(if !self.started { 0 } else if head { 2 } else { between });
                    self.put(&if head { line.replace('\n', " ") } else { line.to_string() }, lead);
                    if head {
                        self.gap(1);
                    }
                }
                Block::Code(t) => {
                    self.gap(1);
                    self.put(&t.replace('\r', "").trim_end().replace('\t', "    "), &format!("{lead}    "));
                    self.gap(1);
                }
                Block::Quote(b) => {
                    self.gap(1);
                    self.blocks(b, &format!("{lead}    "));
                    self.gap(1);
                }
                Block::List(start, items) => {
                    self.gap(usize::from(self.started && lead.is_empty()));
                    for (n, i) in items.iter().enumerate() {
                        let mark = start.map_or("- ".into(), |s| format!("{}. ", s.saturating_add(n as u32)));
                        self.item(&mark, i, lead);
                    }
                }
                Block::Table(t) => self.table(t, lead),
                Block::Picture(s) if s.alt.trim().is_empty() => continue,
                Block::Picture(s) => {
                    self.gap(between);
                    self.put(&format!("[{}]", s.alt.split_whitespace().collect::<Vec<_>>().join(" ")), lead);
                }
                Block::Rule => {
                    self.gap(1);
                    self.put("* * *", lead);
                    self.gap(1);
                }
                Block::PageBreak => {
                    self.gap(2);
                    continue;
                }
            }
            self.started = true;
        }
    }

    fn table(&mut self, t: &'a Table, lead: &str) {
        let grid = grid(t);
        let wide = grid.iter().map(Vec::len).max().unwrap_or(0);
        let mut rows: Vec<Vec<Vec<String>>> = Vec::new();
        let mut most = vec![0; wide];
        for row in &grid {
            let mut line = vec![Vec::new(); wide];
            for (i, s) in row.iter().enumerate() {
                if let Slot::Cell(c, across, _) = s {
                    let mut inner = Plain { out: String::new(), notes: std::mem::take(&mut self.notes), note: self.note, ruby: self.ruby, dense: true, started: false };
                    inner.blocks(&c.blocks, "");
                    self.notes = inner.notes;
                    line[i] = inner.out.trim().lines().filter(|l| !l.trim().is_empty()).map(|l| l.replace('\t', " ")).collect();
                    if *across == 1 {
                        most[i] = line[i].iter().map(|l| width(l)).max().unwrap_or(0).max(most[i]);
                    }
                }
            }
            rows.push(line);
        }
        most.iter_mut().for_each(|m| *m = (*m).clamp(1, 100));
        while most.iter().sum::<usize>() + 2 * wide > 110 {
            match most.iter_mut().max() {
                Some(m) if *m > 12 => *m -= 1,
                _ => break,
            }
        }
        self.gap(1);
        for (r, row) in rows.iter().enumerate() {
            let cells: Vec<Vec<String>> = row.iter().zip(&most).map(|(c, most)| {
                let mut out = Vec::new();
                c.iter().for_each(|l| wrap(l, *most, &mut out));
                out
            }).collect();
            for n in 0..cells.iter().map(Vec::len).max().unwrap_or(0).max(1) {
                let mut line = String::new();
                for (c, most) in cells.iter().zip(&most) {
                    let t = c.get(n).map_or("", |t| t.trim_end());
                    line += t;
                    line.extend(std::iter::repeat_n(' ', most.saturating_sub(width(t)) + 2));
                }
                self.put(line.trim_end(), lead);
            }
            if r + 1 == t.head {
                let line: Vec<String> = most.iter().map(|m| "-".repeat(*m)).collect();
                self.put(&line.join("  "), lead);
            }
        }
        self.gap(1);
    }
}

/// The tables. Several are told apart by an empty line and the heading above them.
pub fn csv(doc: &Doc) -> Option<String> {
    // Not those in a cell of another.
    fn find<'a>(blocks: &'a [Block], head: &mut Option<String>, out: &mut Vec<(Option<String>, &'a Table)>) {
        for b in blocks {
            match b {
                Block::Heading(_, t) => *head = Some(plain(t)),
                Block::Table(t) => out.push((head.take(), t)),
                Block::Quote(b) => find(b, head, out),
                Block::List(_, i) => i.iter().for_each(|i| find(i, head, out)),
                _ => {}
            }
        }
    }
    let mut tables = Vec::new();
    find(&doc.blocks, &mut None, &mut tables);
    // Excel needs the mark at the start to see that it is UTF-8.
    let mut out = String::from("\u{feff}");
    let many = tables.len() > 1;
    for (i, (name, t)) in tables.iter().enumerate() {
        if i > 0 {
            out += "\r\n";
        }
        if let Some(n) = name.as_ref().filter(|n| many && !n.trim().is_empty()) {
            out += &format!("{}\r\n", field(n.trim()));
        }
        for row in grid(t) {
            let line: Vec<String> = row.iter().map(|s| if let Slot::Cell(c, ..) = s { field(&lines(&c.blocks)) } else { String::new() }).collect();
            out += &line.join(",");
            out += "\r\n";
        }
    }
    (!tables.is_empty()).then_some(out)
}

fn lines(blocks: &[Block]) -> String {
    let mut all: Vec<String> = Vec::new();
    for b in blocks {
        match b {
            Block::Heading(_, t) | Block::Para(t, _) => {
                let parts = t.split(|i| matches!(i, Inline::Break)).map(plain);
                all.extend(parts);
            }
            Block::List(_, items) => all.extend(items.iter().map(|i| lines(i))),
            Block::Code(t) => all.push(t.clone()),
            b => all.push(words(std::slice::from_ref(b))),
        }
    }
    all.join("\n").trim().to_string()
}

fn field(t: &str) -> String {
    let t: String = t.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
    // What starts like a formula would be one in Excel, and a document from anywhere must not bring
    // any along.
    let sum = t.starts_with(['=', '@']) || t.starts_with(['+', '-']) && t.contains(['(', '|', '!']) && t[1..].chars().any(char::is_alphabetic);
    let t = if sum { format!("'{t}") } else { t };
    if t.contains([',', '"', '\n', ';', '\t']) { format!("\"{}\"", t.replace('"', "\"\"")) } else { t }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::convert::doc::{Align, Shown, Table};

    pub fn t(s: &str) -> Inline {
        Inline::Text(s.into(), Style::default())
    }

    pub fn p(s: &str) -> Block {
        Block::Para(vec![t(s)], Align::Start)
    }

    pub fn cell(s: &str, across: u16, down: u16) -> Cell {
        Cell { blocks: vec![p(s)], across, down }
    }

    pub fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 99])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// A bit of everything.
    pub fn sample() -> Doc {
        let mut d = Doc::default();
        (d.meta.title, d.meta.author) = ("Ships & <sails>".into(), "Mara Ellery".into());
        let (cover, small) = (d.picture(&png(300, 400), "image/png"), d.picture(&png(40, 30), "image/png"));
        let evil = d.picture(b"<svg xmlns='http://www.w3.org/2000/svg'><script>bad()</script></svg>", "image/svg+xml");
        d.cover = Some(cover);
        let bold = Style { bold: true, ..Default::default() };
        d.blocks = vec![
            Block::Heading(1, vec![t("One & two")]),
            Block::Para(vec![t("A "), Inline::Text("bold".into(), bold), t(" word."), Inline::Note(vec![p("The <note>.")]), t(" Go "), Inline::Link("#x".into(), vec![t("there")]), t(", "), Inline::Link("https://example.com/?a=1&b=2".into(), vec![t("out")]), t(" or "), Inline::Link("javascript:bad()".into(), vec![t("nowhere")]), t("."), Inline::Break, Inline::Ruby(vec![t("漢字")], "かんじ".into())], Align::Start),
            Block::List(Some(3), vec![vec![p("three")], vec![p("four"), Block::List(None, vec![vec![p("deep")]])], vec![]]),
            Block::Table(Table { head: 1, rows: vec![vec![cell("Name", 1, 1), cell("Sum", 1, 1)], vec![cell("=1+1", 2, 1)], vec![cell("tall", 1, 9), cell("-5", 1, 1)], vec![Cell { blocks: vec![Block::Table(Table { head: 0, rows: vec![vec![cell("inner", 1, 1)]] })], across: 60000, down: 60000 }]] }),
            Block::Quote(vec![p("Quoted.")]),
            Block::Code("a < b\n  ```".into()),
            Block::Rule,
            p("After."),
            Block::PageBreak,
            Block::Heading(1, vec![Inline::Anchor("x".into()), t("There")]),
            Block::Picture(Shown { picture: small, alt: "a \"small\" one".into(), width: None }),
            Block::Picture(Shown { picture: evil, alt: "evil".into(), width: None }),
            Block::Picture(Shown { picture: 99, alt: String::new(), width: Some(-3.0) }),
            p("The end.\u{1}\u{fffe}"),
        ];
        d
    }

    /// Lists, quotes and tables, all the way down.
    pub fn deep(n: usize) -> Doc {
        let mut b = vec![p("bottom")];
        for i in 0..n {
            b = vec![match i % 3 {
                0 => Block::Quote(b),
                1 => Block::List(Some(1), vec![b]),
                _ => Block::Table(Table { head: 0, rows: vec![vec![Cell { blocks: b, across: 1, down: 1 }]] }),
            }];
        }
        Doc { blocks: b, ..Default::default() }
    }

    /// Every tag closed in order, every attribute quoted and there once, no stray signs, ids once.
    pub fn well(x: &str) {
        let name = |s: &str| -> String { s.chars().take_while(|c| c.is_alphanumeric() || ":-_.".contains(*c)).collect() };
        let (mut open, mut ids) = (Vec::new(), HashSet::new());
        assert!(!x.chars().any(|c| c.is_control() && !"\n\r\t".contains(c) || matches!(c, '\u{fffe}' | '\u{ffff}')));
        for and in x.split('&').skip(1) {
            let word = and.split(';').next().unwrap();
            assert!(["amp", "lt", "gt", "quot", "apos"].contains(&word) || word.starts_with('#') && word.len() < 9, "&{word}");
        }
        for (i, part) in x.split('<').enumerate().skip(1) {
            let (tag, after) = part.split_once('>').unwrap_or_else(|| panic!("<{part}"));
            assert!(i > 0 && (!open.is_empty() || after.trim().is_empty() || tag.starts_with(|c: char| c.is_alphabetic())), "{after}");
            if tag.starts_with(['?', '!']) {
                continue;
            }
            if let Some(end) = tag.strip_prefix('/') {
                assert_eq!(open.pop().as_deref(), Some(end), "near {}", &part[..part.len().min(80)]);
                continue;
            }
            let n = name(tag);
            assert!(!n.is_empty(), "<{tag}");
            let (mut rest, mut seen) = (tag[n.len()..].trim_end_matches('/').trim(), HashSet::new());
            while !rest.is_empty() {
                let a = name(rest);
                let (v, r) = rest[a.len()..].strip_prefix("=\"").and_then(|r| r.split_once('"')).unwrap_or_else(|| panic!("<{tag}"));
                assert!(seen.insert(a.clone()), "{a} twice in <{tag}");
                assert!(a != "id" || n.contains("NvPr") || ids.insert(v.to_string()), "id {v} twice");
                rest = r.trim_start();
            }
            if !tag.ends_with('/') {
                open.push(n);
            }
        }
        assert!(open.is_empty(), "{open:?}");
    }

    #[test]
    fn web_page() {
        let h = html(&sample());
        for s in ["<!DOCTYPE html>", "Ships &amp; &lt;sails&gt;", "<ruby>漢字", "href=\"https://example.com/?a=1&amp;b=2\"", "start=\"3\"", "a &lt; b\n  ```"] {
            assert!(h.contains(s), "{s}");
        }
        assert!(!h.contains("bad()") && !h.contains("javascript:"));
        // As in the app, the body of it is also good XML.
        let body = &h[h.find("<body").unwrap()..h.find("</html>").unwrap()];
        well(&body.replace("<br>", "<br/>").replace("<hr>", "<hr/>").split("<img ").enumerate().map(|(i, s)| if i == 0 { s.to_string() } else { format!("<img/>{}", s.split_once('>').unwrap().1) }).collect::<String>());
        html(&deep(90));
        assert!(html(&Doc::default()).contains("</html>"));
    }

    #[test]
    fn plain_text() {
        let s = text(&sample()).replace("\r\n", "\n");
        for x in ["Ships & <sails>\nMara Ellery\n", "A bold word.[1] Go there, out (https://example.com/?a=1&b=2) or nowhere.\n漢字《かんじ》", "3. three\n4. four\n", "- deep", "[1] The <note>."] {
            assert!(s.contains(x), "{x}\n{s}");
        }
        assert!(text(&deep(90)).contains("bottom"));
    }

    #[test]
    fn marks() {
        let (m, pictures) = markdown(&sample());
        for x in ["# One & two", "A **bold** word.[^1]", "[out](https://example.com/?a=1&b=2)", "3. three", "| Name | Sum |\n| --- | --- |", "> Quoted.", "````\na < b\n  ```\n````", "[^1]: The \\<note>."] {
            assert!(m.contains(x), "{x}\n{m}");
        }
        assert!(!m.contains("javascript") && !m.contains("evil"));
        assert_eq!(pictures.len(), 2);
        assert!(pictures.iter().all(|p| m.contains(&p.0) && !p.0.contains(['/', '\\', ':', '<', '&', ' '])));
        let one = |s: &str| markdown(&Doc { blocks: vec![p(s)], ..Default::default() }).0.trim_end().to_string();
        assert_eq!(one("# no heading"), "\\# no heading");
        assert_eq!(one("1. no list"), "1\\. no list");
        assert_eq!(one("- none"), "\\- none");
        assert_eq!(one("a * b_c <i>"), "a \\* b_c \\<i>");
    }

    #[test]
    fn tables_as_csv() {
        let c = csv(&sample()).unwrap();
        assert!(c.starts_with('\u{feff}'));
        // No formula runs when it's opened, but a number stays one.
        assert!(c.contains("Name,Sum\r\n'=1+1,\r\ntall,-5\r\n"), "{c}");
        assert!(csv(&Doc::default()).is_none());
        assert_eq!(field("a\"b,c"), "\"a\"\"b,c\"");
    }

    #[test]
    fn addresses() {
        assert_eq!(web("https://example.com/a b\"<").unwrap(), "https://example.com/a%20b%22%3C");
        for bad in ["javascript:x", " JaVa\nscript:x", "file:///C:/x", "data:text/html,x", "x.exe", "\\\\host\\x", "ms-word:x", ""] {
            assert_eq!(web(bad), None, "{bad}");
        }
    }

    #[test]
    fn grids() {
        let t = Table { head: 0, rows: vec![vec![cell("a", u16::MAX, u16::MAX)]; 3000] };
        assert!(grid(&t).iter().map(Vec::len).sum::<usize>() < 5_000_000);
        let t = Table { head: 1, rows: vec![vec![cell("a", 1, 5), cell("b", 1, 1)], vec![cell("c", 1, 1)]] };
        assert!(matches!(&grid(&t)[..], [a, b] if matches!(a[..], [Slot::Cell(_, 1, 1), Slot::Cell(..)]) && matches!(b[..], [Slot::Cell(..), Slot::Empty])));
        assert_eq!(spans(30).collect::<Vec<_>>(), [(0, 14), (14, 28), (28, 30)]);
        assert_eq!(base64(b"ab") + &base64(b"abc") + &base64(b"a"), "YWI=YWJjYQ==");
    }
}
