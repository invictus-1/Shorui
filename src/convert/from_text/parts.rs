//! What all the readers of documents share: paragraphs become lists and headings here, and what
//! makes no sense outside the document it came from goes.

use crate::words::{key, tr};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::Path,
    rc::Rc,
};

use crate::{
    books::{book, xml::El},
    convert::doc::*,
};

pub const LARGE: &str = key("This file is too large to convert.");
pub const DAMAGED: &str = key("This file is damaged or isn't what its name says.");
pub const LOCKED: &str = key("This file has a password.");

/// Cells in all tables of a document.
pub const MOST_CELLS: usize = 3_000_000;
pub const MOST_COLUMNS: usize = 2000;
/// All pictures together. What comes after that is left out.
const MOST_PICTURES: usize = 768 << 20;
/// Quotes, lists and tables in each other. Writers go through them step by step, so it has to end.
const DEEPEST: usize = 16;

/// Runs a reader where nested things don't run out of stack, and where a panic costs only the file.
pub fn safely(f: impl FnOnce() -> Result<Doc, String> + Send) -> Result<Doc, String> {
    std::thread::scope(|s| {
        let t = std::thread::Builder::new().name(crate::books::THREAD.into()).stack_size(64 << 20).spawn_scoped(s, f);
        t.map_err(|e| e.to_string())?.join().unwrap_or_else(|_| Err(tr(DAMAGED).into()))
    })
}

pub fn read(path: &Path, most: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    book_file(path)?.take(most + 1).read_to_end(&mut bytes).map_err(|_| tr("This file can't be read."))?;
    if bytes.len() as u64 > most {
        return Err(tr(LARGE).into());
    }
    Ok(bytes)
}

fn book_file(path: &Path) -> Result<std::fs::File, String> {
    crate::books::files::open(path).map_err(|_| tr("This file can't be opened.").into())
}

/// `book::decode`, and the two it doesn't know: mail's old Japanese and UTF-16 without a mark.
pub fn decode(b: &[u8]) -> String {
    let head = &b[..b.len().min(4000)];
    if encoding_rs::Encoding::for_bom(b).is_none() {
        let zeros = |odd: usize| head.iter().skip(odd).step_by(2).filter(|b| **b == 0).count();
        if head.len() > 3 && (zeros(0) + zeros(1)) * 3 > head.len() {
            let enc = if zeros(1) > zeros(0) { encoding_rs::UTF_16LE } else { encoding_rs::UTF_16BE };
            return enc.decode_without_bom_handling(b).0.into_owned();
        }
        if b.is_ascii() && b.windows(3).any(|w| w == b"\x1b$B" || w == b"\x1b$@") {
            return encoding_rs::ISO_2022_JP.decode_without_bom_handling(b).0.into_owned();
        }
    }
    book::decode(b)
}

/// Chinese and Japanese signs, which have no spaces between them.
pub fn wide(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{fe30}'..='\u{fe4f}' | '\u{ff00}'..='\u{ff60}' | '\u{ffe0}'..='\u{ffe6}' | '\u{20000}'..='\u{3ffff}')
}

/// Fonts whose letters are all as wide: program code, mostly.
pub fn mono(font: &str) -> bool {
    let f = font.to_lowercase();
    ["courier", "consolas", "monaco", "menlo", "lucida console", "lucida sans typewriter", "monospace", "cascadia", "fira code", "fixedsys", "typewriter", " mono", "source code", "hack", "terminal"].iter().any(|m| f.contains(m))
}

/// "RRGGBB", with or without its #.
pub fn hex(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    (s.len() == 6 && s.is_ascii()).then(|| u32::from_str_radix(s, 16).ok()).flatten()
}

// ---- lines -----------------------------------------------------------------------------------

/// A paragraph while it is being read.
#[derive(Default)]
pub struct Line {
    parts: Vec<(Option<Rc<str>>, Inline)>,
    /// Letters, and their sizes added up.
    size: (f32, f32),
    count: usize,
}

impl Line {
    pub fn text(&mut self, link: &Option<Rc<str>>, t: &str, style: Style, size: f32) {
        if t.is_empty() {
            return;
        }
        self.count += 1;
        let n = t.trim().chars().count() as f32;
        self.size = (self.size.0 + n, self.size.1 + n * size);
        if let Some((l, Inline::Text(old, s))) = self.parts.last_mut() {
            if *s == style && l == link {
                return old.push_str(t);
            }
        }
        self.parts.push((link.clone(), Inline::Text(t.into(), style)));
    }

    pub fn add(&mut self, link: &Option<Rc<str>>, i: Inline) {
        self.count += 1;
        self.parts.push((link.clone(), i));
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// Goes up with everything that is added.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Of its letters, on average.
    pub fn size(&self) -> f32 {
        if self.size.0 > 0.0 { self.size.1 / self.size.0 } else { 0.0 }
    }

    pub fn done(&mut self) -> Vec<Inline> {
        let mut out: Vec<Inline> = Vec::new();
        let mut open: Option<Rc<str>> = None;
        for (link, i) in std::mem::take(&mut self.parts) {
            match (&link, out.last_mut()) {
                (Some(_), Some(Inline::Link(_, kids))) if link == open => kids.push(i),
                (Some(l), _) => out.push(Inline::Link(l.to_string(), vec![i])),
                (None, _) => out.push(i),
            }
            open = link;
        }
        self.size = (0.0, 0.0);
        out
    }
}

// ---- paragraphs ------------------------------------------------------------------------------

/// What stands before a paragraph of a list.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Mark {
    #[default]
    None,
    Dot,
    Number(u32),
    /// Anything that isn't a plain number: "a)", "§ 2", "1.1".
    Label(String),
}

impl Mark {
    /// From what a document shows there.
    pub fn from_shown(s: &str) -> Self {
        let s = s.trim();
        let n = s.trim_start_matches('(').trim_end_matches(['.', ')', '．', '）', ':']);
        match n.parse() {
            Ok(n) => Self::Number(n),
            _ if s.chars().any(char::is_alphanumeric) && s != "o" => Self::Label(s.into()),
            _ => Self::Dot,
        }
    }
}

/// A paragraph, or something between paragraphs.
#[derive(Default)]
pub struct Piece {
    pub block: Option<Block>,
    pub mark: Mark,
    /// How deep in a list. One without a mark but with a level goes on with the item before it.
    pub level: u8,
    pub size: f32,
    /// Contents and index: their page numbers mean nothing here.
    pub toc: bool,
}

impl From<Block> for Piece {
    fn from(b: Block) -> Self {
        Self { block: Some(b), ..Default::default() }
    }
}

/// Paragraphs to blocks. `whole`: this is the document, not a cell or a footnote.
pub fn build(mut pieces: Vec<Piece>, whole: bool) -> Vec<Block> {
    if whole {
        guess(&mut pieces);
        let heads = pieces.iter().filter(|p| !p.toc && matches!(p.block, Some(Block::Heading(..)))).count();
        // "Contents" itself goes with them.
        for i in 1..pieces.len() {
            let name = matches!(&pieces[i - 1].block, Some(Block::Para(t, _) | Block::Heading(_, t)) if ["contents", "table of contents", "目次", "inhalt", "inhaltsverzeichnis", "table des matières", "sommaire", "índice", "indice", "inhoud"].contains(&plain(t).trim().to_lowercase().as_str()));
            pieces[i - 1].toc |= pieces[i].toc && name;
        }
        if heads > 1 {
            pieces.retain(|p| !p.toc);
        }
    }
    let (mut out, mut items) = (Vec::new(), Vec::new());
    for p in pieces {
        let blank = matches!(&p.block, Some(Block::Para(t, _)) if t.is_empty());
        if p.mark != Mark::None || p.level > 0 && !items.is_empty() && !blank {
            items.push(p);
            continue;
        }
        if blank && !items.is_empty() {
            // Empty lines between the items of a list don't end it.
            continue;
        }
        out.append(&mut nest(std::mem::take(&mut items)));
        out.extend(p.block);
    }
    out.append(&mut nest(items));
    out
}

fn nest(pieces: Vec<Piece>) -> Vec<Block> {
    let mut out = Vec::new();
    let mut it = pieces.into_iter().peekable();
    while let Some(p) = it.next() {
        let mut kids = Vec::new();
        while let Some(k) = it.next_if(|k| k.level > p.level) {
            kids.push(k);
        }
        let mut blocks: Vec<Block> = p.block.into_iter().collect();
        blocks.append(&mut nest(kids));
        out.push((p.mark, blocks));
    }
    items(out)
}

/// Makes lists of items with the same kind of mark. The model knows dots and plain numbers, so all
/// other marks become part of the text.
pub fn items(list: Vec<(Mark, Vec<Block>)>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for (mark, mut blocks) in list {
        let start = match mark {
            Mark::Number(n) => Some(n),
            Mark::Dot => None,
            _ => {
                if let Mark::Label(l) = mark {
                    label(&mut blocks, &l);
                }
                out.append(&mut blocks);
                continue;
            }
        };
        match (out.last_mut(), start) {
            (Some(Block::List(None, v)), None) => v.push(blocks),
            (Some(Block::List(Some(from), v)), Some(n)) if *from as u64 + v.len() as u64 == n as u64 => v.push(blocks),
            _ => out.push(Block::List(start, vec![blocks])),
        }
    }
    out
}

/// Writes "a)" and the like before the first paragraph.
pub fn label(blocks: &mut Vec<Block>, l: &str) {
    let l = Inline::Text(format!("{l} "), Style::default());
    match blocks.first_mut() {
        Some(Block::Para(t, _) | Block::Heading(_, t)) => t.insert(0, l),
        _ => blocks.insert(0, Block::Para(vec![l], Align::Start)),
    }
}

/// Whether all its letters are like this.
pub fn all(text: &[Inline], like: &dyn Fn(&Style) -> bool) -> bool {
    text.iter().all(|i| match i {
        Inline::Text(t, s) => t.trim().is_empty() || like(s),
        Inline::Link(_, t) | Inline::Ruby(t, _) => all(t, like),
        Inline::Break | Inline::Anchor(_) | Inline::Note(_) => true,
        Inline::Picture(_) => false,
    })
}

/// "Chapter 3", "Prologue", "第三章 海": the whole line is the start of a chapter. Says how deep.
pub fn chapter(line: &str) -> Option<u8> {
    let line = line.trim();
    if line.is_empty() || line.chars().count() > 60 || line.ends_with([',', ';', '、', '。', '」']) {
        return None;
    }
    let low = line.to_lowercase();
    let mut words = low.split(|c: char| c.is_whitespace() || matches!(c, '.' | ':' | '-' | '—' | '–')).filter(|w| !w.is_empty());
    let (first, second) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let number = !second.is_empty()
        && (second.chars().all(|c| c.is_ascii_digit())
            || second.chars().all(|c| "ivxlc".contains(c))
            || ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen", "twenty", "the", "first", "second", "third"].contains(&second.split('-').next().unwrap_or("")));
    // "Part of it was gone." is none.
    let whole = !line.ends_with(['.', '!', '?']) || line.split_whitespace().count() < 4;
    match first {
        "part" | "book" | "volume" | "teil" | "partie" if number && whole => return Some(0),
        "chapter" | "kapitel" | "chapitre" | "capítulo" | "capitolo" | "hoofdstuk" if number && (whole || second != "the") => return Some(1),
        "prologue" | "epilogue" | "prolog" | "epilog" | "foreword" | "preface" | "introduction" | "afterword" | "acknowledgements" | "acknowledgments" if second.is_empty() => return Some(1),
        _ => {}
    }
    if ["プロローグ", "エピローグ", "はじめに", "おわりに", "あとがき", "まえがき", "序章", "終章"].contains(&line) {
        return Some(1);
    }
    let r = line.strip_prefix('第')?;
    let (i, kind) = r.char_indices().find(|(_, c)| "章話部巻回節编編".contains(*c))?;
    let n = &r[..i];
    let digits = (1..=5).contains(&n.chars().count()) && n.chars().all(|c| c.is_numeric() || "〇一二三四五六七八九十百千".contains(c));
    digits.then_some(if "部巻编編".contains(kind) { 0 } else { 1 })
}

/// Headings for documents that have none, where it's plain which lines are meant as such: short,
/// bold or larger than the rest, and not many.
fn guess(pieces: &mut [Piece]) {
    let mut sizes: HashMap<u32, usize> = HashMap::new();
    let (mut paras, mut letters, mut heads) = (0, 0, 0);
    for p in pieces.iter().filter(|p| !p.toc) {
        match &p.block {
            Some(Block::Para(t, _)) => {
                let n = plain(t).trim().chars().count();
                paras += (n > 0) as usize;
                letters += n;
                *sizes.entry((p.size * 2.0).round() as u32).or_default() += n;
            }
            Some(Block::Heading(..)) => heads += 1,
            _ => {}
        }
    }
    // One may be the title.
    if heads > 1 || paras < 5 {
        return;
    }
    let body = sizes.iter().max_by_key(|s| (*s.1, *s.0)).map_or(0.0, |s| *s.0 as f32 / 2.0);
    let chapters = pieces.iter().filter(|p| p.mark == Mark::None && matches!(&p.block, Some(Block::Para(t, _)) if chapter(&plain(t)).is_some())).count();
    // Which, and what they look like: the larger the number, the higher.
    let mut found: Vec<(usize, u32)> = Vec::new();
    for (i, p) in pieces.iter().enumerate() {
        let Some(Block::Para(t, _)) = &p.block else { continue };
        if p.mark != Mark::None || p.level > 0 || p.toc || t.iter().any(|i| matches!(i, Inline::Picture(_))) {
            continue;
        }
        let shown = plain(t);
        let shown = shown.trim();
        let n: usize = shown.chars().map(|c| if wide(c) { 2 } else { 1 }).sum();
        let is_chapter = chapters > 1 && chapter(shown).is_some();
        let ends = shown.ends_with([',', ';', ':', '、', '。', '：', '」']) || shown.ends_with('.') && shown.split_whitespace().count() > 3;
        if n == 0 || n > 80 || ends || rule(shown) || !shown.chars().any(char::is_alphanumeric) {
            continue;
        }
        let larger = body > 0.0 && p.size > body * 1.12;
        if is_chapter || larger || p.size >= body * 0.98 && all(t, &|s| s.bold) {
            let size = if larger { (p.size * 2.0).round() as u32 * 4 } else { 0 };
            found.push((i, size + (is_chapter && !larger) as u32 * 2 + (all(t, &|s| s.bold) as u32)));
        }
    }
    // What has nothing below it is no heading, and neither is one in a row of many.
    let text = |i: usize| matches!(&pieces[i].block, Some(b) if !matches!(b, Block::Para(t, _) if t.is_empty()) && !matches!(b, Block::Rule | Block::PageBreak));
    let marked: HashSet<usize> = found.iter().map(|f| f.0).collect();
    found.retain(|f| (f.0 + 1..pieces.len()).filter(|i| text(*i)).take(3).any(|i| !marked.contains(&i)));
    let taken: usize = found.iter().map(|f| if let Some(Block::Para(t, _)) = &pieces[f.0].block { plain(t).chars().count() } else { 0 }).sum();
    if found.is_empty() || found.len() * 2 > paras + 1 || taken * 5 > letters {
        return;
    }
    let mut looks: Vec<u32> = found.iter().map(|f| f.1).collect();
    looks.sort_unstable_by(|a, b| b.cmp(a));
    looks.dedup();
    for (i, look) in found {
        let level = looks.iter().position(|l| *l == look).unwrap_or(0).min(3) + 1 + heads;
        if let Some(Block::Para(t, _)) = &mut pieces[i].block {
            pieces[i].block = Some(Block::Heading(level as u8, std::mem::take(t)));
        }
    }
}

/// Stars between two scenes, or a line made of signs.
pub fn rule(s: &str) -> bool {
    let mut signs = s.chars().filter(|c| !c.is_whitespace());
    let Some(first) = signs.next() else { return false };
    let same = signs.clone().all(|c| c == first);
    let n = signs.count() + 1;
    same && n <= 200 && ("*＊⁂◇◆☆★✱∗❖".contains(first) || n > 2 && "-_=~─━―—–•·#".contains(first))
}

// ---- tables ----------------------------------------------------------------------------------

pub fn cell(text: &str, style: Style, align: Align) -> Cell {
    let mut line = Vec::new();
    for (i, l) in text.split('\n').enumerate() {
        if i > 0 {
            line.push(Inline::Break);
        }
        if !l.is_empty() {
            line.push(Inline::Text(l.into(), style));
        }
    }
    Cell { blocks: if text.is_empty() { Vec::new() } else { vec![Block::Para(line, align)] }, across: 1, down: 1 }
}

/// Makes sure that the cells of a table fit together, and fills up short rows.
fn square(t: &mut Table) {
    let rows = t.rows.len();
    t.head = t.head.min(rows);
    // How many more rows each column is covered from above.
    let mut covered: Vec<u16> = Vec::new();
    let mut widths = Vec::new();
    for (y, row) in t.rows.iter_mut().enumerate() {
        let mut x = 0;
        let mut kept = 0;
        for c in row.iter_mut() {
            while covered.get(x).is_some_and(|n| *n > 0) {
                x += 1;
            }
            if x >= MOST_COLUMNS {
                break;
            }
            let free = (0..c.across.max(1) as usize).take_while(|i| covered.get(x + i).is_none_or(|n| *n == 0)).count();
            c.across = free.min(MOST_COLUMNS - x) as u16;
            c.down = (c.down.max(1) as usize).min(rows - y).min(u16::MAX as usize) as u16;
            let end = x + c.across as usize;
            if covered.len() < end {
                covered.resize(end, 0);
            }
            covered[x..end].fill(c.down);
            x = end;
            kept += 1;
        }
        row.truncate(kept);
        // What this row itself takes.
        widths.push(covered.iter().rposition(|n| *n > 0).map_or(0, |i| i + 1));
        covered.iter_mut().for_each(|n| *n = n.saturating_sub(1));
    }
    let most = widths.iter().copied().max().unwrap_or(0);
    if most * rows > MOST_CELLS * 4 {
        return;
    }
    covered = vec![0; most];
    for row in &mut t.rows {
        let mut x = 0;
        for c in row.iter() {
            while covered.get(x).is_some_and(|n| *n > 0) {
                x += 1;
            }
            let end = (x + c.across as usize).min(most);
            covered[x.min(end)..end].fill(c.down);
            x = end;
        }
        for n in &mut covered {
            if *n == 0 {
                row.push(Cell { across: 1, down: 1, ..Default::default() });
                *n = 1;
            }
            *n -= 1;
        }
    }
}

// ---- the end ---------------------------------------------------------------------------------

#[derive(Default)]
struct Tally {
    letters: usize,
    code: usize,
    colors: HashMap<u32, usize>,
    targets: HashSet<String>,
    anchors: HashSet<String>,
}

impl Tally {
    fn blocks(&mut self, b: &[Block]) {
        for b in b {
            match b {
                Block::Heading(_, t) | Block::Para(t, _) => self.line(t),
                Block::Quote(b) => self.blocks(b),
                Block::List(_, v) => v.iter().for_each(|b| self.blocks(b)),
                Block::Table(t) => t.rows.iter().flatten().for_each(|c| self.blocks(&c.blocks)),
                Block::Code(_) | Block::Picture(_) | Block::Rule | Block::PageBreak => {}
            }
        }
    }

    fn line(&mut self, t: &[Inline]) {
        for i in t {
            match i {
                Inline::Text(t, s) => {
                    let n = t.trim().chars().count();
                    self.letters += n;
                    self.code += if s.code { n } else { 0 };
                    if let Some(c) = s.color {
                        *self.colors.entry(c).or_default() += n;
                    }
                }
                Inline::Link(to, t) => {
                    if let Some(a) = to.trim().strip_prefix('#') {
                        self.targets.insert(anchor(a));
                    }
                    self.line(t);
                }
                Inline::Ruby(t, _) => self.line(t),
                Inline::Anchor(a) => {
                    self.anchors.insert(anchor(a));
                }
                Inline::Note(b) => self.blocks(b),
                Inline::Break | Inline::Picture(_) => {}
            }
        }
    }
}

/// A name that every format can use.
fn anchor(s: &str) -> String {
    book::unquote(s.trim()).chars().take(200).map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

struct Clean {
    tally: Tally,
    code: bool,
    /// Empty lines are rare, so each one means something: a pause between two scenes.
    gaps: bool,
    /// Anchors of paragraphs that weren't kept, for the next one.
    loose: Vec<Inline>,
}

/// Dark greys are what others call black, and white can't be seen on paper.
fn telling(c: u32) -> bool {
    let (r, g, b) = (c >> 16 & 255, c >> 8 & 255, c & 255);
    let (low, high) = (r.min(g).min(b), r.max(g).max(b));
    !(high < 0x70 && high - low < 0x18 || low > 0xe0)
}

/// The last step of every reader.
pub fn finish(mut doc: Doc, path: &Path) -> Result<Doc, String> {
    let mut tally = Tally::default();
    tally.blocks(&doc.blocks);
    let half = tally.letters / 2;
    // Empty lines between paragraphs are pauses, unless they are between nearly all of them.
    let (mut pairs, mut gaps, mut text, mut blank) = (0, 0, false, false);
    for b in &doc.blocks {
        match b {
            Block::Para(t, _) if bare(t) => blank = true,
            b => {
                let is = matches!(b, Block::Para(..));
                pairs += (is && text) as usize;
                gaps += (is && text && blank) as usize;
                (text, blank) = (is, false);
            }
        }
    }
    tally.colors.retain(|c, n| telling(*c) && *n <= half);
    let mut clean = Clean { code: tally.code <= half, gaps: gaps == 1 || gaps * 3 <= pairs, tally, loose: Vec::new() };
    doc.blocks = clean.blocks(std::mem::take(&mut doc.blocks), 0, false);
    if doc.blocks.is_empty() && doc.pictures.is_empty() {
        return Err(tr("There is nothing in this file that could be converted.").into());
    }
    fill(&mut doc, path);
    Ok(doc)
}

/// Title and language, if the document itself doesn't say.
fn fill(doc: &mut Doc, path: &Path) {
    let m = &mut doc.meta;
    for s in [&mut m.title, &mut m.author] {
        *s = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
    }
    let low = m.title.to_lowercase();
    if low.starts_with("microsoft ") || low.starts_with("untitled") || ["document", "document1", "powerpoint presentation", "powerpoint-presentation", "powerpoint プレゼンテーション", "presentation", "word document", "normal", "無題", "new page", "home"].contains(&low.as_str()) {
        m.title.clear();
    }
    if ["microsoft office user", "user", "admin", "administrator", "owner", "unknown", "python-docx"].contains(&m.author.to_lowercase().as_str()) {
        m.author.clear();
    }
    if m.title.is_empty() {
        let mut firsts = doc.blocks.iter().enumerate().filter_map(|(i, b)| if let Block::Heading(1, t) = b { Some((i, t)) } else { None });
        if let (Some((0..=2, t)), None) = (firsts.next(), firsts.next()) {
            m.title = plain(t).trim().chars().take(300).collect();
        }
    }
    if m.title.is_empty() {
        m.title = path.file_stem().map(|s| s.to_string_lossy().chars().take(300).collect()).unwrap_or_default();
    }
    let mut sample = String::new();
    gather(&doc.blocks, &mut sample);
    if sample.chars().filter(|c| ('\u{3041}'..='\u{30fe}').contains(c)).count() > 20 {
        m.language = "ja".into();
    }
    if !(2..=35).contains(&m.language.len()) || !m.language.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || m.language.starts_with('x') {
        m.language.clear();
    }
}

fn gather(b: &[Block], out: &mut String) {
    for b in b {
        if out.len() > 12_000 {
            return;
        }
        match b {
            Block::Heading(_, t) | Block::Para(t, _) => *out += &plain(t),
            Block::Quote(b) => gather(b, out),
            Block::List(_, v) => v.iter().for_each(|b| gather(b, out)),
            Block::Table(t) => t.rows.iter().take(50).flatten().for_each(|c| gather(&c.blocks, out)),
            _ => {}
        }
    }
}

/// Nothing but spaces and breaks.
fn bare(t: &[Inline]) -> bool {
    t.iter().all(|i| matches!(i, Inline::Break) || matches!(i, Inline::Text(t, _) if t.trim().is_empty()))
}

/// Rows with no cells of their own lie under cells from above, which get shorter.
fn without_empty(t: &mut Table) {
    let mut open: Vec<(usize, usize, usize)> = Vec::new();
    for i in 0..t.rows.len() {
        open.retain(|o| o.2 > i);
        if t.rows[i].is_empty() {
            open.iter().for_each(|o| t.rows[o.0][o.1].down -= 1);
            t.head -= (t.head > i) as usize;
        }
        open.extend(t.rows[i].iter().enumerate().filter(|c| c.1.down > 1).map(|(x, c)| (i, x, i + c.down as usize)));
    }
    t.rows.retain(|r| !r.is_empty());
}

impl Clean {
    fn blocks(&mut self, blocks: Vec<Block>, deep: usize, inner: bool) -> Vec<Block> {
        let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
        // Empty lines since the last thing, and whether that was code.
        let (mut blank, mut code) = (0, false);
        for b in blocks {
            let from = out.len();
            let was = std::mem::take(&mut code);
            match b {
                Block::Para(t, _) if bare(&t) => {
                    blank += 1;
                    code = was;
                    continue;
                }
                Block::Para(t, align) => {
                    let t = self.line(t, false, false);
                    if self.code && align == Align::Start && !plain(&t).trim().is_empty() && all(&t, &|s| s.code) && !t.iter().any(|i| matches!(i, Inline::Link(..) | Inline::Note(_))) {
                        let mut s = String::new();
                        t.iter().for_each(|i| match i {
                            Inline::Break => s.push('\n'),
                            i => s += &plain(std::slice::from_ref(i)),
                        });
                        if let (true, Some(Block::Code(c))) = (was, out.last_mut()) {
                            *c += &"\n".repeat(blank.min(3) + 1);
                            *c += &s;
                        } else {
                            out.push(Block::Code(s));
                        }
                        code = true;
                        blank = 0;
                        continue;
                    }
                    self.para(t, align, deep == 0, &mut out);
                }
                Block::Heading(level, t) => {
                    let mut t = trim(self.line(t, false, true));
                    let bold = all(&t, &|s| s.bold);
                    let (under, color) = (all(&t, &|s| s.under), all(&t, &|s| s.color.is_some()));
                    if plain(&t).trim().is_empty() {
                        self.para(t, Align::Start, deep == 0, &mut out);
                    } else if inner {
                        each(&mut t, &mut |s| s.bold = true);
                        self.para(t, Align::Start, deep == 0, &mut out);
                    } else {
                        each(&mut t, &mut |s| {
                            s.bold &= !bold;
                            s.under &= !under;
                            s.color = s.color.filter(|_| !color);
                        });
                        t.splice(0..0, self.loose.drain(..));
                        out.push(Block::Heading(level.clamp(1, 6), t));
                    }
                }
                Block::Code(c) => {
                    let c = c.replace("\r\n", "\n").replace('\t', "    ");
                    let lines: Vec<&str> = c.split('\n').map(str::trim_end).collect();
                    let a = lines.iter().position(|l| !l.is_empty());
                    if let (Some(a), Some(z)) = (a, lines.iter().rposition(|l| !l.is_empty())) {
                        out.push(Block::Code(lines[a..=z].join("\n").chars().filter(|c| *c == '\n' || shown(*c)).collect()));
                    }
                }
                Block::Quote(b) => {
                    let mut b = self.blocks(b, deep + 1, true);
                    match out.last_mut() {
                        _ if deep >= DEEPEST => out.append(&mut b),
                        Some(Block::Quote(old)) if blank == 0 => old.append(&mut b),
                        _ if b.is_empty() => {}
                        _ => out.push(Block::Quote(b)),
                    }
                }
                Block::List(start, items) => {
                    let mut v: Vec<Vec<Block>> = items.into_iter().map(|b| self.blocks(b, deep + 1, true)).collect();
                    if start.is_none() {
                        v.retain(|b| !b.is_empty());
                    }
                    if deep >= DEEPEST {
                        out.extend(v.into_iter().flatten());
                    } else if v.iter().any(|b| !b.is_empty()) {
                        out.push(Block::List(start, v));
                    }
                }
                Block::Table(mut t) => {
                    for c in t.rows.iter_mut().flatten() {
                        c.blocks = self.blocks(std::mem::take(&mut c.blocks), deep + 1, true);
                    }
                    let full = |c: &Cell| !c.blocks.is_empty();
                    let used = t.rows.iter().flatten().filter(|c| full(c)).count();
                    // One cell is a frame around text, and no table.
                    if deep >= DEEPEST || used < 2 && t.rows.iter().flatten().count() < 3 {
                        out.extend(t.rows.into_iter().flatten().flat_map(|c| c.blocks));
                    } else if used > 0 {
                        while t.rows.last().is_some_and(|r| !r.iter().any(full)) && !t.rows.iter().flatten().any(|c| c.down > 1) {
                            t.rows.pop();
                        }
                        without_empty(&mut t);
                        square(&mut t);
                        // A first row all in bold is a head, whether the table says so or not.
                        let bold = |c: &Cell| c.blocks.iter().all(|b| matches!(b, Block::Para(t, _) if all(t, &|s| s.bold)));
                        if t.head == 0 && t.rows.len() > 1 && t.rows[0].len() > 1 && t.rows[0].iter().all(|c| bold(c) && c.down == 1) && t.rows[0].iter().filter(|c| full(c)).count() * 2 > t.rows[0].len() && !t.rows[1].iter().all(bold) {
                            t.head = 1;
                        }
                        // Heads are bold anyway.
                        let head = t.head;
                        if t.rows[..head].iter().flatten().all(bold) {
                            for b in t.rows[..head].iter_mut().flatten().flat_map(|c| &mut c.blocks) {
                                if let Block::Para(t, _) = b {
                                    each(t, &mut |s| s.bold = false);
                                }
                            }
                        }
                        out.push(Block::Table(t));
                    }
                }
                Block::Picture(p) => out.push(Block::Picture(p)),
                Block::Rule => {
                    if !matches!(out.last(), None | Some(Block::Rule | Block::PageBreak)) {
                        out.push(Block::Rule);
                    }
                }
                Block::PageBreak => {
                    while matches!(out.last(), Some(Block::Rule)) {
                        out.pop();
                    }
                    if deep == 0 && !matches!(out.last(), None | Some(Block::PageBreak)) {
                        out.push(Block::PageBreak);
                    }
                }
            }
            if out.len() > from {
                let gap = deep == 0 && self.gaps && blank > 0 && from > 0 && matches!((&out[from - 1], &out[from]), (Block::Para(..), Block::Para(..)));
                if gap {
                    out.insert(from, Block::Para(Vec::new(), Align::Start));
                }
                blank = 0;
            }
        }
        while matches!(out.last(), Some(Block::Rule | Block::PageBreak)) {
            out.pop();
        }
        if deep == 0 && !self.loose.is_empty() {
            if let Some(Block::Para(t, _)) = out.last_mut() {
                t.append(&mut self.loose);
            }
        }
        out
    }

    /// A cleaned line, as one paragraph or several.
    fn para(&mut self, t: Vec<Inline>, align: Align, top: bool, out: &mut Vec<Block>) {
        let mut parts: Vec<Vec<Inline>> = vec![Vec::new()];
        let mut it = t.into_iter().peekable();
        while let Some(i) = it.next() {
            let space = |i: &Inline| matches!(i, Inline::Text(t, _) if t.trim().is_empty());
            if i == Inline::Break {
                // Two in a row are the end of a paragraph to people.
                let mut held = Vec::new();
                while let Some(s) = it.next_if(space) {
                    held.push(s);
                }
                if it.peek() == Some(&Inline::Break) {
                    while it.next_if(|i| *i == Inline::Break || space(i)).is_some() {}
                    parts.push(Vec::new());
                    continue;
                }
                let last = parts.last_mut().unwrap();
                last.push(Inline::Break);
                last.append(&mut held);
                continue;
            }
            parts.last_mut().unwrap().push(i);
        }
        for t in parts {
            let mut t = trim(t);
            if plain(&t).trim().is_empty() && !t.iter().any(|i| matches!(i, Inline::Note(_))) {
                // Pictures alone, or nothing.
                let mut pics = Vec::new();
                pictures(t, &mut pics, &mut self.loose);
                out.extend(pics.into_iter().map(Block::Picture));
                continue;
            }
            if top && rule(&plain(&t)) && t.iter().all(|i| matches!(i, Inline::Text(..) | Inline::Break)) {
                if !matches!(out.last(), None | Some(Block::Rule | Block::PageBreak)) {
                    out.push(Block::Rule);
                }
                continue;
            }
            t.splice(0..0, self.loose.drain(..));
            out.push(Block::Para(t, align));
        }
    }

    fn line(&mut self, t: Vec<Inline>, in_link: bool, heading: bool) -> Vec<Inline> {
        let mut out: Vec<Inline> = Vec::with_capacity(t.len());
        for i in t {
            match i {
                Inline::Text(t, mut s) => {
                    s.code &= self.code;
                    s.color = s.color.filter(|c| !in_link && self.tally.colors.contains_key(c));
                    s.under &= !in_link;
                    let mut t: String = t.chars().filter(|c| shown(*c)).map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c }).collect();
                    if t.contains('\t') {
                        // A gap is what a tab mostly is for.
                        t = t.replace('\t', if s.code { "    " } else { "\u{2003}" });
                        while !s.code && t.contains("\u{2003}\u{2003}") {
                            t = t.replace("\u{2003}\u{2003}", "\u{2003}");
                        }
                    }
                    if t.trim().is_empty() {
                        s = Style::default();
                    }
                    join(&mut out, Inline::Text(t, s));
                }
                Inline::Link(to, t) => {
                    let mut t = self.line(t, true, heading);
                    match self.target(&to).filter(|_| !in_link && !(plain(&t).trim().is_empty() && !t.iter().any(|i| matches!(i, Inline::Picture(_))))) {
                        Some(to) => out.push(Inline::Link(to, t)),
                        None => t.drain(..).for_each(|i| join(&mut out, i)),
                    }
                }
                Inline::Anchor(a) => {
                    let a = anchor(&a);
                    // The first one counts.
                    if self.tally.targets.remove(&a) {
                        out.push(Inline::Anchor(a));
                    }
                }
                Inline::Ruby(t, r) => {
                    let mut t = self.line(t, true, heading);
                    let r: String = r.trim().chars().filter(|c| shown(*c) && !c.is_control()).collect();
                    if plain(&t).trim().is_empty() {
                        continue;
                    }
                    match r.is_empty() {
                        true => out.append(&mut t),
                        false => out.push(Inline::Ruby(t, r)),
                    }
                }
                Inline::Note(b) => {
                    let mut b = b;
                    b.iter_mut().for_each(unnote);
                    let b = self.blocks(b, DEEPEST - 3, true);
                    if !b.is_empty() {
                        out.push(Inline::Note(b));
                    }
                }
                Inline::Break if heading && matches!(out.last(), None | Some(Inline::Break)) => {}
                i => out.push(i),
            }
        }
        out
    }

    /// Where a link may lead: the web, mail, or a place that is really there.
    fn target(&self, to: &str) -> Option<String> {
        let to: String = to.trim().chars().filter(|c| !c.is_control()).collect();
        if let Some(a) = to.strip_prefix('#') {
            let a = anchor(a);
            return self.tally.anchors.contains(&a).then(|| format!("#{a}"));
        }
        let low = to.to_lowercase();
        if low.starts_with("www.") {
            return Some(format!("http://{to}"));
        }
        ["http://", "https://", "mailto:", "tel:", "ftp://"].iter().any(|s| low.starts_with(s) && to.len() > s.len()).then(|| to.replace(' ', "%20"))
    }
}

/// Text goes on with the text before it, if that looks the same.
fn join(out: &mut Vec<Inline>, i: Inline) {
    match (i, out.last_mut()) {
        (Inline::Text(t, _), _) if t.is_empty() => {}
        (Inline::Text(t, s), Some(Inline::Text(old, o))) if *o == s => *old += &t,
        (i, _) => out.push(i),
    }
}

/// Not the signs that only a word processor understands.
fn shown(c: char) -> bool {
    !matches!(c, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\x7f'..='\u{9f}' | '\u{ad}' | '\u{feff}' | '\u{fff9}'..='\u{fffc}' | '\u{fffe}' | '\u{ffff}' | '\u{e000}'..='\u{f8ff}')
}

/// A footnote in a footnote isn't possible.
fn unnote(b: &mut Block) {
    match b {
        Block::Para(t, _) | Block::Heading(_, t) => t.retain(|i| !matches!(i, Inline::Note(_))),
        Block::Quote(b) => b.iter_mut().for_each(unnote),
        Block::List(_, v) => v.iter_mut().flatten().for_each(unnote),
        Block::Table(t) => t.rows.iter_mut().flatten().flat_map(|c| &mut c.blocks).for_each(unnote),
        _ => {}
    }
}

fn each(t: &mut [Inline], f: &mut dyn FnMut(&mut Style)) {
    for i in t {
        match i {
            Inline::Text(_, s) => f(s),
            Inline::Link(_, t) | Inline::Ruby(t, _) => each(t, f),
            _ => {}
        }
    }
}

fn pictures(t: Vec<Inline>, out: &mut Vec<Shown>, loose: &mut Vec<Inline>) {
    for i in t {
        match i {
            Inline::Picture(p) => out.push(p),
            Inline::Link(_, t) => pictures(t, out, loose),
            a @ Inline::Anchor(_) => loose.push(a),
            _ => {}
        }
    }
}

/// Without white space at either end.
pub fn trim(mut t: Vec<Inline>) -> Vec<Inline> {
    let gone = |i: &Inline| *i == Inline::Break || matches!(i, Inline::Text(t, _) if t.trim().is_empty());
    let is_anchor = |i: &Inline| matches!(i, Inline::Anchor(_));
    while let Some(i) = t.iter().position(|i| !is_anchor(i)).filter(|i| gone(&t[*i])) {
        t.remove(i);
    }
    while let Some(i) = t.iter().rposition(|i| !is_anchor(i)).filter(|i| gone(&t[*i])) {
        t.remove(i);
    }
    if let Some(Inline::Text(s, _)) = t.iter_mut().find(|i| !is_anchor(i)) {
        *s = s.trim_start().into();
    }
    if let Some(Inline::Text(s, _)) = t.iter_mut().rfind(|i| !is_anchor(i)) {
        s.truncate(s.trim_end().len());
    }
    t
}

// ---- pictures --------------------------------------------------------------------------------

/// Keeps a picture if it is of a kind that the model knows or can be made one.
pub fn picture(doc: &mut Doc, bytes: &[u8]) -> Option<usize> {
    let made;
    let (bytes, mime) = match mime(bytes) {
        Some(m) => (bytes, m),
        None => {
            made = inside(bytes)?;
            (made.as_slice(), mime(&made)?)
        }
    };
    if doc.pictures.iter().map(|p| p.bytes.len()).sum::<usize>() + bytes.len() > MOST_PICTURES || doc.pictures.len() > 20_000 {
        return None;
    }
    Some(doc.picture(bytes, mime))
}

fn mime(b: &[u8]) -> Option<&'static str> {
    Some(match b {
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [b'B', b'M', ..] if b.len() > 54 && b[14] < 125 && b[15..18] == [0; 3] => "image/bmp",
        _ => {
            let head = String::from_utf8_lossy(&b[..b.len().min(2000)]).to_lowercase();
            let s = head.trim_start_matches('\u{feff}').trim_start();
            if !(s.starts_with("<svg") || s.starts_with("<?xml") && s.contains("<svg") || s.starts_with("<!--") && s.contains("<svg")) {
                return None;
            }
            // Drawings only, no programs.
            let all = String::from_utf8_lossy(b).to_lowercase();
            if ["<script", "javascript:", "<foreignobject", "<!entity", "<iframe", "@import"].iter().any(|bad| all.contains(bad)) {
                return None;
            }
            "image/svg+xml"
        }
    })
}

fn n16(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize)
}
fn n32(b: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?) as usize)
}

/// The photo in a Windows metafile that is nothing but a photo, as old programs paste them.
fn inside(b: &[u8]) -> Option<Vec<u8>> {
    let big;
    let b = if b.starts_with(&[0x1f, 0x8b, 8]) {
        let mut at = 10;
        if b.get(3)? & 8 != 0 {
            at += b[10..].iter().position(|c| *c == 0)? + 1;
        }
        big = miniz_oxide::inflate::decompress_to_vec_with_limit(b.get(at..)?, 64 << 20).ok()?;
        &big[..]
    } else {
        b
    };
    let mut best: &[u8] = &[];
    if b.get(40..44) == Some(b" EMF") {
        if let Some(a) = b.windows(8).position(|w| w == b"\x89PNG\r\n\x1a\n") {
            if let Some(z) = b[a..].windows(4).position(|w| w == b"IEND") {
                return Some(b.get(a..a + z + 8)?.to_vec());
            }
        }
        let mut i = 0;
        while let (Some(kind), Some(len)) = (n32(b, i), n32(b, i + 4).filter(|l| *l >= 8)) {
            let r = b.get(i..i.checked_add(len)?)?;
            let at = match kind {
                81 => 48,
                76 | 77 | 114 => 84,
                _ => 0,
            };
            if at > 0 {
                if let (Some(head), Some(bits), Some(n)) = (n32(r, at), n32(r, at + 8), n32(r, at + 12)) {
                    // Head and dots lie next to each other in every file that counts.
                    let d = r.get(head..bits.saturating_add(n)).unwrap_or(&[]);
                    best = if d.len() > best.len() { d } else { best };
                }
            }
            i += len;
        }
    } else {
        let mut i = if b.starts_with(&[0xd7, 0xcd, 0xc6, 0x9a]) { 22 } else { 0 };
        if !matches!(n16(b, i)?, 1 | 2) || n16(b, i + 2)? != 9 {
            return None;
        }
        i += 18;
        while let (Some(words), Some(kind)) = (n32(b, i).filter(|w| *w > 2), n16(b, i + 4)) {
            let r = b.get(i..i.checked_add(words.checked_mul(2)?)?)?;
            let at = match kind {
                0x0f43 => 28,
                0x0b41 => 26,
                0x0940 => 22,
                _ => 0,
            };
            if at > 0 && r.len() > at + 40 && r.len() - at > best.len() {
                best = &r[at..];
            }
            i += r.len();
        }
    }
    if best.len() * 2 < b.len() { None } else { bmp(best) }
}

/// Puts the head of a BMP file before a bitmap that has none.
pub fn bmp(d: &[u8]) -> Option<Vec<u8>> {
    let head = n32(d, 0)?;
    if !(40..=124).contains(&head) {
        return None;
    }
    let (bits, packed, mut colors) = (n16(d, 14)?, n32(d, 16)?, n32(d, 32)?);
    if colors == 0 && bits <= 8 {
        colors = 1 << bits;
    }
    let at = 14 + head + if packed == 3 && head == 40 { 12 } else { 0 } + colors.min(256) * 4;
    if at > d.len() + 14 {
        return None;
    }
    let mut out = b"BM".to_vec();
    out.extend((d.len() as u32 + 14).to_le_bytes());
    out.extend([0; 4]);
    out.extend((at as u32).to_le_bytes());
    out.extend(d);
    Some(out)
}

// ---- formulas --------------------------------------------------------------------------------

/// A formula as plain text, from Word's kind of markup or the web's.
pub fn math(e: &El, s: Style, out: &mut Vec<Inline>) {
    use crate::books::xml::Node;
    let kids: Vec<&El> = e.els().filter(|k| !k.name.ends_with("Pr")).collect();
    let put = |out: &mut Vec<Inline>, t: &str| out.push(Inline::Text(t.into(), s));
    let named = |n: &str| e.child(n);
    let word = |n: usize, name: &str| named(name).or_else(|| if e.name.starts_with('m') { kids.get(n).copied() } else { None });
    let high = Style { raised: true, lowered: false, ..s };
    let low = Style { lowered: true, raised: false, ..s };
    let value = |pr: &str, name: &str| e.child(pr).and_then(|p| p.child(name)).map(|c| c.attr("val").unwrap_or("").to_string());
    // In brackets, unless it is one thing.
    let part = |x: Option<&El>, out: &mut Vec<Inline>| {
        let mut t = Vec::new();
        if let Some(x) = x {
            math(x, s, &mut t);
        }
        let one = plain(&t).chars().all(char::is_alphanumeric);
        if !one {
            put(out, "(");
        }
        out.append(&mut t);
        if !one {
            put(out, ")");
        }
    };
    let go = |x: Option<&El>, s: Style, out: &mut Vec<Inline>| {
        if let Some(x) = x {
            math(x, s, out);
        }
    };
    match e.name.as_str() {
        "t" | "mi" | "mn" | "mtext" | "ms" => {
            let t: String = e.kids.iter().map(|k| if let Node::Text(t) = k { t.as_str() } else { "" }).collect();
            put(out, if e.name == "t" { &t } else { t.trim() });
        }
        "mo" => {
            let t = e.text();
            let gap = ["=", "+", "−", "-", "<", ">", "≤", "≥", "±", "→", "≈", "≠", "∈", "⇒"].contains(&t.as_str()) && !s.raised && !s.lowered && !out.is_empty();
            // Signs that mean "times" or "of" and have no look.
            let t = t.replace(['\u{2061}', '\u{2062}', '\u{2063}', '\u{2064}'], "");
            put(out, &if gap { format!(" {t} ") } else { t });
        }
        "f" | "mfrac" => {
            part(word(0, "num"), out);
            put(out, "/");
            part(word(1, "den"), out);
        }
        "sSup" | "msup" => {
            go(word(0, "e"), s, out);
            go(word(1, "sup"), high, out);
        }
        "sSub" | "msub" | "munder" | "limLow" => {
            go(word(0, "e"), s, out);
            go(word(1, if e.name == "limLow" { "lim" } else { "sub" }), low, out);
        }
        "sSubSup" | "msubsup" | "munderover" => {
            go(word(0, "e"), s, out);
            go(word(1, "sub"), low, out);
            go(word(2, "sup"), high, out);
        }
        "mroot" => {
            go(kids.get(1).copied(), high, out);
            put(out, "√");
            part(kids.first().copied(), out);
        }
        "rad" | "msqrt" => {
            go(named("deg"), high, out);
            put(out, "√(");
            match named("e") {
                Some(x) => math(x, s, out),
                None => kids.iter().for_each(|k| math(k, s, out)),
            }
            put(out, ")");
        }
        "nary" => {
            put(out, &value("naryPr", "chr").unwrap_or("∫".into()));
            go(named("sub"), low, out);
            go(named("sup"), high, out);
            put(out, " ");
            go(named("e"), s, out);
        }
        "d" | "mfenced" => {
            let get = |n: &str, web: &str, usual: &str| value("dPr", n).or_else(|| e.attr(web).map(String::from)).unwrap_or(usual.into());
            put(out, &get("begChr", "open", "("));
            for (i, k) in kids.iter().enumerate() {
                if i > 0 {
                    put(out, if e.name == "d" { "|" } else { ", " });
                }
                math(k, s, out);
            }
            put(out, &get("endChr", "close", ")"));
        }
        "func" => {
            go(named("fName"), s, out);
            put(out, " ");
            go(named("e"), s, out);
        }
        "m" | "mtable" | "eqArr" => {
            let rows = e.name != "eqArr";
            if rows {
                put(out, "[");
            }
            for (i, r) in kids.iter().enumerate() {
                if i > 0 {
                    put(out, "; ");
                }
                for (i, c) in r.els().enumerate() {
                    if i > 0 && rows {
                        put(out, " ");
                    }
                    math(c, s, out);
                }
            }
            if rows {
                put(out, "]");
            }
        }
        "annotation" | "annotation-xml" | "mspace" | "mphantom" | "ctrlPr" => {}
        _ => kids.iter().for_each(|k| math(k, s, out)),
    }
}

/// Furigana the way Word writes it in a field: EQ \* jc2 \* "Font:MS Mincho" \* hps10 \o\ad(\s\up 9(かんじ),漢字)
pub fn eq_ruby(code: &str) -> Option<(String, String)> {
    let code = code.trim();
    if !code.get(..2)?.eq_ignore_ascii_case("eq") {
        return None;
    }
    let (_, r) = code.split_once("\\up")?;
    let (_, r) = r.split_once('(')?;
    let (ruby, r) = r.split_once(')')?;
    let base = r.trim_start_matches([',', ';', ' ']).trim_end();
    let base = base.strip_suffix(')').unwrap_or(base);
    (!base.is_empty() && !ruby.is_empty() && !base.contains('\\')).then(|| (base.into(), ruby.into()))
}

/// What a field links to: HYPERLINK "address" \l "place", or REF place \h.
pub fn field_link(code: &str) -> Option<String> {
    let mut words = Vec::new();
    let mut rest = code.trim();
    while !rest.is_empty() && words.len() < 20 {
        let (w, r) = match rest.strip_prefix('"') {
            Some(r) => r.split_once('"').unwrap_or((r, "")),
            None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
        };
        words.push((w, rest.starts_with('"')));
        rest = r.trim_start();
    }
    let has = |s: &str| words.iter().position(|w| w.0.eq_ignore_ascii_case(s));
    let to = match words.first()?.0.to_uppercase().as_str() {
        "HYPERLINK" => {
            let place = has("\\l").and_then(|i| words.get(i + 1)).map(|w| w.0);
            let to = words.get(1).filter(|w| w.1 || !w.0.starts_with('\\')).map(|w| w.0).filter(|w| !w.is_empty());
            match (to, place) {
                (Some(t), Some(p)) => Some(format!("{t}#{p}")),
                (Some(t), None) => Some(t.into()),
                (None, p) => p.map(|p| format!("#{p}")),
            }
        }
        "REF" if has("\\h").is_some() => words.get(1).map(|w| format!("#{}", w.0)),
        _ => None,
    };
    to.filter(|t| t.len() <= LONGEST_LINK)
}

/// Letters of Windows' picture fonts. Those without a twin elsewhere are left out.
pub fn symbol(font: &str, code: u32) -> Option<char> {
    let code = code & 0xff;
    let f = font.to_lowercase();
    if f.contains("wingdings") || f.contains("webdings") {
        let known = [
            (0x4a, '☺'), (0x4b, '😐'), (0x4c, '☹'), (0x6c, '●'), (0x6d, '❍'), (0x6e, '■'), (0x6f, '□'), (0x71, '❑'), (0x73, '◆'), (0x74, '◆'), (0x75, '◆'), (0x76, '❖'), (0x77, '◆'), (0x9f, '•'), (0xa7, '▪'), (0xa8, '☐'), (0xab, '★'),
            (0xd8, '➢'), (0xdf, '←'), (0xe0, '→'), (0xe1, '↑'), (0xe2, '↓'), (0xe7, '←'), (0xe8, '→'), (0xf0, '⇨'), (0xfb, '✗'), (0xfc, '✓'), (0xfd, '☒'), (0xfe, '☑'), (0x22, '✂'), (0x28, '☎'), (0x2a, '✉'), (0x46, '☞'), (0xb7, '•'),
        ];
        return known.iter().find(|k| k.0 == code && (f.trim() == "wingdings" || k.0 == 0xb7)).map(|k| k.1);
    }
    if !f.contains("symbol") {
        return char::from_u32(code).filter(|c| !c.is_control());
    }
    const LOW: &str = " !∀#∃%&∋()∗+,−./0123456789:;<=>?≅ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟΠΘΡΣΤΥςΩΞΨΖ[∴]⊥_‾αβχδεφγηιϕκλμνοπθρστυϖωξψζ{|}∼";
    const HIGH: &str = "€ϒ′≤⁄∞ƒ♣♦♥♠↔←↑→↓°±″≥×∝∂•÷≠≡≈…⏐─↵ℵℑℜ℘⊗⊕∅∩∪⊃⊇⊄⊂⊆∈∉∠∇®©™∏√⋅¬∧∨⇔⇐⇑⇒⇓◊〈®©™∑⎛⎜⎝⎡⎢⎣⎧⎨⎩⎪ 〉∫⌠⎮⌡⎞⎟⎠⎤⎥⎦⎫⎬⎭";
    match code {
        0x20..=0x7e => LOW.chars().nth(code as usize - 0x20),
        0xa0..=0xfe => HIGH.chars().nth(code as usize - 0xa0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn para(t: &str) -> Block {
        Block::Para(vec![Inline::Text(t.into(), Style::default())], Align::Start)
    }

    #[test]
    fn lists() {
        let p = |mark, level, t| Piece { block: Some(para(t)), mark, level, ..Default::default() };
        let b = build(vec![p(Mark::Number(1), 0, "a"), p(Mark::Dot, 1, "b"), p(Mark::None, 1, "c"), p(Mark::Number(2), 0, "d"), p(Mark::None, 0, "e"), p(Mark::Number(3), 0, "f"), p(Mark::Label("a)".into()), 1, "g")], false);
        let Block::List(Some(1), items) = &b[0] else { panic!("{b:?}") };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], [para("a"), Block::List(None, vec![vec![para("b")]]), para("c")]);
        assert_eq!(b[1], para("e"));
        let Block::List(Some(3), items) = &b[2] else { panic!("{b:?}") };
        assert_eq!(items[0].len(), 2);
        assert_eq!(Mark::from_shown("(12)"), Mark::Number(12));
        assert_eq!(Mark::from_shown("iv."), Mark::Label("iv.".into()));
        assert_eq!(Mark::from_shown("•"), Mark::Dot);
    }

    #[test]
    fn chapters() {
        for yes in ["Chapter 1", "CHAPTER XII. The Sea", "Prologue", "第三章　海", "第12話", "Part One", "Chapter Twenty-One"] {
            assert!(chapter(yes).is_some(), "{yes}");
        }
        for no in ["Part of it was gone.", "Chapter and verse", "第一に、", "Introduction to the sea", "book", "Book the flight now."] {
            assert!(chapter(no).is_none(), "{no}");
        }
        assert!(rule("* * *") && rule("＊") && rule("---") && rule("◇◇◇") && !rule("……") && !rule("--") && !rule("a"));
    }

    #[test]
    fn tables_fit() {
        let c = |across, down| Cell { across, down, blocks: vec![para("x")] };
        let mut t = Table { head: 9, rows: vec![vec![c(1, 500), c(3, 1)], vec![c(60000, 1)], vec![c(0, 0)]] };
        square(&mut t);
        assert_eq!(t.head, 3);
        assert_eq!((t.rows[0][0].down, t.rows[1][0].across as usize), (3, MOST_COLUMNS - 1));
        let wide: Vec<u32> = t.rows.iter().map(|r| r.iter().map(|c| c.across as u32).sum()).collect();
        assert_eq!(wide, [MOST_COLUMNS as u32, MOST_COLUMNS as u32 - 1, MOST_COLUMNS as u32 - 1]);
    }

    #[test]
    fn fields() {
        assert_eq!(eq_ruby("EQ \\* jc2 \\* \"Font:MS Mincho\" \\* hps10 \\o\\ad(\\s\\up 9(かんじ),漢字)"), Some(("漢字".into(), "かんじ".into())));
        assert_eq!(eq_ruby("EQ \\f(1,2)"), None);
        assert_eq!(field_link(" HYPERLINK \"https://a.b/c d\" \\o \"tip\" "), Some("https://a.b/c d".into()));
        assert_eq!(field_link("HYPERLINK \\l \"_Toc1\""), Some("#_Toc1".into()));
        assert_eq!(field_link("PAGE"), None);
        assert_eq!(field_link(&format!("HYPERLINK \"https://a.b/{}\"", "x".repeat(LONGEST_LINK))), None);
        assert_eq!((symbol("Symbol", 0xf061), symbol("Symbol", 0xb7), symbol("Wingdings", 0xfc), symbol("Symbol", 0xae), symbol("Symbol", 0xfe)), (Some('α'), Some('•'), Some('✓'), Some('→'), Some('⎭')));
    }

    #[test]
    fn pictures_in_metafiles() {
        let mut dib = Vec::new();
        for n in [40u32, 2, 2, 1 | 24 << 16, 0, 16, 0, 0, 0, 0] {
            dib.extend(n.to_le_bytes());
        }
        dib.extend([7; 1600]);
        let mut wmf = vec![1, 0, 9, 0];
        wmf.extend([0; 14]);
        wmf.extend(((28 + dib.len()) as u32 / 2).to_le_bytes());
        wmf.extend(0x0f43u16.to_le_bytes());
        wmf.extend([0; 22]);
        wmf.extend(&dib);
        let mut doc = Doc::default();
        assert_eq!(picture(&mut doc, &wmf), Some(0));
        assert_eq!((doc.pictures[0].mime, doc.pictures[0].bytes[10]), ("image/bmp", 54));
        assert_eq!(picture(&mut doc, b"<svg xmlns='x'><script>1</script></svg>"), None);
        for bad in [&b""[..], b"BM", b"\x1f\x8b\x08", b"\xd7\xcd\xc6\x9a"] {
            assert_eq!(picture(&mut doc, bad), None);
        }
        for n in 0..wmf.len().min(80) {
            picture(&mut doc, &wmf[..n]);
        }
    }
}
