//! RTF, from Word, WordPad, LibreOffice, TextEdit and whatever else writes it.

use crate::words::tr;
use std::{collections::HashMap, rc::Rc};

use encoding_rs::*;

use super::parts::{self, DAMAGED, Line, MOST_CELLS, MOST_COLUMNS, Mark, Piece, build, eq_ruby, field_link, mono, symbol};
use crate::convert::doc::*;

const MOST_GROUPS: usize = 10_000;

/// Where text goes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum To {
    Text,
    Nowhere,
    Fonts,
    Colors,
    Styles,
    Title,
    Author,
    Picture,
    Field,
    Bookmark,
    /// What describes a drawing.
    Drawing,
    /// What is shown before a paragraph of a list.
    Mark,
}

#[derive(Clone)]
struct State {
    to: To,
    style: Style,
    /// Which font, and the one for letters of two bytes.
    font: i32,
    far: Option<i32>,
    size: f32,
    hidden: bool,
    upper: bool,
    skip: usize,
    link: Option<Rc<str>>,
    /// Ends with the group: 'n' a footnote, 'b' a text box, 'f' a field, 'p' a picture.
    ends: Option<char>,
    /// In \upr, where everything is there twice: where the second one goes.
    twice: Option<To>,
}

#[derive(Clone, Default)]
struct Para {
    align: Align,
    head: Option<u8>,
    style: i32,
    table: bool,
    deep: usize,
    list: Option<i32>,
    level: u8,
    page: bool,
    /// How far it is set in.
    left: i32,
    /// The line above or below it that is being described, and whether there is one.
    edge: bool,
    ruled: bool,
}

#[derive(Clone, Default)]
struct Slot {
    right: i32,
    across: bool,
    from_above: bool,
}

#[derive(Default)]
struct Grid {
    rows: Vec<(Vec<Vec<Block>>, Vec<Slot>, bool)>,
    /// The row being read.
    row: Vec<Vec<Block>>,
    cell: Vec<Piece>,
}

/// The document, or a footnote or text box in it.
#[derive(Default)]
struct Flow {
    out: Vec<Piece>,
    line: Line,
    para: Para,
    mark: String,
    tables: Vec<Grid>,
    /// Text boxes wait for the end of the paragraph they hang on.
    after: Vec<Block>,
}

#[derive(Default)]
struct Shape {
    data: Vec<u8>,
    half: Option<u8>,
    width: f32,
    scale: f32,
    bitmap: bool,
}

#[derive(Clone, Default)]
struct Named {
    head: Option<u8>,
    toc: bool,
    quote: bool,
}

struct Rtf {
    doc: Doc,
    st: State,
    stack: Vec<State>,
    flows: Vec<Flow>,
    /// Bytes and letters that wait to be decoded together.
    raw: Vec<u8>,
    page: &'static Encoding,
    fonts: HashMap<i32, (Option<i32>, String)>,
    colors: Vec<Option<u32>>,
    rgb: [u32; 3],
    given: bool,
    styles: HashMap<i32, Named>,
    /// The style or font being described.
    current: i32,
    current_head: Option<u8>,
    words: String,
    fields: Vec<String>,
    /// The contents ended in this paragraph.
    contents: bool,
    shape: Shape,
    slots: Vec<Slot>,
    slot: Slot,
    header: bool,
    /// Left and right edge of a drawing.
    edges: [i32; 2],
    cells: usize,
    /// The old alphabets of DOS, which nobody else has.
    dos: Option<&'static str>,
    high: Option<u32>,
}

const DOS_437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
const DOS_850: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}";

pub fn encoding(page: i32) -> &'static Encoding {
    match page {
        874 => WINDOWS_874,
        932 => SHIFT_JIS,
        936 => GBK,
        949 | 1361 => EUC_KR,
        950 => BIG5,
        866 => IBM866,
        1250 => WINDOWS_1250,
        1251 => WINDOWS_1251,
        1253 => WINDOWS_1253,
        1254 => WINDOWS_1254,
        1255 => WINDOWS_1255,
        1256 => WINDOWS_1256,
        1257 => WINDOWS_1257,
        1258 => WINDOWS_1258,
        10000 => MACINTOSH,
        10007 => X_MAC_CYRILLIC,
        65001 => UTF_8,
        _ => WINDOWS_1252,
    }
}

fn charset(n: i32) -> Option<&'static Encoding> {
    Some(encoding(match n {
        0 => 1252,
        77 => 10000,
        128 => 932,
        129 | 130 => 949,
        134 => 936,
        136 => 950,
        161 => 1253,
        162 => 1254,
        163 => 1258,
        177 => 1255,
        178..=180 => 1256,
        186 => 1257,
        204 => 1251,
        222 => 874,
        238 => 1250,
        _ => return None,
    }))
}

pub fn read(b: &[u8]) -> Result<Doc, String> {
    let from = b.windows(5).take(1000).position(|w| w == b"{\\rtf").ok_or(tr(DAMAGED))?;
    let st = State { to: To::Text, style: Style::default(), font: -1, far: None, size: 12.0, hidden: false, upper: false, skip: 1, link: None, ends: None, twice: None };
    let mut r = Rtf {
        doc: Doc::default(),
        st,
        stack: Vec::new(),
        flows: vec![Flow::default()],
        raw: Vec::new(),
        page: WINDOWS_1252,
        fonts: HashMap::new(),
        colors: Vec::new(),
        rgb: [0; 3],
        given: false,
        styles: HashMap::new(),
        current: 0,
        current_head: None,
        words: String::new(),
        fields: Vec::new(), contents: false,
        shape: Shape::default(),
        slots: Vec::new(),
        slot: Slot::default(),
        header: false,
        edges: [0; 2], cells: 0,
        dos: None,
        high: None,
    };
    r.run(&b[from..]);
    r.raw_text();
    // A file that was cut off has groups left.
    while !r.stack.is_empty() {
        r.close();
    }
    r.par(true);
    let f = r.flows.pop().ok_or(tr(DAMAGED))?;
    r.doc.blocks = build(f.out, true);
    Ok(r.doc)
}

impl Rtf {
    fn run(&mut self, b: &[u8]) {
        let mut i = 0;
        // Letters still to be passed over after a \u, and whether the group may be an unknown one.
        let (mut pass, mut star) = (0usize, false);
        while i < b.len() {
            let c = b[i];
            i += 1;
            match c {
                b'{' => {
                    self.raw_text();
                    if self.stack.len() >= MOST_GROUPS {
                        return;
                    }
                    self.stack.push(self.st.clone());
                    self.st.ends = None;
                    (pass, star) = (0, false);
                }
                b'}' => {
                    self.raw_text();
                    if self.stack.is_empty() {
                        return;
                    }
                    self.close();
                    (pass, star) = (0, false);
                    // Anything after the last one isn't the document.
                    if self.stack.is_empty() {
                        return;
                    }
                }
                b'\\' => {
                    let Some(&c) = b.get(i) else { return };
                    if !c.is_ascii_alphabetic() {
                        i += 1;
                        if c == b'\'' {
                            let v = b.get(i..i + 2).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
                            i += if v.is_some() { 2 } else { 0 };
                            if pass > 0 {
                                pass -= 1;
                            } else if let Some(v) = v {
                                self.byte(v);
                            }
                            continue;
                        }
                        if c == b'*' {
                            star = true;
                            continue;
                        }
                        if pass > 0 {
                            pass -= 1;
                            continue;
                        }
                        if matches!(c, b'~' | b'_') {
                            self.raw_text();
                        }
                        match c {
                            b'\\' | b'{' | b'}' => self.byte(c),
                            b'~' => self.text("\u{a0}"),
                            b'_' => self.text("\u{2011}"),
                            b'\r' | b'\n' => self.word("par", None, false),
                            // \- may be a hyphen, \: and \| are for an index.
                            _ => {}
                        }
                        continue;
                    }
                    let from = i;
                    while i < b.len() && i - from < 40 && b[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word = std::str::from_utf8(&b[from..i]).unwrap_or("");
                    let at = i;
                    if b.get(i) == Some(&b'-') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                    while i < b.len() && i - at < 11 && b[i].is_ascii_digit() {
                        i += 1;
                    }
                    let n = std::str::from_utf8(&b[at..i]).ok().and_then(|s| s.parse::<i64>().ok()).map(|n| n.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
                    if b.get(i) == Some(&b' ') {
                        i += 1;
                    }
                    match word {
                        "bin" => {
                            let end = i.saturating_add(n.unwrap_or(0).max(0) as usize).min(b.len());
                            if self.st.to == To::Picture {
                                self.shape.data.extend(&b[i..end]);
                            }
                            i = end;
                        }
                        "u" => {
                            self.raw_text();
                            self.unicode(n.unwrap_or(0));
                            pass = self.st.skip;
                        }
                        _ if pass > 0 && !matches!(word, "par" | "line" | "tab" | "cell" | "row") => {
                            pass -= 1;
                        }
                        _ => {
                            self.word(word, n, std::mem::take(&mut star));
                        }
                    }
                }
                b'\r' | b'\n' | 0 => {}
                _ if pass > 0 => pass -= 1,
                c => self.byte(c),
            }
        }
    }

    fn flow(&mut self) -> &mut Flow {
        if self.flows.is_empty() {
            self.flows.push(Flow::default());
        }
        self.flows.last_mut().expect("never empty")
    }

    fn byte(&mut self, c: u8) {
        match self.st.to {
            To::Nowhere => {}
            To::Picture => {
                let Some(v) = (c as char).to_digit(16) else { return };
                match self.shape.half.take() {
                    Some(h) => self.shape.data.push(h << 4 | v as u8),
                    None => self.shape.half = Some(v as u8),
                }
            }
            To::Colors => {
                if c == b';' {
                    let [r, g, b] = self.rgb;
                    self.colors.push(std::mem::take(&mut self.given).then_some(r << 16 | g << 8 | b));
                    self.rgb = [0; 3];
                }
            }
            _ => self.raw.push(c),
        }
    }

    /// A number that may be half of a letter.
    fn unicode(&mut self, n: i32) {
        let n = if n < 0 { (n + 65536).max(0) as u32 } else { n as u32 };
        match (n, self.high.take()) {
            (0xd800..=0xdbff, _) => self.high = Some(n),
            (0xdc00..=0xdfff, Some(h)) => {
                let c = char::from_u32(0x10000 + ((h - 0xd800) << 10) + (n - 0xdc00));
                self.text(&c.map(String::from).unwrap_or_default());
            }
            (0xf000..=0xf0ff, _) => {
                let font = self.fonts.get(&self.st.font).map(|f| f.1.clone()).unwrap_or_default();
                let c = symbol(&font, n);
                self.text(&c.map(String::from).unwrap_or_default());
            }
            _ => self.text(&char::from_u32(n).map(String::from).unwrap_or_default()),
        }
    }

    /// Decodes what has come together since the font last changed.
    fn raw_text(&mut self) {
        if self.raw.is_empty() {
            return;
        }
        let b = std::mem::take(&mut self.raw);
        if b.is_ascii() && !self.fonts.get(&self.st.font).is_some_and(|f| f.0 == Some(2)) {
            return self.text(&String::from_utf8_lossy(&b));
        }
        let set = |f: i32| self.fonts.get(&f).and_then(|f| f.0);
        let font = self.st.far.filter(|_| !b.is_ascii()).or(Some(self.st.font)).and_then(set);
        let s = if font == Some(2) && self.st.to != To::Field {
            let name = self.fonts.get(&self.st.font).map(|f| f.1.as_str()).unwrap_or("");
            b.iter().filter_map(|c| symbol(if name.is_empty() { "symbol" } else { name }, *c as u32)).collect()
        } else if let (None, Some(dos)) = (font.filter(|f| *f > 1), self.dos) {
            b.iter().map(|c| if *c < 128 { *c as char } else { dos.chars().nth(*c as usize - 128).unwrap_or(' ') }).collect()
        } else {
            let enc = font.and_then(charset).unwrap_or(self.page);
            let (mut s, mut bad) = enc.decode_without_bom_handling(&b);
            // Fonts often claim to be Western in a Japanese file.
            if enc != self.page && (bad || enc == WINDOWS_1252) && [SHIFT_JIS, GBK, EUC_KR, BIG5].contains(&self.page) {
                let (t, worse) = self.page.decode_without_bom_handling(&b);
                let far = t.chars().filter(|c| matches!(c, '\u{3041}'..='\u{30fe}' | '\u{3001}' | '\u{3002}' | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}' | '\u{ff01}'..='\u{ff5e}')).count();
                if !worse && far > 0 && (bad || far * 2 >= b.iter().filter(|c| **c > 127).count() && far > 1) {
                    (s, bad) = (t, false);
                }
            }
            if bad { s.replace('\u{fffd}', "") } else { s.into_owned() }
        };
        self.text(&s);
    }

    fn text(&mut self, t: &str) {
        if t.is_empty() {
            return;
        }
        match self.st.to {
            To::Text if self.st.hidden => {}
            To::Text => {
                let (link, style, size) = (self.st.link.clone(), self.st.style, self.st.size);
                let up;
                let t = if self.st.upper {
                    up = t.to_uppercase();
                    &up
                } else {
                    t
                };
                self.flow().line.text(&link, t, style, size);
            }
            To::Mark => self.flow().mark.push_str(t),
            To::Field => {
                if let Some(f) = self.fields.last_mut().filter(|f| f.len() < 100_000) {
                    f.push_str(t);
                }
            }
            To::Title | To::Author | To::Bookmark => self.words.push_str(t),
            To::Drawing if self.words.len() < 100 => self.words.push_str(t),
            To::Fonts | To::Styles => {
                self.words.push_str(t);
                while let Some(end) = self.words.find(';') {
                    let name = self.words[..end].trim().to_string();
                    self.words.drain(..=end);
                    self.name(&name);
                }
            }
            To::Nowhere | To::Picture | To::Colors | To::Drawing => {}
        }
    }

    /// The end of a line in the list of fonts or styles.
    fn name(&mut self, name: &str) {
        if self.st.to == To::Fonts {
            self.fonts.entry(self.current).or_default().1 = name.into();
            return;
        }
        let low = name.split(',').next().unwrap_or("").to_lowercase();
        let level = ["heading ", "überschrift ", "titre ", "見出し ", "título ", "titolo ", "kop "].iter().find_map(|h| low.strip_prefix(h)?.trim().parse::<u8>().ok()).filter(|n| (1..=9).contains(n));
        let head = level.or(self.current_head.take()).or((low == "title").then_some(1));
        let toc = low.starts_with("toc ") || low.starts_with("index ") || low == "contents heading" || low.starts_with("contents ") && low.ends_with(|c: char| c.is_ascii_digit());
        let quote = matches!(low.as_str(), "quote" | "intense quote" | "quotation" | "quotations" | "block quotation" | "block text");
        self.styles.insert(self.current, Named { head: head.filter(|_| !toc), toc, quote });
        self.current = 0;
    }

    fn close(&mut self) {
        let Some(old) = self.stack.pop() else { return };
        let st = std::mem::replace(&mut self.st, old);
        match st.ends {
            Some('n') if self.flows.len() > 1 => {
                let b = self.end_flow();
                let link = self.st.link.clone();
                if !b.is_empty() && !self.st.hidden {
                    self.flow().line.add(&link, Inline::Note(b));
                }
            }
            Some('b') if self.flows.len() > 1 => {
                let mut b = self.end_flow();
                self.flow().after.append(&mut b);
            }
            Some('f') => {
                // Furigana has no result, only its instruction.
                let code = self.fields.pop().unwrap_or_default();
                self.contents |= code.trim_start().starts_with("TOC");
                if let (Some((base, ruby)), To::Text, false) = (eq_ruby(&code), self.st.to, self.st.hidden) {
                    let (link, style) = (self.st.link.clone(), self.st.style);
                    let style = Style { raised: false, ..style };
                    self.flow().line.add(&link, Inline::Ruby(vec![Inline::Text(base, style)], ruby));
                }
            }
            Some('p') => self.picture(),
            Some('t') => self.doc.meta.title = std::mem::take(&mut self.words),
            Some('a') => self.doc.meta.author = std::mem::take(&mut self.words),
            Some('m') => {
                let name = std::mem::take(&mut self.words);
                if self.st.to == To::Text && !name.trim().is_empty() {
                    self.flow().line.add(&None, Inline::Anchor(name.trim().into()));
                }
            }
            _ => {}
        }
    }

    fn end_flow(&mut self) -> Vec<Block> {
        self.par(true);
        let f = self.flows.pop().unwrap_or_default();
        build(f.out, false)
    }

    fn picture(&mut self) {
        let s = std::mem::take(&mut self.shape);
        if !matches!(self.st.to, To::Text | To::Drawing) || self.st.hidden || s.data.is_empty() {
            return;
        }
        let made = if s.bitmap { parts::bmp(&s.data) } else { None };
        let Some(picture) = parts::picture(&mut self.doc, made.as_ref().unwrap_or(&s.data)) else { return };
        let scale = if s.scale > 0.0 { s.scale / 100.0 } else { 1.0 };
        let width = Some(s.width / 20.0 * scale).filter(|w| *w > 1.0 && *w < 5000.0);
        if self.st.to == To::Drawing {
            let width = width.or(Some(self.edges[1].saturating_sub(self.edges[0]) as f32 / 20.0).filter(|w| *w > 1.0 && *w < 5000.0));
            return self.flow().after.push(Block::Picture(Shown { picture, alt: String::new(), width }));
        }
        let link = self.st.link.clone();
        self.flow().line.add(&link, Inline::Picture(Shown { picture, alt: String::new(), width }));
    }

    /// The end of a paragraph. `end`: of everything here, so tables are over, too.
    fn par(&mut self, end: bool) {
        let listed = std::mem::take(&mut self.contents) || self.fields.iter().any(|f| f.trim_start().starts_with("TOC"));
        let style = self.flow().para.style;
        let named = self.styles.get(&style).cloned().unwrap_or_default();
        let f = self.flow();
        let deep = if f.para.table { f.para.deep.max(1) } else { 0 };
        let deep = if end && f.line.is_empty() { 0 } else { deep };
        while f.tables.len() > deep {
            f.end_table();
        }
        let size = f.line.size();
        let t = f.line.done();
        let mark = std::mem::take(&mut f.mark);
        let after = std::mem::take(&mut f.after);
        if end && t.is_empty() && after.is_empty() {
            return;
        }
        let p = f.para.clone();
        while f.tables.len() < deep {
            f.tables.push(Grid::default());
        }
        let out = f.tables.last_mut().map_or(&mut f.out, |g| &mut g.cell);
        if p.page && deep == 0 {
            out.push(Block::PageBreak.into());
            f.para.page = false;
        }
        let head = p.head.or(named.head).filter(|_| !t.is_empty() && plain(&t).chars().count() < 300);
        let shown = match mark.trim().is_empty() {
            false => Mark::from_shown(&mark),
            true if p.list.is_some() && !t.is_empty() && head.is_none() && !mark.is_empty() => Mark::Dot,
            true => Mark::None,
        };
        let block = match head {
            Some(h) => {
                let mut b = vec![Block::Heading(h.min(6), t)];
                if let Mark::Number(_) | Mark::Label(_) = shown {
                    parts::label(&mut b, mark.trim());
                }
                b.remove(0)
            }
            None if named.quote && !t.is_empty() => Block::Quote(vec![Block::Para(t, p.align)]),
            None if t.is_empty() && p.ruled && deep == 0 => Block::Rule,
            None => Block::Para(t, p.align),
        };
        let toc = named.toc || listed && matches!(&block, Block::Para(t, _) if plain(t).trim_end().ends_with(|c: char| c.is_ascii_digit()));
        let mark = if head.is_some() { Mark::None } else { shown };
        // Set in as far as the item above and without a mark of its own, it belongs to that.
        let inside = mark == Mark::None && head.is_none() && p.left >= 360 && p.list.is_some();
        let level = if mark != Mark::None { p.level.min(9) } else if inside { p.level.min(9) + 1 } else { 0 };
        out.push(Piece { block: Some(block), mark, level, size, toc });
        out.extend(after.into_iter().map(Piece::from));
    }

    fn cell(&mut self, deep: usize) {
        self.cells += 1;
        self.flow().para.table = true;
        self.flow().para.deep = deep;
        self.par(false);
        if self.cells > MOST_CELLS {
            return;
        }
        let f = self.flow();
        if let Some(g) = f.tables.last_mut() {
            let mut cell = std::mem::take(&mut g.cell);
            // The mark that ends a cell isn't an empty paragraph.
            cell.retain(|p| !matches!(&p.block, Some(Block::Para(t, _)) if t.is_empty()));
            g.row.push(build(cell, false));
        }
    }

    fn row(&mut self, deep: usize) {
        let (slots, head) = (self.slots.clone(), self.header);
        let f = self.flow();
        while f.tables.len() > deep {
            f.end_table();
        }
        if let Some(g) = f.tables.last_mut().filter(|g| !g.row.is_empty()) {
            let row = std::mem::take(&mut g.row);
            g.rows.push((row, slots, head));
        }
    }

    /// Starts something that isn't text, until the group ends.
    fn send(&mut self, to: To, ends: Option<char>) {
        self.raw_text();
        if self.st.to == To::Nowhere {
            return;
        }
        self.st.to = to;
        if ends.is_some() {
            self.st.ends = ends;
        }
    }

    fn word(&mut self, w: &str, n: Option<i32>, star: bool) {
        self.raw_text();
        let on = n != Some(0);
        let num = n.unwrap_or(0);
        if self.st.to == To::Nowhere {
            // Only the second of the two in \upr is wanted.
            if let Some(to) = self.st.twice.take_if(|_| w == "ud") {
                self.st.to = to;
            }
            return;
        }
        if self.st.to == To::Picture {
            match w {
                "picwgoal" => self.shape.width = num as f32,
                "picscalex" => self.shape.scale = num as f32,
                "dibitmap" => self.shape.bitmap = true,
                "blipuid" | "picprop" | "sp" => self.st.to = To::Nowhere,
                _ => {}
            }
            return;
        }
        match w {
            // ---- places
            "fonttbl" => self.send(To::Fonts, None),
            "colortbl" => self.send(To::Colors, None),
            "stylesheet" => self.send(To::Styles, None),
            "info" => {}
            "title" | "author" if self.stack.len() < 5 => {
                self.words.clear();
                let (to, c) = if w == "title" { (To::Title, 't') } else { (To::Author, 'a') };
                self.send(to, Some(c));
            }
            "pict" => {
                self.shape = Shape::default();
                let here = self.st.to == To::Text || self.st.to == To::Drawing && self.words.trim() == "pib";
                self.send(To::Picture, Some('p'));
                if !here {
                    self.st.to = To::Nowhere;
                    self.st.ends = None;
                }
            }
            "sp" if matches!(self.st.to, To::Text | To::Drawing) => {
                self.words.clear();
                self.send(To::Drawing, None);
            }
            "shpleft" => self.edges[0] = num,
            "shpright" => self.edges[1] = num,
            "shppict" | "shpinst" | "shp" | "shpgrp" | "sectd" | "nesttableprops" => {}
            "shptxt" | "footnote" if self.st.to == To::Text && self.flows.len() < 8 => {
                self.st.ends = Some(if w == "footnote" { 'n' } else { 'b' });
                self.flows.push(Flow::default());
                self.st.style = Style::default();
                self.st.link = None;
            }
            "field" => {
                self.fields.push(String::new());
                self.st.ends = Some('f');
                if self.fields.len() > MOST_GROUPS {
                    self.st.to = To::Nowhere;
                }
            }
            "fldinst" if self.st.to == To::Text || self.st.to == To::Field => self.send(To::Field, None),
            "fldrslt" => {
                let code = self.fields.last().cloned().unwrap_or_default();
                if eq_ruby(&code).is_some() {
                    self.st.to = To::Nowhere;
                } else if let Some(l) = field_link(&code) {
                    self.st.link = Some(l.into());
                }
            }
            "formfield" | "datafield" => self.st.to = To::Nowhere,
            "bkmkstart" => {
                self.words.clear();
                self.send(To::Bookmark, Some('m'));
            }
            "listtext" | "pntext" => {
                self.flow().mark.clear();
                self.send(To::Mark, None);
            }
            "upr" => {
                self.st.twice = Some(self.st.to);
                self.st.to = To::Nowhere;
            }
            "header" | "headerl" | "headerr" | "headerf" | "footer" | "footerl" | "footerr" | "footerf" | "ftnsep" | "ftnsepc" | "ftncn" | "aftnsep" | "aftnsepc" | "aftncn" | "nonshppict" | "shprslt" | "objdata" | "objclass" | "objname" | "annotation" | "atnid" | "atnauthor" | "atnref" | "atndate" | "atnicn" | "atrfstart" | "atrfend" | "bkmkend" | "xe" | "tc" | "tcn" | "rxe" | "txe" | "pn" | "pntxtb" | "pntxta" | "listtable" | "listoverridetable" | "list" | "revtbl" | "rsidtbl" | "generator" | "themedata" | "colorschememapping" | "latentstyles" | "datastore" | "xmlnstbl" | "filetbl" | "nonesttables" | "private" | "template" | "background" | "pgptbl" | "wgrffmtfilter" | "htmltag" | "mhtmltag" | "subject" | "operator" | "keywords" | "comment" | "doccomm" | "company" | "manager" | "category" | "hlinkbase" | "creatim" | "revtim" | "printim" | "buptim" | "falt" | "panose" | "fontemb" | "docvar" | "userprops" | "passwordhash" | "do" | "factoidname" => {
                self.st.to = To::Nowhere;
            }
            // ---- what files say about themselves
            "ansicpg" | "pc" | "pca" | "mac" => {
                let n = match w {
                    "pc" => 437,
                    "pca" => 850,
                    "mac" => 10000,
                    _ => num,
                };
                self.dos = match n {
                    437 => Some(DOS_437),
                    850 | 858 => Some(DOS_850),
                    _ => None,
                };
                if n > 0 {
                    self.page = encoding(n);
                }
            }
            "deff" => self.st.font = num,
            "fcharset" => self.fonts.entry(self.current).or_default().0 = Some(num).filter(|n| *n != 1),
            "red" | "green" | "blue" if self.st.to == To::Colors => {
                self.rgb[match w {
                    "red" => 0,
                    "green" => 1,
                    _ => 2,
                }] = num.clamp(0, 255) as u32;
                self.given = true;
            }
            "stextflow" => self.doc.vertical |= num == 1 || num == 5,
            "uc" => self.st.skip = num.clamp(0, 16) as usize,
            // ---- letters
            "f" if matches!(self.st.to, To::Fonts) => self.current = num,
            "f" => {
                self.st.font = num;
                if self.st.far.is_some() {
                    self.st.far = Some(num);
                }
                self.st.style.code = self.fonts.get(&num).is_some_and(|f| mono(&f.1));
            }
            // Word names a font for each kind of letter. Which one counts comes last.
            "dbch" => self.st.far = Some(self.st.font),
            "loch" | "hich" => self.st.far = None,
            "af" if self.st.far.is_some() => self.st.far = Some(num),
            "s" if self.st.to == To::Styles => (self.current, self.current_head) = (num, None),
            "cs" | "ts" | "ds" if self.st.to == To::Styles => self.current = -1 - num,
            "s" if self.st.to == To::Mark => {}
            "s" => self.flow().para.style = num,
            "plain" => {
                let st = &mut self.st;
                (st.style, st.hidden, st.upper, st.size, st.far) = (Style::default(), false, false, 12.0, None);
            }
            "b" => self.st.style.bold = on,
            "i" => self.st.style.italic = on,
            "ul" | "uld" | "uldash" | "uldashd" | "uldashdd" | "uldb" | "ulth" | "ulw" | "ulwave" | "ulhwave" | "ulldash" | "ululdbwave" => self.st.style.under = on,
            "ulnone" => self.st.style.under = false,
            "strike" | "striked" => self.st.style.strike = on,
            "super" => (self.st.style.raised, self.st.style.lowered) = (on, false),
            "sub" => (self.st.style.raised, self.st.style.lowered) = (false, on),
            "up" => (self.st.style.raised, self.st.style.lowered) = (n != Some(0), false),
            "dn" => (self.st.style.raised, self.st.style.lowered) = (false, n != Some(0)),
            "nosupersub" => (self.st.style.raised, self.st.style.lowered) = (false, false),
            "cf" => self.st.style.color = self.colors.get(num.max(0) as usize).copied().flatten(),
            "fs" => self.st.size = num.clamp(2, 400) as f32 / 2.0,
            "v" | "deleted" => self.st.hidden = on,
            "caps" => self.st.upper = on,
            "accdot" | "acccomma" if on => self.st.style.bold = true,
            // ---- paragraphs
            "pard" | "ql" | "qc" | "qr" | "qj" | "li" | "lin" | "ls" | "ilvl" | "intbl" | "itap" | "outlinelevel" if self.st.to == To::Mark => {}
            "pard" => {
                let f = self.flow();
                f.para = Para { page: f.para.page, ..Default::default() };
            }
            "ql" => self.flow().para.align = Align::Start,
            "qc" => self.flow().para.align = Align::Center,
            "qr" => self.flow().para.align = Align::End,
            "qj" | "qd" => self.flow().para.align = Align::Justify,
            "li" | "lin" => self.flow().para.left = num,
            "brdrt" | "brdrb" | "brdrl" | "brdrr" | "box" if self.st.to == To::Text => self.flow().para.edge = matches!(w, "brdrt" | "brdrb"),
            "brdrs" | "brdrth" | "brdrdb" | "brdrdot" | "brdrdash" | "brdrhair" | "brdrtriple" if self.st.to == To::Text => {
                let p = &mut self.flow().para;
                p.ruled |= p.edge;
            }
            "outlinelevel" => {
                let level = u8::try_from(num).ok().filter(|n| *n < 9).map(|n| n + 1);
                if self.st.to == To::Styles { self.current_head = level } else { self.flow().para.head = level }
            }
            "pagebb" if self.st.to == To::Text => self.flow().para.page = on,
            "ls" => self.flow().para.list = Some(num).filter(|n| *n > 0),
            "ilvl" => self.flow().para.level = num.clamp(0, 9) as u8,
            "intbl" => self.flow().para.table = on,
            "itap" => {
                let f = self.flow();
                f.para.deep = num.clamp(0, 8) as usize;
                f.para.table = num > 0;
            }
            _ if self.st.to == To::Mark => {
                let c = special(w);
                self.text(c);
                // A dot from a picture font may have no twin, and is one all the same.
                if w == "tab" {
                    self.flow().mark.push(' ');
                }
            }
            _ if self.st.to == To::Field => self.text(special(w)),
            _ if self.st.to != To::Text => {
                if star {
                    self.st.to = To::Nowhere;
                }
            }
            "par" => self.par(false),
            "line" | "lbr" => {
                let link = self.st.link.clone();
                self.flow().line.add(&link, Inline::Break);
            }
            "page" | "sect" => {
                if !self.flow().line.is_empty() {
                    self.par(false);
                }
                let f = self.flow();
                if !f.para.table {
                    while !f.tables.is_empty() {
                        f.end_table();
                    }
                    f.out.push(Block::PageBreak.into());
                }
            }
            "sbknone" => {
                // The break before this part was none.
                let f = self.flow();
                if f.line.is_empty() && matches!(f.out.last(), Some(Piece { block: Some(Block::PageBreak), .. })) {
                    f.out.pop();
                }
            }
            // ---- tables
            "trowd" => {
                (self.slots, self.slot, self.header) = (Vec::new(), Slot::default(), false);
            }
            "trhdr" => self.header = true,
            "clmrg" => self.slot.across = true,
            "clvmrg" => self.slot.from_above = true,
            "cellx" => {
                self.slot.right = num;
                let s = std::mem::take(&mut self.slot);
                if self.slots.len() < MOST_COLUMNS {
                    self.slots.push(s);
                }
            }
            "cell" => self.cell(1),
            "row" => self.row(1),
            "nestcell" => {
                let deep = self.flow().para.deep.clamp(2, 8);
                self.cell(deep);
            }
            "nestrow" => {
                let deep = self.flow().para.deep.clamp(2, 8);
                self.row(deep);
            }
            w => {
                let t = special(w);
                if !t.is_empty() {
                    self.text(t);
                } else if star && !matches!(w, "ud" | "pict" | "cs") {
                    self.st.to = To::Nowhere;
                }
            }
        }
    }
}

fn special(w: &str) -> &'static str {
    match w {
        "tab" => "\t",
        "emdash" => "—",
        "endash" => "–",
        "lquote" => "‘",
        "rquote" => "’",
        "ldblquote" => "“",
        "rdblquote" => "”",
        "bullet" => "•",
        "emspace" => "\u{2003}",
        "enspace" => "\u{2002}",
        "qmspace" => "\u{2005}",
        "zwj" => "\u{200d}",
        "zwnj" => "\u{200c}",
        _ => "",
    }
}

impl Flow {
    /// Puts the innermost table where it belongs.
    fn end_table(&mut self) {
        let Some(mut g) = self.tables.pop() else { return };
        if !g.row.is_empty() {
            let row = std::mem::take(&mut g.row);
            g.rows.push((row, Vec::new(), false));
        }
        let out = self.tables.last_mut().map_or(&mut self.out, |t| &mut t.cell);
        if !g.rows.is_empty() {
            out.push(Block::Table(table(g.rows)).into());
        }
        out.append(&mut g.cell);
    }
}

/// Rows only say how far to the right each cell goes. All those edges together are the columns.
fn table(rows: Vec<(Vec<Vec<Block>>, Vec<Slot>, bool)>) -> Table {
    let mut edges: Vec<i32> = rows.iter().flat_map(|r| r.1.iter().map(|s| s.right)).collect();
    edges.sort_unstable();
    edges.dedup_by(|b, a| b.saturating_sub(*a) < 60);
    edges.truncate(MOST_COLUMNS);
    let column = |x: i32| edges.iter().position(|e| x.saturating_sub(*e) < 60).map_or(edges.len(), |i| i + 1);
    let head = rows.iter().take_while(|r| r.2).count();
    let mut t = Table { head, rows: Vec::with_capacity(rows.len()) };
    // For each column, the cell that covers it: row and place in the row.
    let mut above: HashMap<usize, (usize, usize)> = HashMap::new();
    for (cells, slots, _) in rows {
        let (mut row, mut at, mut now): (Vec<Cell>, usize, HashMap<usize, (usize, usize)>) = (Vec::new(), 0, HashMap::new());
        for (i, blocks) in cells.into_iter().enumerate() {
            let Some(s) = slots.get(i) else {
                row.push(Cell { blocks, across: 1, down: 1 });
                at += 1;
                continue;
            };
            let end = column(s.right).max(at + 1);
            let across = (end - at) as u16;
            let mut owner = (t.rows.len(), row.len());
            match (s.across.then(|| row.last_mut()).flatten(), above.get(&at).filter(|_| s.from_above)) {
                (Some(left), _) => {
                    left.across += across;
                    left.blocks.extend(blocks);
                    owner.1 -= 1;
                }
                (_, Some(&(y, x))) if y < t.rows.len() && t.rows[y][x].across == across => {
                    let down = t.rows.len() - y + 1;
                    let c: &mut Cell = &mut t.rows[y][x];
                    c.down = down.min(u16::MAX as usize) as u16;
                    c.blocks.extend(blocks);
                    owner = (y, x);
                }
                _ => row.push(Cell { blocks, across, down: 1 }),
            }
            now.insert(at, owner);
            at = end;
        }
        above = now;
        // Kept even if all of it is covered, as the cells above count on it.
        t.rows.push(row);
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn doc(s: &str) -> Vec<Block> {
        parts::finish(read(s.as_bytes()).unwrap(), Path::new("a.rtf")).unwrap().blocks
    }

    fn t(s: &str) -> Inline {
        Inline::Text(s.into(), Style::default())
    }

    fn p(s: &str) -> Block {
        Block::Para(vec![t(s)], Align::Start)
    }

    fn x(s: &str) -> String {
        s.replace('%', "\\")
    }

    #[test]
    fn letters() {
        assert_eq!(doc(&x("{%rtf1%ansi%ansicpg1252{%fonttbl{%f0%fcharset0 Arial;}{%f1%fnil%fcharset128 MS Mincho;}{%f2%fcharset204 X;}{%f3%fcharset2 Symbol;}}%f0 caf%'e9 %u8364?5 {%f1%'93%'fa%'96%'7b%'8c%'ea%'83%'5c} {%f2%'cf%'f0}{%f3 a%'b7} %{x%}%par}")), [p("café €5 日本語ソ Прα• {x}")]);
        // The second byte of a letter as a plain sign, and a Japanese file with a Western font.
        assert_eq!(doc("{\\rtf1\\ansi\\ansicpg932{\\fonttbl{\\f0\\fcharset0 A;}}\\f0\\'83\\\\\\'82\\'a0\\'82\\'a2 \\uc2\\u28450\\'8a\\'bf\\uc1 x\\u-10179?\\u-8704?}"), [p("ソあい 漢x😀")]);
        assert_eq!(doc(r"{\rtf1\pc\'81\'e1}"), [p("üß")]);
    }

    #[test]
    fn structure() {
        let b = doc(r#"{\rtf1{\stylesheet{\s1\outlinelevel0 heading 1;}{\s2 Normal;}}{\info{\title T}}{\header no}\pard\s1 Head\par\pard a\b b\b0\line c\par{\pntext 1.\tab}one\par{\pntext 2.\tab}two\par\pard{\field{\*\fldinst{HYPERLINK "http://x.y"}}{\fldrslt link}} n{\footnote\pard {\super\chftn} note}{\*\nknown no}\par\trowd\cellx1000\cellx2000\intbl a\cell b\cell\row\trowd\cellx2000\intbl c\cell\row\pard\page end}"#);
        let bold = Inline::Text("b".into(), Style { bold: true, ..Default::default() });
        assert_eq!(b[..3], [Block::Heading(1, vec![t("Head")]), Block::Para(vec![t("a"), bold, Inline::Break, t("c")], Align::Start), Block::List(Some(1), vec![vec![p("one")], vec![p("two")]])]);
        assert_eq!(b[3], Block::Para(vec![Inline::Link("http://x.y".into(), vec![t("link")]), t(" n"), Inline::Note(vec![p("note")])], Align::Start));
        let Block::Table(x) = &b[4] else { panic!("{b:?}") };
        assert_eq!((x.rows.len(), x.rows[0].len(), x.rows[1][0].across), (2, 2, 2));
        assert_eq!(b[5..], [Block::PageBreak, p("end")]);
    }

    #[test]
    fn pictures_and_furigana() {
        let d = read(x("{%rtf1 {%*%shppict{%pict%pngblip%picwgoal1440%picscalex50 89504e470d0a1a0a00}}{%nonshppict{%pict%wmetafile8 0102}}x{%field{%*%fldinst EQ %%* jc2 %%o%%ad(%%s%%up 9(%u12363?),%u28450?)}{%fldrslt}}%par}").as_bytes()).unwrap();
        let Some(Block::Para(x, _)) = d.blocks.first() else { panic!() };
        assert_eq!(x[0], Inline::Picture(Shown { picture: 0, alt: String::new(), width: Some(36.0) }));
        assert_eq!(x[2], Inline::Ruby(vec![t("漢")], "か".into()));
        assert_eq!(d.pictures.len(), 1);
    }

    #[test]
    fn tables() {
        let b = doc(r"{\rtf1\trowd\trhdr\cellx1000\clvmgf\cellx2010\intbl h\cell v\cell\row\trowd\cellx1005\clvmrg\cellx2000\intbl a\cell\cell\row\pard\intbl\itap2 n1\nestcell n2\nestcell{\*\nesttableprops\trowd\cellx300\cellx900\nestrow}{\nonesttables\par}\pard\intbl\itap1 o\cell p\cell\trowd\cellx1000\cellx2000\row\pard z}");
        let Block::Table(x) = &b[0] else { panic!("{b:?}") };
        assert_eq!((x.head, x.rows.len(), x.rows[0][1].down, x.rows[1].len()), (1, 3, 2, 1));
        assert!(matches!(&x.rows[2][0].blocks[0], Block::Table(n) if n.rows[0].len() == 2), "{:?}", x.rows[2][0]);
        assert_eq!(b[1], p("z"));
    }

    #[test]
    fn bad_ones() {
        for bad in ["{\\rtf1", "{\\rtf1\\", "{\\rtf1\\'", "{\\rtf1\\'z", "{\\rtf1\\u", "{\\rtf1\\bin99999999999 a", "{\\rtf1}}}}", "{\\rtf1\\cell\\row\\nestrow\\nestcell\\row", "{\\rtf1{\\footnote{\\footnote{\\footnote x", "{\\rtf1{\\field{\\fldrslt", "{\\rtf1\\itap9\\cell\\itap1\\row\\pard", "{\\rtf1\\cellx-9\\cellx-2147483648\\cellx2147483647\\intbl a\\cell b\\cell c\\cell d\\cell\\row"] {
            let _ = read(bad.as_bytes());
        }
        for piece in ["{", "\\cell", "\\cell\\row", "{\\footnote ", "\\trowd\\cellx1\\cell\\row", "\\par", "{\\field", "{\\pict 00}", "\\itap8\\nestcell\\itap1\\cell", "{\\*\\bkmkstart a}", "\\u-10179?"] {
            let _ = read(format!("{{\\rtf1{}", piece.repeat(50_000)).as_bytes());
        }
    }
}
