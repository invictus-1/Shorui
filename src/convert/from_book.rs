//! Books that Shorui reads already (EPUB, MOBI, AZW3, FB2, comics, Aozora text), as documents.

use crate::words::{key, tr};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use super::{
    doc::{Align, Block, Cell, Doc, Inline, LONGEST_LINK, Picture, Shown, Style, Table, plain},
    to_book::{drawn, safe_svg, sniff},
    to_text::{blank, web, words},
};
use crate::books::{
    book::{self, Book, Kind, resolve, unquote},
    kindle::Sheet,
    xml::{self, El, Node, escape},
};

const MOST_TEXT: usize = 200 << 20;
const MOST_PICTURES: usize = 1 << 30;
/// A note longer than this is a chapter. All notes together may get this long, as a small file can
/// ask for the same one many times over.
const MOST_NOTE: usize = 8000;
const MOST_NOTES: usize = 20 << 20;
const LARGE: &str = key("This book is too large to convert.");

/// A book as a document.
pub fn doc(b: &Book) -> Result<Doc, String> {
    if b.kind != Kind::Flow {
        let mut doc = Doc { meta: b.meta.clone(), vertical: b.rtl, ..Default::default() };
        let mut left = MOST_PICTURES;
        pages(b, &mut |p| {
            left = left.checked_sub(p.bytes.len()).ok_or(tr(LARGE))?;
            if !doc.blocks.is_empty() {
                doc.blocks.push(Block::PageBreak);
            }
            doc.blocks.push(Block::Picture(Shown { picture: doc.pictures.len(), ..Default::default() }));
            doc.pictures.push(p);
            Ok(())
        })?;
        return Ok(doc);
    }
    Reader::new(b).read()
}

/// The pages of a comic one by one, without holding them all.
pub fn pages(b: &Book, each: &mut dyn FnMut(Picture) -> Result<(), String>) -> Result<(), String> {
    let mut all = Vec::new();
    for c in b.spine.iter().filter(|c| !c.aside) {
        if b.kind == Kind::Images {
            all.push(c.href.clone());
            continue;
        }
        // A page of its own: fine if a picture is all there is to it.
        let Some(f) = b.source.get(&c.href) else { continue };
        if f.mime.starts_with("image/") && f.mime != "image/svg+xml" {
            all.push(c.href.clone());
            continue;
        }
        let page = xml::parse(&book::decode(&f.bytes));
        let body = page.find("body").unwrap_or(&page);
        let mut found: Vec<&str> = body.all("img").into_iter().filter_map(|i| i.attr("src")).chain(body.all("image").into_iter().filter_map(|i| i.attr("href"))).collect();
        found.dedup();
        let letters = said(body).chars().filter(|c| c.is_alphanumeric()).count();
        match (&found[..], letters) {
            ([], 0) => {}
            ([one], 0..=20) if !one.starts_with("data:") && !one.contains("://") => all.push(resolve(&c.href, &unquote(one))),
            _ => return Err(tr("The pages of this book are more than pictures, so they can't be converted.").into()),
        }
    }
    let mut some = false;
    for href in all {
        let Some(f) = b.source.get(&href) else { continue };
        match sniff(&f.bytes) {
            Some(mime) if mime != "image/svg+xml" => {
                some = true;
                each(Picture { bytes: f.bytes.into(), mime })?;
            }
            _ if f.mime == "image/avif" => return Err(tr("The pictures in this book are AVIF, which Shorui can't convert yet.").into()),
            _ => {}
        }
    }
    if some { Ok(()) } else { Err(tr(book::DAMAGED).into()) }
}

// ---- what elements look like -------------------------------------------------------------------------

#[derive(Default, Clone, Debug)]
struct Look {
    italic: Option<bool>,
    bold: Option<bool>,
    under: Option<bool>,
    strike: Option<bool>,
    raised: bool,
    lowered: bool,
    hidden: bool,
    align: Option<Align>,
    /// The space above, in lines.
    top: Option<f32>,
    color: Option<u32>,
    turn: bool,
    turn_after: bool,
    vertical: Option<bool>,
    /// A list without marks.
    bare: bool,
    /// In points.
    width: Option<f32>,
    height: Option<f32>,
}

/// A length in points. One letter is 12 of them.
fn length(v: &str) -> Option<f32> {
    let cut = v.find(|c: char| c.is_alphabetic() || c == '%').unwrap_or(v.len());
    let n: f32 = v[..cut].trim().parse().ok()?;
    let n = match v[cut..].trim() {
        "em" | "rem" | "ex" => n * 12.0,
        "px" | "" => n * 0.75,
        "pt" => n,
        "cm" => n * 28.35,
        "mm" => n * 2.835,
        "in" => n * 72.0,
        _ => return None,
    };
    n.is_finite().then(|| n.clamp(0.0, 3000.0))
}

/// A colour, unless it is a grey: those are the paper's and the ink's.
fn color(v: &str) -> Option<u32> {
    let n = match v {
        "red" => 0xff0000,
        "blue" => 0x0000ff,
        "green" => 0x008000,
        "navy" => 0x000080,
        "maroon" => 0x800000,
        "purple" => 0x800080,
        "teal" => 0x008080,
        "orange" => 0xffa500,
        "brown" => 0xa52a2a,
        "crimson" => 0xdc143c,
        v if v.starts_with('#') => {
            let h = u32::from_str_radix(v.get(1..)?, 16).ok()?;
            match v.len() {
                4 => (h >> 8 & 15) * 0x11_0000 | (h >> 4 & 15) * 0x1100 | (h & 15) * 0x11,
                7 => h,
                _ => return None,
            }
        }
        v => {
            let n: Vec<u32> = v.strip_prefix("rgb(")?.strip_suffix(')')?.split([',', ' ']).filter(|p| !p.is_empty()).map(|p| p.parse().ok().filter(|n| *n < 256)).collect::<Option<_>>()?;
            if n.len() != 3 {
                return None;
            }
            n[0] << 16 | n[1] << 8 | n[2]
        }
    };
    let parts = [n >> 16 & 255, n >> 8 & 255, n & 255];
    (parts.iter().max()? - parts.iter().min()? > 40).then_some(n)
}

impl Look {
    fn read(&mut self, css: &str) {
        for (k, v) in css.split(';').filter_map(|d| d.split_once(':')) {
            let v = v.replace("!important", "").trim().to_lowercase();
            match k.trim().to_lowercase().as_str() {
                "font-style" => self.italic = Some(v == "italic" || v.starts_with("oblique")),
                "font-weight" => self.bold = Some(v == "bold" || v == "bolder" || v.parse::<u32>().is_ok_and(|n| n >= 600)),
                // Dots next to the letters, the Japanese way to stress a word.
                "text-emphasis" | "text-emphasis-style" | "-epub-text-emphasis" | "-epub-text-emphasis-style" | "-webkit-text-emphasis" | "-webkit-text-emphasis-style" if v != "none" => self.bold = Some(true),
                "text-decoration" | "text-decoration-line" => {
                    self.under = Some(v.contains("underline"));
                    self.strike = Some(v.contains("line-through"));
                }
                "vertical-align" => (self.raised, self.lowered) = (v == "super", v == "sub"),
                "display" => self.hidden = v == "none",
                "text-align" => {
                    self.align = match v.as_str() {
                        "center" | "-webkit-center" => Some(Align::Center),
                        "right" | "end" => Some(Align::End),
                        "left" | "start" | "justify" => Some(Align::Start),
                        _ => self.align,
                    }
                }
                "margin-top" => self.top = length(&v).map(|l| l / 12.0).or(self.top),
                "margin" => self.top = v.split_whitespace().next().and_then(length).map(|l| l / 12.0).or(self.top),
                "color" => self.color = color(&v),
                "page-break-before" | "break-before" | "-webkit-column-break-before" => self.turn = matches!(v.as_str(), "always" | "page" | "left" | "right" | "recto" | "verso"),
                "page-break-after" | "break-after" => self.turn_after = matches!(v.as_str(), "always" | "page" | "left" | "right" | "recto" | "verso"),
                "writing-mode" | "-epub-writing-mode" | "-webkit-writing-mode" => self.vertical = Some(v.starts_with("vertical") || v == "tb-rl"),
                "list-style" | "list-style-type" => self.bare = v.split_whitespace().any(|w| w == "none"),
                "width" => self.width = length(&v),
                "height" => self.height = length(&v),
                _ => {}
            }
        }
    }
}

// ---- pages ---------------------------------------------------------------------------------------------

struct Page {
    href: String,
    root: El,
    sheet: Sheet,
    looks: HashMap<String, Rc<Look>>,
    /// Made by Shorui from a text or an FB2.
    made: bool,
}

impl Page {
    fn body(&self) -> &El {
        self.root.find("body").unwrap_or(&self.root)
    }
}

fn look(sheet: &Sheet, looks: &mut HashMap<String, Rc<Look>>, e: &El, name: &str) -> Rc<Look> {
    let (class, own) = (e.attr("class").unwrap_or(""), e.attr("style").unwrap_or(""));
    let key = format!("{name}\n{class}\n{own}");
    if let Some(l) = looks.get(&key) {
        return l.clone();
    }
    let mut l = Look::default();
    let classes: Vec<_> = class.split_whitespace().take(20).collect();
    let names = std::iter::once(name.to_string()).chain(classes.iter().map(|c| format!(".{c}"))).chain(classes.iter().map(|c| format!("{name}.{c}")));
    for css in names.filter_map(|n| sheet.0.get(&n)) {
        l.read(css);
    }
    l.read(own);
    let l = Rc::new(l);
    if looks.len() < 20_000 && key.len() < 2000 {
        looks.insert(key, l.clone());
    }
    l
}

/// Starts a line of its own.
fn blocky(name: &str) -> bool {
    matches!(
        name,
        "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "section" | "article" | "aside" | "figure" | "figcaption" | "header" | "footer" | "nav" | "main" | "center" | "address" | "body" | "ul" | "ol" | "li" | "dl" | "dt" | "dd" | "table" | "caption" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "blockquote" | "pre" | "hr" | "hgroup" | "details" | "summary" | "fieldset" | "form"
    )
}

/// A name right before a paragraph, as in books for Kindles, is the name of the paragraph.
fn names(e: &mut El) {
    let mut last = None;
    for i in 0..e.kids.len() {
        let (before, here) = e.kids.split_at_mut(i);
        match &mut here[0] {
            Node::Text(t) if t.trim().is_empty() => {}
            Node::El(k) if k.name == "a" && k.kids.is_empty() && k.attr("id").is_some() && k.attr("href").is_none() => last = Some(i),
            Node::El(k) => {
                if let Some(Node::El(a)) = last.take().filter(|_| blocky(&k.name) && k.name != "body" && k.attr("id").is_none()).map(|l: usize| &mut before[l]) {
                    k.attrs.append(&mut a.attrs);
                }
                names(k);
            }
            _ => last = None,
        }
    }
}

fn skipped(name: &str) -> bool {
    matches!(name, "head" | "script" | "style" | "title" | "iframe" | "object" | "embed" | "audio" | "video" | "rp" | "template" | "button" | "select" | "textarea")
}

/// What an element says, without furigana and what isn't shown.
fn said(e: &El) -> String {
    fn go(e: &El, out: &mut String) {
        for k in &e.kids {
            match k {
                Node::Text(t) => out.push_str(t),
                Node::El(e) if skipped(&e.name) || e.name == "rt" => {}
                Node::El(e) => go(e, out),
            }
        }
    }
    let mut out = String::new();
    go(e, &mut out);
    out
}

/// Whether the text of a link is the number or star of a note, and that without its brackets.
fn marker(t: &str) -> Option<String> {
    let t = t.trim().trim_matches(|c: char| "[]()（）［］〔〕【】".contains(c) || c.is_whitespace());
    let count = t.chars().count();
    let digits = t.chars().all(char::is_numeric);
    let stars = t.chars().all(|c| "*†‡§¶#＊※".contains(c));
    let japanese = t.starts_with(['注', '註', '※', '＊', '*']) && t.chars().skip(1).all(char::is_numeric);
    let letter = count <= 2 && t.bytes().all(|b| b.is_ascii_lowercase());
    ((1..=6).contains(&count) && (digits || stars || japanese || letter)).then(|| t.to_string())
}

/// The letters and digits alone, to compare two titles.
fn bare(t: &str) -> String {
    t.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn kind(e: &El, what: &[&str]) -> bool {
    ["type", "role"].iter().filter_map(|a| e.attr(a)).any(|v| v.split_whitespace().any(|w| what.contains(&w)))
}

/// Links to one place that could be notes.
#[derive(Default)]
struct Refs {
    marker: String,
    typed: bool,
    /// Where the first one is.
    at: (u32, u32),
    /// Names near them, which the way back from the note leads to.
    near: HashSet<String>,
}

struct Reader<'a> {
    book: &'a Book,
    doc: Doc,
    sheets: HashMap<String, String>,
    found: HashMap<String, Option<usize>>,
    room: usize,
    refs: HashMap<String, Refs>,
    /// Where each name is in the book.
    ids: HashMap<String, (u32, u32)>,
    /// Files that links lead to.
    linked: HashSet<String>,
    /// The notes, how many paragraphs behind them belong to them, and how long they are.
    notes: HashMap<String, (Vec<Block>, usize, usize)>,
    noted: usize,
    contents: HashMap<String, Vec<(String, u8)>>,
}

impl<'a> Reader<'a> {
    fn new(book: &'a Book) -> Self {
        let mut contents: HashMap<String, Vec<(String, u8)>> = HashMap::new();
        for t in book.toc.iter().filter(|t| !t.href.is_empty()) {
            contents.entry(t.href.clone()).or_default().push((t.title.clone(), t.depth));
        }
        Self {
            book,
            doc: Doc { meta: book.meta.clone(), vertical: book.vertical, ..Default::default() },
            sheets: HashMap::new(),
            found: HashMap::new(),
            room: MOST_PICTURES,
            refs: HashMap::new(),
            ids: HashMap::new(),
            linked: HashSet::new(),
            notes: HashMap::new(),
            noted: 0,
            contents,
        }
    }

    fn load(&mut self, href: &str) -> Option<Page> {
        let f = self.book.source.get(href)?;
        let mut root = if f.mime.starts_with("image/") && f.mime != "image/svg+xml" {
            // A picture in place of a page.
            let img = El { name: "img".into(), attrs: vec![("src".into(), format!("/{}", href.replace('%', "%25").replace('#', "%23")))], kids: Vec::new() };
            El { name: "body".into(), attrs: Vec::new(), kids: vec![Node::El(img)] }
        } else {
            xml::parse(&book::decode(&f.bytes))
        };
        names(&mut root);
        let mut sheet = Sheet::default();
        if let Some(head) = root.find("head") {
            for e in head.els() {
                match e.name.to_lowercase().as_str() {
                    "style" => sheet.read(&e.kids.iter().filter_map(|k| if let Node::Text(t) = k { Some(t.as_str()) } else { None }).collect::<String>()),
                    "link" if e.attr("rel").is_some_and(|r| r.to_lowercase().split_whitespace().any(|w| w == "stylesheet")) => {
                        let css = resolve(href, &unquote(e.attr("href").unwrap_or("")));
                        sheet.read(self.sheet(&css));
                    }
                    _ => {}
                }
            }
        }
        let made = root.find("body").is_some_and(|b| b.attr("class") == Some("made"));
        if made {
            sheet.read(".by{text-align:right}");
        }
        Some(Page { href: href.into(), root, sheet, looks: HashMap::new(), made })
    }

    /// A style sheet, with those it asks for in front.
    fn sheet(&mut self, href: &str) -> &str {
        if !self.sheets.contains_key(href) {
            let (mut todo, mut seen, mut all) = (vec![href.to_string()], HashSet::new(), Vec::new());
            while let Some(css) = todo.pop().filter(|_| seen.len() < 40) {
                if !seen.insert(css.clone()) {
                    continue;
                }
                let text = self.book.source.get(&css).map(|f| book::decode(&f.bytes)).unwrap_or_default();
                let text = text.get(..4 << 20).unwrap_or(&text).to_string();
                for (i, _) in text.match_indices("@import") {
                    let rest = text[i + 7..].split(';').next().unwrap_or("").trim().trim_start_matches("url(").trim_start_matches(['"', '\'', ' ']);
                    let to = rest.split(['"', '\'', ')', ' ']).next().unwrap_or("");
                    if !to.is_empty() && !to.contains(':') {
                        todo.push(resolve(&css, &unquote(to)));
                    }
                }
                all.push(text);
            }
            self.sheets.insert(href.into(), all.into_iter().rev().collect::<Vec<_>>().join("\n"));
        }
        self.sheets.get(href).map_or("", |s| s)
    }

    /// What a link on a page means: a web address, or "#" and the name of a place in the book.
    fn target(&self, page: &str, href: &str) -> Option<String> {
        let href = href.trim();
        if href.len() > LONGEST_LINK {
            return None;
        }
        if let Some(w) = web(href) {
            return Some(w);
        }
        let (file, id) = href.split_once('#').unwrap_or((href, ""));
        if file.contains(':') || href.is_empty() {
            return None;
        }
        let file = if file.is_empty() { page.to_string() } else { resolve(page, &unquote(file)) };
        Some(if id.is_empty() { format!("#{file}") } else { format!("#{file}#{}", unquote(id)) })
    }

    // ---- notes: which links are some, and what they say ----

    /// Looks at everything on a page that has a name or leads somewhere.
    fn scan(&mut self, e: &El, page: &str, at: &mut (u32, u32), near: &mut (Vec<String>, Vec<String>)) {
        at.1 += 1;
        let own = blocky(&e.name);
        let outer = if own { std::mem::take(near) } else { Default::default() };
        if let Some(id) = e.attr("id").or(e.attr("name").filter(|_| e.name == "a")) {
            let id = format!("{page}#{id}");
            if near.0.len() < 30 {
                near.0.push(id.clone());
            }
            if self.ids.len() < 2_000_000 {
                self.ids.entry(id).or_insert(*at);
            }
        }
        if e.name == "a" {
            if let Some(to) = e.attr("href").and_then(|h| self.target(page, h)).and_then(|t| t.strip_prefix('#').map(String::from)) {
                self.linked.insert(to.split('#').next().unwrap_or("").into());
                let typed = kind(e, &["noteref", "doc-noteref"]);
                let mark = marker(&said(e)).or_else(|| Some(said(e).trim().chars().take(20).collect()).filter(|_| typed));
                if let Some(marker) = mark.filter(|_| to.contains('#') && self.refs.len() < 200_000) {
                    let r = self.refs.entry(to.clone()).or_insert(Refs { marker, at: *at, ..Default::default() });
                    r.typed |= typed;
                    near.1.push(to);
                }
            }
        }
        for k in e.els() {
            self.scan(k, page, at, near);
        }
        if own {
            for r in &near.1 {
                if let Some(r) = self.refs.get_mut(r).filter(|r| r.near.len() < 200) {
                    r.near.extend(near.0.iter().cloned());
                }
            }
            *near = outer;
        }
    }

    /// The name of the note that this element is, if it is one.
    fn hit(&self, e: &El, page: &str) -> Option<String> {
        if !blocky(&e.name) || matches!(e.name.as_str(), "body" | "ul" | "ol" | "dl" | "table" | "thead" | "tbody" | "tr") {
            return None;
        }
        let known = |e: &El| e.attr("id").or(e.attr("name").filter(|_| e.name == "a")).map(|i| format!("{page}#{i}")).filter(|k| self.refs.contains_key(k));
        if let Some(k) = known(e) {
            return Some(k);
        }
        // The name is often on the number at its start.
        fn inner<'e>(e: &'e El, out: &mut Vec<&'e El>) -> bool {
            e.els().all(|k| {
                out.push(k);
                !blocky(&k.name) && inner(k, out)
            })
        }
        let mut all = Vec::new();
        if !matches!(e.name.as_str(), "p" | "li" | "dd" | "div" | "aside") || !inner(e, &mut all) {
            return None;
        }
        let mut hits = all.into_iter().filter_map(known);
        hits.next().filter(|_| hits.next().is_none())
    }

    /// Finds the notes on a page and keeps what they say.
    fn find_notes(&mut self, e: &El, page: &mut Page) {
        let kids: Vec<&El> = e.els().collect();
        for (i, k) in kids.iter().enumerate() {
            let Some(key) = self.hit(k, &page.href).filter(|key| !self.notes.contains_key(key)) else {
                self.find_notes(k, page);
                continue;
            };
            let Some(r) = self.refs.get(&key) else { continue };
            let later = self.ids.get(&key).is_some_and(|at| *at > r.at);
            let back = k.all("a").iter().any(|a| a.attr("href").and_then(|h| self.target(&page.href, h)).is_some_and(|t| r.near.contains(&t[1..])));
            let named = kind(k, &["footnote", "endnote", "rearnote", "doc-footnote", "doc-endnote", "note"]);
            let clear = r.typed || named || later && back || later && page.made && k.name == "div";
            let long = said(k).len();
            if !clear || !later && !named || long > MOST_NOTE * 3 {
                self.find_notes(k, page);
                continue;
            }
            // More paragraphs may follow before the next note begins.
            let more = kids[i + 1..].iter().take(5).position(|n| self.hit(n, &page.href).is_some()).filter(|n| k.name == "p" && kids[i + 1..i + 1 + n].iter().all(|p| p.name == "p")).unwrap_or(0);
            let (mark, near) = (r.marker.clone(), r.near.clone());
            let mut w = Walker::new(self, page, Some(near));
            for p in &kids[i..=i + more] {
                w.element(p, State::default());
            }
            w.flush(State::default());
            let mut blocks = w.out;
            strip_marker(&mut blocks, &mark);
            let long = words(&blocks).len();
            if long > 0 && long < MOST_NOTE {
                self.notes.insert(key, (blocks, more, long));
            }
        }
    }

    // ---- pictures ----

    fn picture(&mut self, href: &str) -> Option<usize> {
        if let Some(i) = self.found.get(href) {
            return *i;
        }
        let i = self.book.source.get(href).and_then(|f| self.keep(&f.bytes));
        self.found.insert(href.into(), i);
        i
    }

    fn keep(&mut self, bytes: &[u8]) -> Option<usize> {
        let mime = sniff(bytes)?;
        if mime == "image/svg+xml" && !safe_svg(bytes) {
            return None;
        }
        self.room = self.room.checked_sub(bytes.len())?;
        Some(self.doc.picture(bytes, mime))
    }

    // ---- all of it ----

    fn read(mut self) -> Result<Doc, String> {
        let spine = &self.book.spine;
        let mut total = 0;
        for (n, c) in spine.iter().enumerate() {
            let Some(page) = self.load(&c.href) else { continue };
            total += c.size.max(self.book.source.get(&c.href).map_or(0, |f| f.bytes.len() as u64)) as usize;
            if total > MOST_TEXT {
                return Err(tr(LARGE).into());
            }
            self.scan(page.body(), &c.href, &mut (n as u32, 0), &mut Default::default());
        }
        let wanted: HashSet<String> = self.refs.keys().filter_map(|k| k.split('#').next().map(String::from)).collect();
        for c in spine.iter().filter(|c| wanted.contains(&c.href)) {
            let Some(mut page) = self.load(&c.href) else { continue };
            let root = std::mem::take(&mut page.root);
            self.find_notes(root.find("body").unwrap_or(&root), &mut page);
        }

        if let Some(i) = self.book.cover.clone().and_then(|c| self.picture(&c)) {
            // A small one is a sign of the publisher, not a cover.
            self.doc.cover = drawn(&self.doc.pictures[i]).filter(|d| d.size.0 >= 200 && d.size.1 >= 200).map(|_| i);
        }
        let (mut upright, mut level) = ((0, 0), Vec::new());
        for c in spine {
            if c.aside && !self.linked.contains(&c.href) {
                continue;
            }
            let Some(mut page) = self.load(&c.href) else { continue };
            let root = std::mem::take(&mut page.root);
            let body = root.find("body").unwrap_or(&root);
            if !self.book.toc.is_empty() && self.is_contents(body, &c.href) {
                continue;
            }
            let marks = self.contents.remove(&c.href).unwrap_or_default();
            let made = page.made;
            let (mut sheet, mut looks) = (std::mem::take(&mut page.sheet), HashMap::new());
            // The way of the lines is on the page, or on what holds all of it.
            let holds: Vec<&El> = root.find("html").into_iter().chain([body]).chain(Some(body).filter(|b| b.els().count() == 1).and_then(|b| b.els().next())).collect();
            let down = holds.iter().filter_map(|e| look(&sheet, &mut looks, e, &e.name.to_lowercase()).vertical).next_back().unwrap_or(false);
            page.sheet = std::mem::take(&mut sheet);
            let letters = said(body).chars().count();
            if down {
                upright.0 += letters;
            }
            upright.1 += letters;

            let mut w = Walker::new(&mut self, &mut page, None);
            w.anchors.push(c.href.clone());
            w.marks.extend(marks.into_iter().map(|(t, d)| (0, t, d)));
            w.element(body, State::default());
            let (mut blocks, marks, anchors) = w.finish();
            level.extend(anchors);
            let turn = marks.iter().any(|m| m.0 == 0) || matches!(blocks.first(), Some(Block::Heading(..)));
            headings(&mut blocks, marks);
            // The cover is not a page of the text as well.
            if self.doc.cover.is_some() && !self.doc.blocks.iter().any(|b| !matches!(b, Block::PageBreak)) {
                let cover = self.doc.cover;
                if let Some(i) = blocks.iter().position(|b| matches!(b, Block::Picture(s) if Some(s.picture) == cover)) {
                    blocks.remove(i);
                }
                if blocks.iter().all(|b| matches!(b, Block::Heading(_, t) if cover_word(&plain(t))) || matches!(b, Block::PageBreak | Block::Rule)) {
                    blocks.clear();
                }
            }
            while matches!(blocks.last(), Some(Block::PageBreak | Block::Rule)) || matches!(blocks.last(), Some(Block::Para(t, _)) if t.is_empty()) {
                blocks.pop();
            }
            if blocks.is_empty() {
                continue;
            }
            // Long texts are cut into files anywhere, and that's no new page.
            let joined = !turn && (made || c.href.contains("_split_"));
            if !joined && !matches!(self.doc.blocks.last(), None | Some(Block::PageBreak)) {
                self.doc.blocks.push(Block::PageBreak);
            }
            self.doc.blocks.append(&mut blocks);
        }
        let mut doc = self.doc;
        doc.vertical |= upright.0 * 2 > upright.1;
        if let Some(Block::Para(t, _) | Block::Heading(_, t)) = doc.blocks.iter_mut().rev().find(|b| matches!(b, Block::Para(..) | Block::Heading(..))) {
            t.extend(level.into_iter().map(Inline::Anchor));
        }
        levels(&mut doc.blocks);
        tidy(&mut doc.blocks);
        // A text from Aozora Bunko has its title and author at the start, which the shelf took.
        if self.book.vertical && !doc.meta.author.is_empty() && !doc.blocks.iter().take(5).any(|b| words(std::slice::from_ref(b)).contains(&doc.meta.title)) {
            let t = |t: &str| vec![Inline::Text(t.into(), Style::default())];
            doc.blocks.splice(0..0, [Block::Heading(1, t(&doc.meta.title)), Block::Para(t(&doc.meta.author), Align::End)]);
        }
        if doc.blocks.is_empty() && doc.cover.is_none() {
            return Err(tr("There is nothing in this book that can be converted.").into());
        }
        Ok(doc)
    }

    /// A page that lists the chapters. Every document gets a list of its own from the headings.
    fn is_contents(&self, body: &El, page: &str) -> bool {
        let inside: Vec<&El> = body.all("a").into_iter().filter(|a| a.attr("href").and_then(|h| self.target(page, h)).is_some_and(|t| t.starts_with('#') && !t.starts_with(&format!("#{page}#")))).collect();
        let count = |e: &El| said(e).chars().filter(|c| c.is_alphanumeric()).count();
        let linked: usize = inside.iter().map(|a| count(a)).sum();
        inside.len() > 2 && linked * 10 >= count(body) * 8 && !inside.iter().all(|a| marker(&said(a)).is_some())
    }
}

fn cover_word(t: &str) -> bool {
    matches!(bare(t).as_str(), "cover" | "coverpage" | "coverimage" | "titlepage" | "copyright" | "copyrightpage" | "contents" | "tableofcontents" | "start" | "beginning" | "表紙" | "カバー" | "目次" | "扉" | "本扉" | "奥付" | "обложка" | "couverture" | "titel" | "umschlag" | "")
}

/// Takes the number off the start of a note: the note gets one anyway.
fn strip_marker(blocks: &mut Vec<Block>, mark: &str) {
    // A title that is only the number (FB2).
    while matches!(blocks.first(), Some(Block::Heading(_, t) | Block::Para(t, _)) if blocks.len() > 1 && (blank(t) || marker(&plain(t)).is_some_and(|m| bare(&m) == bare(mark) || m == mark))) {
        blocks.remove(0);
    }
    if let Some(Block::List(..)) = blocks.first() {
        if let [Block::List(_, items)] = &mut blocks[..] {
            if items.len() == 1 {
                *blocks = items.remove(0);
            }
        }
    }
    let Some(Block::Para(t, _)) = blocks.first_mut() else { return };
    let mut left = mark.to_string();
    let mut i = 0;
    while i < t.len() {
        match &mut t[i] {
            Inline::Anchor(_) => i += 1,
            Inline::Text(s, _) => {
                let mut rest = s.trim_start_matches(|c: char| c.is_whitespace() || "[(（［〔【^".contains(c));
                if let Some(r) = rest.strip_prefix(left.as_str()).filter(|r| left.is_empty() || !r.starts_with(char::is_alphanumeric) || mark.chars().all(|c| !c.is_alphanumeric())) {
                    rest = r.trim_start_matches(|c: char| c.is_whitespace() || "]）］〕】).:,：、．".contains(c));
                    left.clear();
                    *s = rest.to_string();
                    if s.is_empty() {
                        t.remove(i);
                        continue;
                    }
                }
                break;
            }
            _ => break,
        }
    }
}

/// Makes headings of what the contents name. They get ten times their own level on top, for
/// `levels`.
fn headings(b: &mut Vec<Block>, marks: Vec<(usize, String, u8)>) {
    let (mut from, mut more) = (0usize, 0isize);
    let ends: Vec<usize> = marks.iter().map(|m| marks.iter().map(|n| n.0).filter(|n| *n > m.0).min().unwrap_or(usize::MAX)).collect();
    for ((at, title, depth), end) in marks.into_iter().zip(ends) {
        let i = from.max(at.saturating_add_signed(more)).min(b.len());
        let end = end.saturating_add_signed(more).clamp(i, b.len());
        let (level, key) = (depth.min(5) + 1, bare(&title));
        let text = |b: &Block| match b {
            Block::Heading(_, t) | Block::Para(t, _) => Some(bare(&plain(t))).filter(|t| !t.is_empty()),
            _ => None,
        };
        let j = (i..end.min(i + 6)).find(|j| text(&b[*j]).is_some() || !matches!(b[*j], Block::Picture(_) | Block::Rule | Block::PageBreak | Block::Para(..)));
        let mut take = 0;
        if let Some(j) = j {
            // It may be spread over several lines, such as "1" and "The Ferry".
            let (mut all, mut best) = (String::new(), 0);
            for k in j..end.min(j + 4) {
                let Some(t) = text(&b[k]).filter(|t| t.len() < 400) else { break };
                all += &t;
                if all == key || all.ends_with(&key) && all.len() - key.len() <= 24 && !key.is_empty() {
                    best = k + 1 - j;
                    break;
                }
            }
            let one = text(&b[j]).unwrap_or_default();
            take = match &b[j] {
                _ if best > 0 => best,
                Block::Heading(..) => 1,
                Block::Para(..) if one.len() < 200 && !key.is_empty() && (key.starts_with(&one) || one.contains(&key) && one.len() < key.len() * 3) => 1,
                _ => 0,
            };
            if take > 0 {
                let tag = (j..j + take).find_map(|k| if let Block::Heading(n, _) = b[k] { Some(n % 10) } else { None }).unwrap_or(level);
                let mut line = Vec::new();
                for b in b.drain(j..j + take) {
                    if let Block::Heading(_, mut t) | Block::Para(mut t, _) = b {
                        unbold(&mut t);
                        if !line.is_empty() {
                            line.push(Inline::Break);
                        }
                        line.append(&mut t);
                    }
                }
                b.insert(j, Block::Heading(tag * 10 + level, line));
                more -= take as isize - 1;
                from = j + 1;
            }
        }
        if take == 0 {
            // A heading close by will be it.
            if let Some(k) = (i..end.min(i + 5)).find(|k| matches!(b[*k], Block::Heading(n, _) if n < 10)) {
                if let Block::Heading(n, _) = &mut b[k] {
                    *n = *n * 10 + level;
                }
                from = k + 1;
            } else if !cover_word(&title) && i < b.len() {
                b.insert(i, Block::Heading(level * 11, vec![Inline::Text(title, Style::default())]));
                more += 1;
                from = i + 1;
            }
        }
    }
}

fn unbold(t: &mut [Inline]) {
    for i in t {
        match i {
            Inline::Text(_, s) => s.bold = false,
            Inline::Link(_, t) | Inline::Ruby(t, _) => unbold(t),
            _ => {}
        }
    }
}

/// Headings that the contents don't name go below the last one they do.
fn levels(blocks: &mut [Block]) {
    let mut last = None;
    for b in blocks {
        if let Block::Heading(n, _) = b {
            if *n >= 10 {
                last = Some((*n / 10, *n % 10));
                *n %= 10;
            } else if let Some((tag, level)) = last {
                *n = (*n + level).saturating_sub(tag).clamp((level + 1).min(6), 6);
            }
        }
    }
}

/// Short names for the places that links lead to. Other anchors go, and links to nowhere become
/// plain text.
fn tidy(blocks: &mut Vec<Block>) {
    fn inline(t: &mut Vec<Inline>, f: &mut dyn FnMut(&mut Vec<Inline>)) {
        f(t);
        for i in t {
            match i {
                Inline::Link(_, t) | Inline::Ruby(t, _) => inline(t, f),
                Inline::Note(b) => walk(b, f),
                _ => {}
            }
        }
    }
    fn walk(blocks: &mut [Block], f: &mut dyn FnMut(&mut Vec<Inline>)) {
        for b in blocks {
            match b {
                Block::Heading(_, t) | Block::Para(t, _) => inline(t, f),
                Block::Quote(b) => walk(b, f),
                Block::List(_, i) => i.iter_mut().for_each(|i| walk(i, f)),
                Block::Table(t) => t.rows.iter_mut().flatten().for_each(|c| walk(&mut c.blocks, f)),
                _ => {}
            }
        }
    }
    let mut there = HashSet::new();
    walk(blocks, &mut |t| there.extend(t.iter().filter_map(|i| if let Inline::Anchor(a) = i { Some(a.clone()) } else { None })));
    let mut names: HashMap<String, String> = HashMap::new();
    walk(blocks, &mut |t| {
        let mut out = Vec::with_capacity(t.len());
        for i in t.drain(..) {
            match i {
                Inline::Link(to, inner) if to.starts_with('#') => {
                    // The place, or at least the page it is on.
                    let place = [&to[1..], to[1..].split('#').next().unwrap_or("")].into_iter().find(|p| there.contains(*p));
                    match place {
                        Some(p) => {
                            let n = names.len() + 1;
                            let name = names.entry(p.to_string()).or_insert_with(|| format!("p{n}"));
                            out.push(Inline::Link(format!("#{name}"), inner));
                        }
                        None => out.extend(inner),
                    }
                }
                i => out.push(i),
            }
        }
        *t = out;
    });
    let mut seen = HashSet::new();
    walk(blocks, &mut |t| {
        t.retain_mut(|i| match i {
            Inline::Anchor(a) => match names.get(a).filter(|n| seen.insert(n.to_string())) {
                Some(n) => {
                    *a = n.clone();
                    true
                }
                None => false,
            },
            _ => true,
        })
    });
}

// ---- from elements to blocks -----------------------------------------------------------------------------

#[derive(Clone, Default)]
struct State {
    style: Style,
    align: Align,
    link: Option<Rc<str>>,
}

struct Walker<'r, 'a> {
    r: &'r mut Reader<'a>,
    page: &'r mut Page,
    /// In a note: the places that the way back leads to.
    near: Option<HashSet<String>>,
    out: Vec<Block>,
    /// The paragraph so far, with the link each piece is in.
    line: Vec<(Inline, Option<Rc<str>>)>,
    /// White space that comes next, and whether it has a new line in it.
    gap: Option<bool>,
    last: char,
    head: Option<u8>,
    /// Names that still need a paragraph to stand in.
    anchors: Vec<String>,
    marks: Vec<(usize, String, u8)>,
    /// How many lists, tables and quotes we are in, and how many blocks there were before them.
    deep: usize,
    outer: usize,
    /// The space above what comes next, and above each paragraph.
    top: f32,
    tops: Vec<(usize, f32)>,
    /// How many blocks there were when a note was last left out.
    left_out: Option<usize>,
}

fn wide(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}' | '—' | '…' | '‥')
}

impl<'r, 'a> Walker<'r, 'a> {
    fn new(r: &'r mut Reader<'a>, page: &'r mut Page, near: Option<HashSet<String>>) -> Self {
        Self { r, page, near, out: Vec::new(), line: Vec::new(), gap: None, last: '\n', head: None, anchors: Vec::new(), marks: Vec::new(), deep: 0, outer: 0, top: 0.0, tops: Vec::new(), left_out: None }
    }

    // ---- lines ----

    fn text(&mut self, t: &str, s: &State) {
        let mut now = String::new();
        for c in letters(t).chars() {
            if matches!(c, ' ' | '\n' | '\r' | '\t' | '\x0c') {
                self.gap = Some(c == '\n' || self.gap == Some(true));
                continue;
            }
            if c.is_control() || c == '\u{feff}' {
                continue;
            }
            if let Some(new) = self.gap.take() {
                // No space where a Japanese line was broken.
                if self.last != '\n' && !(new && wide(self.last) && wide(c)) {
                    if now.is_empty() { self.space(s) } else { now.push(' ') }
                }
            }
            now.push(c);
            self.last = c;
        }
        self.put(now, s);
    }

    fn put(&mut self, t: String, s: &State) {
        if t.is_empty() {
            return;
        }
        match self.line.last_mut() {
            Some((Inline::Text(old, style), link)) if *style == s.style && *link == s.link => old.push_str(&t),
            _ => self.line.push((Inline::Text(t, s.style), s.link.clone())),
        }
    }

    /// A space between two words, which is no part of a link or of a word that looks different.
    fn space(&mut self, s: &State) {
        let bare = |t: &Style, link: &Option<Rc<str>>| link.is_none() && *t == Style::default();
        match self.line.last_mut() {
            Some((Inline::Text(t, style), link)) if *style == s.style && *link == s.link || bare(style, link) => t.push(' '),
            _ => self.put(" ".into(), &State::default()),
        }
    }

    /// Something that isn't text, in the line.
    fn add(&mut self, i: Inline, s: &State) {
        if !matches!(i, Inline::Break | Inline::Anchor(_)) {
            if self.gap.take().is_some() && self.last != '\n' {
                self.space(s);
            }
            self.last = 'x';
        }
        self.line.push((i, s.link.clone()));
    }

    fn line_break(&mut self, s: &State) {
        self.add(Inline::Break, s);
        (self.gap, self.last) = (None, '\n');
    }

    /// Ends the paragraph.
    fn flush(&mut self, s: State) {
        let line = std::mem::take(&mut self.line);
        (self.gap, self.last) = (None, '\n');
        if line.is_empty() {
            return;
        }
        let empty = |i: &Inline| matches!(i, Inline::Break | Inline::Anchor(_)) || matches!(i, Inline::Text(t, _) if t.trim().is_empty());
        if line.iter().all(|i| empty(&i.0)) {
            let gap = line.iter().any(|i| !matches!(i.0, Inline::Anchor(_)));
            self.anchors.extend(line.into_iter().filter_map(|i| if let Inline::Anchor(a) = i.0 { Some(a) } else { None }));
            // An empty line on purpose.
            if gap && self.head.is_none() && matches!(self.out.last(), Some(Block::Para(t, _)) if !t.is_empty()) {
                self.out.push(Block::Para(Vec::new(), Align::Start));
            }
            return;
        }
        let top = std::mem::take(&mut self.top);
        // Nothing but pictures.
        if self.head.is_none() && line.iter().all(|i| empty(&i.0) || matches!(i.0, Inline::Picture(_))) {
            for (i, _) in line {
                match i {
                    Inline::Picture(p) => self.out.push(Block::Picture(p)),
                    Inline::Anchor(a) => self.anchors.push(a),
                    _ => {}
                }
            }
            return;
        }
        let mut t: Vec<Inline> = self.anchors.drain(..).map(Inline::Anchor).collect();
        let mut link: Option<(Rc<str>, Vec<Inline>)> = None;
        for (i, to) in line {
            if link.as_ref().map(|l| &l.0) != to.as_ref() {
                t.extend(link.take().map(|(to, inner)| Inline::Link(to.to_string(), inner)));
                link = to.map(|to| (to, Vec::new()));
            }
            match &mut link {
                Some(l) => l.1.push(i),
                None => t.push(i),
            }
        }
        t.extend(link.map(|(to, inner)| Inline::Link(to.to_string(), inner)));
        while matches!(t.last(), Some(Inline::Break)) {
            t.pop();
        }
        let said: String = plain(&t).split_whitespace().collect();
        let count = said.chars().count();
        // Stars between two scenes.
        if count > 0 && count < 16 && said.chars().all(|c| "*＊⁂✻✽❦~～#•◇◆☆★○●◯※=＝_・·-–—―─".contains(c)) && (s.align == Align::Center || self.head.is_some() || count > 2 && said.contains(['*', '＊', '◇', '◆', '☆', '★', '•', '#', '~'])) && !t.iter().any(|i| matches!(i, Inline::Note(_) | Inline::Picture(_))) {
            self.anchors.extend(t.into_iter().filter_map(|i| if let Inline::Anchor(a) = i { Some(a) } else { None }));
            return self.rule();
        }
        match self.head {
            Some(n) => {
                unbold(&mut t);
                self.out.push(Block::Heading(n, t));
            }
            None => {
                if self.deep == 0 {
                    self.tops.push((self.out.len(), top));
                }
                self.out.push(Block::Para(t, s.align));
            }
        }
    }

    fn rule(&mut self) {
        while matches!(self.out.last(), Some(Block::Para(t, _)) if t.is_empty()) {
            self.out.pop();
        }
        // Under a heading it's only an ornament.
        if !matches!(self.out.last(), None | Some(Block::Rule | Block::Heading(..) | Block::PageBreak)) {
            self.out.push(Block::Rule);
        }
    }

    /// The end of the page: scenes that are set apart by space alone get an empty line.
    fn finish(mut self) -> (Vec<Block>, Vec<(usize, String, u8)>, Vec<String>) {
        self.flush(State::default());
        if self.left_out == Some(self.out.len()) {
            while matches!(self.out.last(), Some(Block::Heading(..) | Block::Rule | Block::PageBreak)) && self.out.len() > 1 || matches!(&self.out[..], [Block::Heading(..)]) {
                self.out.pop();
            }
        }
        let len = self.out.len();
        let mut marks: Vec<_> = self.marks.into_iter().filter(|m| m.0 < len).collect();
        let paras = self.tops.len();
        let mut tops: Vec<f32> = self.tops.iter().map(|t| t.1).collect();
        tops.sort_by(f32::total_cmp);
        let usual = tops.get(tops.len() / 2).copied().unwrap_or(0.0);
        let far: Vec<usize> = self.tops.iter().filter(|(i, t)| *t >= usual + 0.9 && *i > 0 && matches!(&self.out[i - 1..=*i], [Block::Para(a, Align::Start), Block::Para(_, Align::Start)] if !a.is_empty())).map(|t| t.0).collect();
        let empty = self.out.iter().filter(|b| matches!(b, Block::Para(t, _) if t.is_empty())).count();
        // An empty line between any two paragraphs says nothing.
        if empty * 3 > paras && paras > 3 {
            let mut before = vec![0; len + 1];
            for i in 0..len {
                before[i + 1] = before[i] + usize::from(matches!(&self.out[i], Block::Para(t, _) if t.is_empty()));
            }
            marks.iter_mut().for_each(|m| m.0 -= before[m.0]);
            self.out.retain(|b| !matches!(b, Block::Para(t, _) if t.is_empty()));
        } else if far.len() * 4 < paras {
            for (n, i) in far.into_iter().enumerate() {
                self.out.insert(i + n, Block::Para(Vec::new(), Align::Start));
                marks.iter_mut().filter(|m| m.0 >= i + n).for_each(|m| m.0 += 1);
            }
        }
        (self.out, marks, self.anchors)
    }

    /// What is inside a list item, a cell or a quote.
    fn nested(&mut self, s: State, f: impl FnOnce(&mut Self, State)) -> Vec<Block> {
        self.flush(s.clone());
        if self.deep == 0 {
            self.outer = self.out.len();
        }
        let (out, head) = (std::mem::take(&mut self.out), self.head.take());
        self.deep += 1;
        f(self, s.clone());
        self.flush(s);
        self.deep -= 1;
        self.head = head;
        let mut inner = std::mem::replace(&mut self.out, out);
        while matches!(inner.last(), Some(Block::Para(t, _)) if t.is_empty()) {
            inner.pop();
        }
        inner
    }

    // ---- elements ----

    fn kids(&mut self, e: &El, s: &State) {
        let mut skip = 0;
        for k in &e.kids {
            match k {
                Node::Text(t) => self.text(t, s),
                Node::El(e) => {
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    // Notes are where they are mentioned now.
                    if self.near.is_none() {
                        if let Some(n) = self.r.hit(e, &self.page.href).and_then(|k| self.r.notes.get(&k)) {
                            skip = n.1;
                            self.flush(s.clone());
                            self.left_out = Some(self.out.len());
                            continue;
                        }
                    }
                    self.element(e, s.clone());
                }
            }
        }
    }

    fn element(&mut self, e: &El, mut s: State) {
        let name = e.name.to_lowercase();
        if skipped(&name) || e.attr("hidden").is_some() && name == "nav" || name == "nav" && kind(e, &["landmarks", "page-list", "lot", "loi"]) {
            return;
        }
        let l = look(&self.page.sheet, &mut self.page.looks, e, &name);
        if let Some(id) = e.attr("id").or(e.attr("name").filter(|_| name == "a")) {
            let key = format!("{}#{id}", self.page.href);
            if self.near.is_none() {
                let at = if self.deep > 0 { self.outer } else { self.out.len() };
                if let Some(m) = self.r.contents.remove(&key) {
                    self.marks.extend(m.into_iter().map(|(t, d)| (at, t, d)));
                }
            }
            if self.r.ids.contains_key(&key) {
                if self.line.is_empty() || blocky(&name) { self.anchors.push(key) } else { self.add(Inline::Anchor(key), &s) }
            }
        }
        if l.hidden {
            return;
        }
        let heading = match name.as_bytes() {
            [b'h', n @ b'1'..=b'6'] => Some(n - b'0'),
            // The title of a section in an FB2.
            b"div" if self.page.made && e.attr("class").is_some_and(|c| c.starts_with("title h")) => e.attr("class").and_then(|c| c.bytes().last()).map(|b| (b - b'0').clamp(1, 6)),
            _ => None,
        };
        if blocky(&name) {
            // Lines in a heading belong together.
            if self.head.is_some() {
                if !matches!(self.line.last(), None | Some((Inline::Break, _))) {
                    self.line_break(&s);
                }
            } else {
                self.flush(s.clone());
            }
            if l.turn && self.deep == 0 && self.head.is_none() && !matches!(self.out.last(), None | Some(Block::PageBreak)) {
                self.out.push(Block::PageBreak);
            }
            self.top = self.top.max(l.top.or(e.attr("height").filter(|_| name == "p").and_then(length).map(|h| h / 12.0)).unwrap_or(0.0));
            s.align = match e.attr("align").unwrap_or("").to_lowercase().as_str() {
                "center" => Align::Center,
                "right" => Align::End,
                "left" | "justify" => Align::Start,
                _ if name == "center" || name == "figcaption" => Align::Center,
                _ => l.align.unwrap_or(s.align),
            };
        }
        let st = &mut s.style;
        if heading.is_none() {
            st.bold = l.bold.unwrap_or(st.bold || matches!(name.as_str(), "b" | "strong"));
        }
        st.italic = l.italic.unwrap_or(st.italic || matches!(name.as_str(), "i" | "em" | "cite" | "dfn" | "var"));
        st.strike = st.strike || l.strike.unwrap_or(matches!(name.as_str(), "s" | "del" | "strike"));
        st.raised = st.raised || l.raised || name == "sup";
        st.lowered = !st.raised && (st.lowered || l.lowered || name == "sub");
        st.code |= matches!(name.as_str(), "code" | "tt" | "kbd" | "samp");
        if name != "a" {
            st.under = st.under || l.under.unwrap_or(matches!(name.as_str(), "u" | "ins"));
            if !blocky(&name) {
                st.color = l.color.or(e.attr("color").filter(|_| name == "font").and_then(|c| color(&c.to_lowercase()))).or(st.color);
            }
        }
        match name.as_str() {
            // Where a page isn't valid, what follows ends up in here.
            "br" => {
                self.line_break(&s);
                self.kids(e, &s);
            }
            "hr" => {
                self.rule();
                self.kids(e, &s);
            }
            "img" | "image" => {
                self.img(e, &l, &s);
                self.kids(e, &s);
            }
            "svg" => self.drawing(e, &s),
            "math" => {
                let alt = e.attr("altimg").map(String::from).and_then(|i| self.source(&i));
                match (alt, e.attr("alttext").filter(|t| !t.contains('\\') && !t.is_empty())) {
                    (Some(picture), _) => self.add(Inline::Picture(Shown { picture, ..Default::default() }), &s),
                    (None, Some(t)) => self.text(t, &s),
                    _ => e.els().filter(|k| k.name != "annotation").for_each(|k| self.kids(k, &s)),
                }
            }
            "ruby" => self.ruby(e, &s),
            "a" => self.link(e, s),
            "pre" if self.head.is_none() => {
                let mut t = String::new();
                raw(e, &mut t);
                let t = t.trim_matches(['\n', '\r']);
                if !t.trim().is_empty() {
                    self.out.push(Block::Code(t.to_string()));
                }
            }
            "blockquote" | "dd" if self.head.is_none() => {
                let inner = self.nested(s, |w, s| w.kids(e, &s));
                if !inner.is_empty() {
                    self.out.push(Block::Quote(inner));
                }
            }
            "ul" | "ol" | "menu" if self.head.is_none() => self.list(e, l.bare, s),
            "table" if self.head.is_none() => self.table(e, s),
            _ => {
                let was = self.head;
                self.head = self.head.or(heading);
                self.kids(e, &s);
                if blocky(&name) {
                    if was.is_none() {
                        self.flush(s);
                    } else if !matches!(self.line.last(), None | Some((Inline::Break, _))) {
                        self.line_break(&s);
                    }
                }
                self.head = was;
                if l.turn_after && self.deep == 0 && was.is_none() && blocky(&name) && !matches!(self.out.last(), None | Some(Block::PageBreak)) {
                    self.out.push(Block::PageBreak);
                }
            }
        }
    }

    fn link(&mut self, e: &El, mut s: State) {
        let to = e.attr("href").and_then(|h| self.r.target(&self.page.href, h));
        if let Some(key) = to.as_deref().and_then(|t| t.strip_prefix('#')) {
            if let Some(near) = &self.near {
                // The way back from a note.
                if near.contains(key) && (said(e).trim().chars().count() < 9 || kind(e, &["doc-backlink", "backlink"])) {
                    return;
                }
            } else if let Some((note, _, long)) = self.r.notes.get(key).filter(|n| self.r.noted + n.2 < MOST_NOTES && (marker(&said(e)).is_some() || kind(e, &["noteref", "doc-noteref"]))) {
                self.r.noted += long + 100;
                let note = note.clone();
                // It follows the word without a space.
                self.gap = None;
                s.style.raised = false;
                // Where the number had brackets around it.
                if let Some((Inline::Text(t, _), _)) = self.line.last_mut() {
                    if let Some(r) = t.strip_suffix(['[', '［']) {
                        *t = r.to_string();
                    }
                }
                return self.add(Inline::Note(note), &State { link: None, ..s });
            }
        }
        s.link = s.link.or(to.map(Rc::from));
        self.kids(e, &s);
    }

    fn source(&mut self, src: &str) -> Option<usize> {
        if let Some(data) = src.strip_prefix("data:") {
            let (head, data) = data.split_once(',')?;
            return if head.ends_with(";base64") && data.len() < 64 << 20 { self.r.keep(&crate::books::text::base64(data)?) } else { None };
        }
        if src.is_empty() || src.contains("://") {
            return None;
        }
        let href = resolve(&self.page.href, &unquote(src));
        self.r.picture(&href)
    }

    fn img(&mut self, e: &El, l: &Look, s: &State) {
        let alt: String = letters(e.attr("alt").unwrap_or("")).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(1000).collect();
        let Some(picture) = e.attr("src").or(e.attr("href")).map(String::from).and_then(|i| self.source(&i)) else { return };
        let given = |css: Option<f32>, name: &str| css.or_else(|| e.attr(name).and_then(length)).filter(|n| *n >= 1.0);
        let letter = e.attr("class").is_some_and(|c| c.to_lowercase().contains("gaiji"));
        let width = given(l.width, "width").or_else(|| {
            let h = given(l.height, "height").or(letter.then_some(12.0))?;
            let (w, tall) = drawn(&self.r.doc.pictures[picture])?.size;
            Some(h * w as f32 / tall as f32)
        });
        self.add(Inline::Picture(Shown { picture, alt: if alt.contains(".jpg") || alt.contains(".png") { String::new() } else { alt }, width }), s);
    }

    /// A picture in a drawing, as covers often are, or a real drawing.
    fn drawing(&mut self, e: &El, s: &State) {
        let inside = e.all("image");
        if !inside.is_empty() {
            for i in inside {
                if let Some(picture) = i.attr("href").map(String::from).and_then(|h| self.source(&h)) {
                    self.add(Inline::Picture(Shown { picture, ..Default::default() }), s);
                }
            }
            return;
        }
        fn write(e: &El, out: &mut String) {
            let tag: String = e.name.chars().filter(|c| c.is_alphanumeric() || *c == '-').collect();
            *out += &format!("<{tag}");
            let mut seen = HashSet::new();
            for (k, v) in e.attrs.iter().filter(|(k, _)| *k != "xmlns" && !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '-')) {
                if seen.insert(k) && !v.starts_with("http://www.w3.org/") {
                    *out += &format!(" {k}=\"{}\"", escape(v));
                }
            }
            if e.name == "svg" {
                *out += " xmlns=\"http://www.w3.org/2000/svg\"";
            }
            out.push('>');
            for k in &e.kids {
                match k {
                    Node::Text(t) => *out += &escape(t),
                    Node::El(e) => write(e, out),
                }
            }
            *out += &format!("</{tag}>");
        }
        let mut out = String::new();
        write(e, &mut out);
        if let Some(picture) = self.r.keep(out.as_bytes()) {
            self.add(Inline::Picture(Shown { picture, alt: e.child("title").map(|t| t.text()).unwrap_or_default(), width: None }), s);
        }
    }

    fn ruby(&mut self, e: &El, s: &State) {
        // Words and readings in turn. Several words may come first, then all their readings.
        let (mut bases, mut tops): (Vec<Vec<Inline>>, Vec<String>) = (Vec::new(), Vec::new());
        let mut all = Vec::new();
        let mut kids: Vec<&Node> = e.kids.iter().collect();
        // <rtc> holds readings.
        if !e.els().any(|k| k.name == "rt") {
            kids = e.kids.iter().flat_map(|k| if let Node::El(x) = k { if x.name == "rtc" && x.child("rt").is_some() { x.kids.iter().collect() } else { vec![k] } } else { vec![k] }).collect();
        }
        for k in kids {
            match k {
                Node::El(r) if r.name == "rt" => tops.push(letters(&r.text()).replace(' ', "")),
                Node::El(r) if matches!(r.name.as_str(), "rp" | "rtc") => {}
                Node::Text(t) if t.trim().is_empty() => {}
                k => {
                    if !tops.is_empty() {
                        all.push((std::mem::take(&mut bases), std::mem::take(&mut tops)));
                    }
                    let (line, last) = (std::mem::take(&mut self.line), self.last);
                    let gap = self.gap.take();
                    self.last = '\n';
                    match k {
                        Node::Text(t) => self.text(t.trim(), s),
                        Node::El(e) => self.element(e, s.clone()),
                    }
                    let made: Vec<Inline> = std::mem::replace(&mut self.line, line).into_iter().map(|i| i.0).filter(|i| !matches!(i, Inline::Break)).collect();
                    (self.last, self.gap) = (last, gap);
                    if matches!(k, Node::El(e) if e.name == "rb") || bases.is_empty() {
                        bases.push(made);
                    } else if let Some(b) = bases.last_mut() {
                        b.extend(made);
                    }
                }
            }
        }
        all.push((bases, tops));
        for (bases, tops) in all {
            let pairs: Vec<(Vec<Inline>, String)> = if bases.len() == tops.len() { bases.into_iter().zip(tops).collect() } else { vec![(bases.concat(), tops.concat())] };
            for (base, top) in pairs {
                match base.as_slice() {
                    [] => {}
                    _ if top.is_empty() => base.into_iter().for_each(|b| self.add(b, s)),
                    _ => self.add(Inline::Ruby(base, top), s),
                }
                self.last = '漢';
            }
        }
    }

    fn list(&mut self, e: &El, bare: bool, s: State) {
        let mut items: Vec<Vec<Block>> = Vec::new();
        for k in &e.kids {
            let item = match k {
                Node::Text(t) if t.trim().is_empty() => continue,
                // Notes that are shown elsewhere now.
                Node::El(li) if self.near.is_none() && self.r.hit(li, &self.page.href).is_some_and(|k| self.r.notes.contains_key(&k)) => {
                    let at = if self.deep > 0 { self.outer } else { self.out.len() };
                    self.left_out = Some(at).filter(|_| items.is_empty());
                    continue;
                }
                Node::El(li) if li.name.eq_ignore_ascii_case("li") => self.nested(s.clone(), |w, s| w.element(li, s)),
                Node::Text(t) => self.nested(s.clone(), |w, s| w.text(t, &s)),
                Node::El(x) => {
                    // A list in a list that isn't in an item.
                    let mut more = self.nested(s.clone(), |w, s| w.element(x, s));
                    if let Some(i) = items.last_mut() {
                        i.append(&mut more);
                        continue;
                    }
                    more
                }
            };
            if !item.is_empty() {
                items.push(item);
            }
        }
        if items.is_empty() {
            return;
        }
        self.left_out = None;
        if bare {
            return self.out.extend(items.into_iter().flatten());
        }
        let start = e.attr("start").and_then(|n| n.trim().parse().ok()).unwrap_or(1);
        self.out.push(Block::List((e.name.eq_ignore_ascii_case("ol")).then_some(start), items));
    }

    fn table(&mut self, e: &El, s: State) {
        let (mut rows, mut head, mut heads) = (Vec::new(), 0, true);
        let mut trs: Vec<(&El, bool)> = Vec::new();
        for k in e.els() {
            match k.name.to_lowercase().as_str() {
                "tr" => trs.push((k, false)),
                "thead" | "tbody" | "tfoot" => trs.extend(k.els().filter(|r| r.name.eq_ignore_ascii_case("tr")).map(|r| (r, k.name.eq_ignore_ascii_case("thead")))),
                "caption" => self.element(k, State { align: Align::Center, ..s.clone() }),
                _ => {}
            }
        }
        let s = State { align: Align::Start, ..s };
        for (tr, top) in trs {
            let mut row = Vec::new();
            let cells = || tr.els().filter(|c| c.name.eq_ignore_ascii_case("td") || c.name.eq_ignore_ascii_case("th"));
            heads &= top || cells().next().is_some() && cells().all(|c| c.name.eq_ignore_ascii_case("th"));
            for c in cells() {
                let span = |n: &str| c.attr(n).and_then(|v| v.trim().parse::<u16>().ok()).unwrap_or(1).clamp(1, 1000);
                let blocks = self.nested(s.clone(), |w, s| w.element(c, s));
                row.push(Cell { blocks, across: span("colspan"), down: span("rowspan") });
            }
            if row.is_empty() {
                continue;
            }
            rows.push(row);
            head += usize::from(heads);
        }
        // One cell is a frame, not a table.
        if rows.len() == 1 && rows[0].len() == 1 {
            return self.out.extend(rows.remove(0).remove(0).blocks);
        }
        if rows.iter().flatten().any(|c| !c.blocks.is_empty()) {
            if head == rows.len() {
                head = 0;
            }
            self.out.push(Block::Table(Table { head, rows }));
        }
    }
}

/// The text of a <pre>, every line as it is.
fn raw(e: &El, out: &mut String) {
    for k in &e.kids {
        match k {
            Node::Text(t) => out.push_str(&letters(t)),
            Node::El(e) if e.name == "br" => {
                out.push('\n');
                raw(e, out);
            }
            Node::El(e) if skipped(&e.name) => {}
            Node::El(e) => raw(e, out),
        }
    }
}

/// Letters by name that `xml` doesn't know.
fn letters(t: &str) -> std::borrow::Cow<'_, str> {
    // From 160 on, in order.
    const FIRST: &str = "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg macr deg plusmn sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 iquest Agrave Aacute Acirc Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave Iacute Icirc Iuml ETH Ntilde Ograve Oacute Ocirc Otilde Ouml times Oslash Ugrave Uacute Ucirc Uuml Yacute THORN szlig agrave aacute acirc atilde auml aring aelig ccedil egrave eacute ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml divide oslash ugrave uacute ucirc uuml yacute thorn yuml";
    const MORE: &[(&str, &str)] = &[
        ("OElig", "Œ"), ("oelig", "œ"), ("Scaron", "Š"), ("scaron", "š"), ("Yuml", "Ÿ"), ("fnof", "ƒ"), ("circ", "ˆ"), ("tilde", "˜"),
        ("Alpha", "Α"), ("Beta", "Β"), ("Gamma", "Γ"), ("Delta", "Δ"), ("Epsilon", "Ε"), ("Zeta", "Ζ"), ("Eta", "Η"), ("Theta", "Θ"), ("Iota", "Ι"), ("Kappa", "Κ"), ("Lambda", "Λ"), ("Mu", "Μ"), ("Nu", "Ν"), ("Xi", "Ξ"), ("Omicron", "Ο"), ("Pi", "Π"), ("Rho", "Ρ"), ("Sigma", "Σ"), ("Tau", "Τ"), ("Upsilon", "Υ"), ("Phi", "Φ"), ("Chi", "Χ"), ("Psi", "Ψ"), ("Omega", "Ω"),
        ("alpha", "α"), ("beta", "β"), ("gamma", "γ"), ("delta", "δ"), ("epsilon", "ε"), ("zeta", "ζ"), ("eta", "η"), ("theta", "θ"), ("iota", "ι"), ("kappa", "κ"), ("lambda", "λ"), ("mu", "μ"), ("nu", "ν"), ("xi", "ξ"), ("omicron", "ο"), ("pi", "π"), ("rho", "ρ"), ("sigmaf", "ς"), ("sigma", "σ"), ("tau", "τ"), ("upsilon", "υ"), ("phi", "φ"), ("chi", "χ"), ("psi", "ψ"), ("omega", "ω"),
        ("ensp", "\u{2002}"), ("emsp", "\u{2003}"), ("thinsp", "\u{2009}"), ("zwnj", "\u{200c}"), ("zwj", "\u{200d}"), ("lrm", "\u{200e}"), ("rlm", "\u{200f}"),
        ("sbquo", "‚"), ("bdquo", "„"), ("dagger", "†"), ("Dagger", "‡"), ("bull", "•"), ("permil", "‰"), ("prime", "′"), ("Prime", "″"), ("lsaquo", "‹"), ("rsaquo", "›"), ("oline", "‾"), ("frasl", "⁄"), ("euro", "€"), ("trade", "™"),
        ("larr", "←"), ("uarr", "↑"), ("rarr", "→"), ("darr", "↓"), ("harr", "↔"), ("crarr", "↵"), ("rArr", "⇒"), ("hArr", "⇔"), ("forall", "∀"), ("part", "∂"), ("exist", "∃"), ("empty", "∅"), ("nabla", "∇"), ("isin", "∈"), ("prod", "∏"), ("sum", "∑"), ("minus", "−"), ("lowast", "∗"), ("radic", "√"), ("prop", "∝"), ("infin", "∞"), ("ang", "∠"), ("and", "∧"), ("or", "∨"), ("cap", "∩"), ("cup", "∪"), ("int", "∫"), ("there4", "∴"), ("sim", "∼"), ("cong", "≅"), ("asymp", "≈"), ("ne", "≠"), ("equiv", "≡"), ("le", "≤"), ("ge", "≥"), ("sub", "⊂"), ("sup", "⊃"), ("loz", "◊"), ("spades", "♠"), ("clubs", "♣"), ("hearts", "♥"), ("diams", "♦"),
    ];
    if !t.contains('&') {
        return t.into();
    }
    let (mut out, mut rest) = (String::new(), t);
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let n = rest.bytes().take(10).take_while(u8::is_ascii_alphanumeric).count();
        let name = &rest[..n];
        let known = (rest.as_bytes().get(n) == Some(&b';')).then(|| {
            let first = FIRST.split(' ').position(|f| f == name).and_then(|i| char::from_u32(160 + i as u32)).map(String::from);
            first.or_else(|| MORE.iter().find(|m| m.0 == name).map(|m| m.1.to_string()))
        });
        match known.flatten() {
            Some(c) => {
                out += &c;
                rest = &rest[n + 1..];
            }
            None => out.push('&'),
        }
    }
    (out + rest).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::books::book::{Chapter, File, Meta, Source, Toc, mime};

    struct Files(Vec<(String, Vec<u8>)>);
    impl Source for Files {
        fn get(&self, href: &str) -> Option<File> {
            self.0.iter().find(|f| f.0 == href).map(|f| File { bytes: f.1.clone(), mime: mime(href) })
        }
    }

    /// Pages a, b, c and so on, with a style sheet and a contents list of (title, href, depth).
    fn book(pages: &[&str], css: &str, toc: &[(&str, &str, u8)]) -> Book {
        let mut files = vec![("s.css".to_string(), css.as_bytes().to_vec())];
        let mut spine = Vec::new();
        for (c, p) in ('a'..).zip(pages) {
            let href = format!("{c}.xhtml");
            files.push((href.clone(), format!("<html><head><link rel='stylesheet' href='s.css'/></head><body>{p}</body></html>").into_bytes()));
            spine.push(Chapter { href, size: 1, spread: None, aside: false });
        }
        let toc = toc.iter().map(|t| Toc { title: t.0.into(), href: t.1.into(), depth: t.2 }).collect();
        Book { meta: Meta { title: "T".into(), ..Default::default() }, kind: Kind::Flow, spine, toc, rtl: false, vertical: false, cover: None, source: Box::new(Files(files)) }
    }

    fn read(pages: &[&str], css: &str, toc: &[(&str, &str, u8)]) -> Doc {
        doc(&book(pages, css, toc)).unwrap()
    }

    /// What is in it, in short.
    fn brief(blocks: &[Block]) -> String {
        fn line(t: &[Inline]) -> String {
            t.iter()
                .map(|i| match i {
                    Inline::Text(t, s) => [(s.bold, '*'), (s.italic, '/'), (s.under, '_')].iter().filter(|m| m.0).fold(t.clone(), |t, m| format!("{}{t}{}", m.1, m.1)),
                    Inline::Break => "|".into(),
                    Inline::Link(to, t) => format!("[{}]({to})", line(t)),
                    Inline::Anchor(a) => format!("<{a}>"),
                    Inline::Ruby(t, r) => format!("{}《{r}》", line(t)),
                    Inline::Picture(_) => "(picture)".into(),
                    Inline::Note(b) => format!("{{{}}}", brief(b)),
                })
                .collect()
        }
        let one = |b: &Block| match b {
            Block::Heading(n, t) => format!("h{n} {}", line(t)),
            Block::Para(t, a) => format!("{}{}", if *a == Align::Center { "^" } else { "" }, line(t)),
            Block::Code(t) => format!("code {t}"),
            Block::Quote(b) => format!("> {}", brief(b)),
            Block::List(n, i) => format!("list {n:?} {}", i.iter().map(|b| brief(b)).collect::<Vec<_>>().join(", ")),
            Block::Table(t) => format!("table {} {}", t.head, t.rows.iter().map(|r| r.iter().map(|c| brief(&c.blocks)).collect::<Vec<_>>().join(",")).collect::<Vec<_>>().join(";")),
            Block::Picture(_) => "picture".into(),
            Block::Rule => "---".into(),
            Block::PageBreak => "===".into(),
        };
        blocks.iter().map(one).collect::<Vec<_>>().join("\n")
    }

    #[track_caller]
    fn is(pages: &[&str], css: &str, toc: &[(&str, &str, u8)], want: &str) {
        assert_eq!(brief(&read(pages, css, toc).blocks), want);
    }

    #[test]
    fn words_and_classes() {
        is(&["<h1>One</h1><p>A <span class='it'>slanted</span> and <b>bold</b> <a href='https://example.com/'>out</a>\n word&nbsp;&hellip;<br/>next</p><p class='c'>mid</p><script>bad()</script><p hidden='hidden'></p>"], ".it { font-style: italic } p.c { text-align: center }", &[], "h1 One\nA /slanted/ and *bold* [out](https://example.com/) word\u{a0}…|next\n^mid");
    }

    #[test]
    fn headings_from_the_contents() {
        is(&["<p class='t'>One</p><p>Text.</p>", "<p>No title here.</p><p id='x'>More.</p>"], "", &[("One", "a.xhtml", 0), ("Two", "b.xhtml", 0), ("Later", "b.xhtml#x", 1)], "h1 One\nText.\n===\nh1 Two\nNo title here.\nh2 Later\nMore.");
    }

    #[test]
    fn scenes() {
        is(&["<p>a</p><p>* * *</p><p>b</p><hr/><p>c</p><p>d</p><p>e</p><p class='far'>f</p><p>g</p><p>h</p>"], ".far { margin-top: 2em }", &[], "a\n---\nb\n---\nc\nd\ne\n\nf\ng\nh");
    }

    #[test]
    fn notes() {
        // As EPUB 3 has them.
        is(&["<p>Word<a epub:type='noteref' href='#n'>1</a> goes.</p><aside epub:type='footnote' id='n'><p>1. The note.</p></aside>"], "", &[], "Word{The note.} goes.");
        // At the end of the book, with a way back.
        is(&["<p>Word<sup><a id='r' href='b.xhtml#n'>[1]</a></sup> goes.</p>", "<h2>Notes</h2><p id='n'><a href='a.xhtml#r'>1</a> The note.</p>"], "", &[], "Word{The note.} goes.");
        // Only a link.
        is(&["<p>See <a href='#x'>below</a>.</p><p id='x'>Here.</p>"], "", &[], "See [below](#p1).\n<p1>Here.");
    }

    #[test]
    fn furigana() {
        is(&["<p><ruby>漢<rp>(</rp><rt>かん</rt><rp>)</rp>字<rt>じ</rt></ruby>と<ruby><rb>猫</rb><rt>ねこ</rt></ruby>。\n次</p>"], "html { writing-mode: vertical-rl }", &[], "漢《かん》字《じ》と猫《ねこ》。次");
        assert!(read(&["<p>猫</p>"], "html { -epub-writing-mode: vertical-rl }", &[]).vertical);
    }

    #[test]
    fn lists_and_tables() {
        is(&["<ol start='4'><li>a<ul><li>b</li></ul></li><li><p>c</p></li></ol><table><thead><tr><th>x</th></tr></thead><tr><td>y</td><td>z</td></tr></table><blockquote><p>q</p></blockquote><pre>a\n b</pre>"], "", &[], "list Some(4) a\nlist None b, c\ntable 1 x;y,z\n> q\ncode a\n b");
    }

    #[test]
    fn rough_books() {
        let deep = "<div><blockquote><ul><li>".repeat(5000) + "x";
        read(&[&deep], "", &[]);
        let spans = "<table><tr><td colspan='99999999' rowspan='-4'>a</td></tr></table>";
        read(&[spans, "<p><img src='../../../x.png'/><img src='file:///C:/x.png'/>b</p>"], "@import 's.css'; } { .a { ", &[("", "zzz", 200), ("x", "a.xhtml#none", 9)]);
        // Notes that mention each other.
        let round = (0..200).map(|i| format!("<p id='n{i}'><a href='#n{}'>{i}</a> x <a href='#n{}'>2</a></p>", (i + 1) % 200, (i + 7) % 200)).collect::<String>();
        read(&[&round], "", &[]);
        assert!(doc(&book(&[""], "", &[])).map_or(true, |d| d.blocks.is_empty()));
    }
}
