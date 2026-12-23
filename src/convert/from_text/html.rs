//! Web pages, as a browser shows them. Menus go, footnotes that are links become real ones.

use crate::words::tr;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    rc::Rc,
};

use super::{
    css::{self, Look, Sheet, Size, Space},
    parts::{self, Line, MOST_CELLS, Mark, Piece, build, wide},
    soup,
};
use crate::{
    books::{
        book::unquote,
        text::base64,
        xml::{El, Node},
    },
    convert::doc::*,
};

struct Open {
    name: String,
    look: Look,
    link: Option<Rc<str>>,
    on: bool,
}

/// Where the text being read stands.
#[derive(Clone)]
struct Now {
    style: Style,
    align: Align,
    space: Space,
    size: f32,
    upper: bool,
    link: Option<Rc<str>>,
}

impl Now {
    fn apply(&mut self, o: &Open) {
        let l = &o.look;
        l.style(&mut self.style);
        self.align = l.align.unwrap_or(self.align);
        self.space = l.space.unwrap_or(self.space);
        self.upper = l.upper.unwrap_or(self.upper);
        self.link = o.link.clone().or(self.link.take());
        match l.size {
            Some(Size::Points(p)) => self.size = p,
            Some(Size::Times(t)) => self.size *= t,
            None => {}
        }
    }
}

struct Web<'a> {
    sheet: Sheet,
    doc: Doc,
    /// All that is open, what it makes of `base`, and how often something ended out of order.
    open: Vec<Open>,
    base: Now,
    now: Now,
    ended: usize,
    out: Vec<Piece>,
    line: Line,
    /// The last letter in the line, for white space.
    last: Option<char>,
    /// White space with a line break in it, after a sign that has none after it.
    held: bool,
    head: Option<u8>,
    /// What Word put before the next paragraph of a list.
    mark: Option<(String, u8)>,
    cells: usize,
    /// Places that links lead to.
    targets: HashSet<String>,
    /// Footnotes: which link means which element.
    notes: HashMap<*const El, &'a El>,
    skipped: HashSet<*const El>,
    in_note: bool,
    /// Letters in footnotes so far. One can be there many times.
    noted: usize,
    /// Nothing is hidden and nothing is a menu. The second try, if the first found no text.
    all: bool,
    /// Pictures in a web archive.
    files: &'a HashMap<String, Vec<u8>>,
    /// The document's own file. Its pictures may lie beside it.
    path: &'a Path,
}

pub fn page(text: &str, files: &HashMap<String, Vec<u8>>, path: &Path) -> Result<Doc, String> {
    let root = soup::parse(text)?;
    let doc = read(&root, files, path, false);
    let doc = if letters(&doc.blocks) > 0 || !doc.pictures.is_empty() { doc } else { read(&root, files, path, true) };
    parts::finish(doc, path)
}

/// A picture that lies in the folder of the document, or below it. A document gets none from anywhere
/// else, wherever its addresses point.
fn beside(path: &Path, src: &str) -> Option<Vec<u8>> {
    let src = unquote(src.split(['?', '#']).next()?);
    let near = Path::new(&src);
    if src.is_empty() || src.contains(':') || !near.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
        return None;
    }
    // Not through a link that leads out of it, either.
    let dir = path.parent()?.canonicalize().ok()?;
    let file = dir.join(near).canonicalize().ok().filter(|f| f.starts_with(&dir) && f.is_file())?;
    parts::read(&file, 64 << 20).ok()
}

fn letters(b: &[Block]) -> usize {
    b.iter()
        .map(|b| match b {
            Block::Heading(_, t) | Block::Para(t, _) => plain(t).trim().len(),
            Block::Quote(b) => letters(b),
            Block::List(_, v) => v.iter().map(|b| letters(b)).sum(),
            Block::Table(t) => t.rows.iter().flatten().map(|c| letters(&c.blocks)).sum(),
            Block::Code(c) => c.len(),
            _ => 0,
        })
        .sum()
}

fn read(root: &El, files: &HashMap<String, Vec<u8>>, path: &Path, all: bool) -> Doc {
    let mut sheet = Sheet::default();
    for s in root.all("style") {
        if let Some(Node::Text(t)) = s.kids.first() {
            sheet.add(t);
        }
    }
    let mut doc = Doc::default();
    doc.meta.title = root.find("title").map(|t| t.text()).unwrap_or_default();
    for m in root.all("meta") {
        let get = |k: &str, name: &str| m.attr(k).is_some_and(|n| n.eq_ignore_ascii_case(name));
        let v = m.attr("content").unwrap_or("");
        if get("name", "author") && doc.meta.author.is_empty() {
            doc.meta.author = v.into();
        } else if get("http-equiv", "content-language") {
            doc.meta.language = v.split(',').next().unwrap_or("").trim().into();
        }
    }
    if let Some(l) = root.attr("lang") {
        doc.meta.language = l.into();
    }
    let body = {
        let mut l = sheet.get("html", "", "");
        l.over(&sheet.get("body", root.attr("class").unwrap_or(""), ""));
        l.over(&css::look(root.attr("style").unwrap_or("")));
        l
    };
    doc.vertical = body.vertical == Some(true);
    let mut targets = HashSet::new();
    for a in root.all("a") {
        if let Some(t) = a.attr("href").and_then(|h| h.trim().strip_prefix('#')).filter(|t| !t.is_empty()) {
            targets.insert(unquote(t));
        }
    }
    let size = if let Some(Size::Points(n)) = body.size { n } else { 12.0 };
    let now = Now { style: Style::default(), align: body.align.unwrap_or_default(), space: Space::Normal, size, upper: false, link: None };
    let mut w = Web { sheet, doc, open: Vec::new(), base: now.clone(), now, ended: 0, out: Vec::new(), line: Line::default(), last: None, held: false, head: None, mark: None, cells: 0, targets, notes: HashMap::new(), skipped: HashSet::new(), in_note: false, noted: 0, all, files, path };
    w.find_notes(root);
    match main(root).filter(|_| !all) {
        Some(m) => {
            let heads = root.all("h1");
            if let ([h], true) = (&heads[..], m.all("h1").is_empty()) {
                w.element(h, "");
            }
            w.kids(m);
        }
        None => w.kids(root),
    }
    w.flush(true);
    let pieces = std::mem::take(&mut w.out);
    w.doc.blocks = build(pieces, true);
    w.doc
}

fn count(e: &El, links: bool) -> usize {
    e.kids
        .iter()
        .map(|k| match k {
            Node::Text(t) if !links => t.split_whitespace().map(str::len).sum(),
            Node::El(k) if links && k.name == "a" => count(k, false),
            Node::El(k) if !matches!(k.name.as_str(), "script" | "style" | "title" | "nav") => count(k, links),
            _ => 0,
        })
        .sum()
}

/// The part that the page itself calls its main one, if that is most of it.
fn main(root: &El) -> Option<&El> {
    fn go<'a>(e: &'a El, out: &mut Vec<&'a El>) {
        for k in e.els() {
            if k.name == "main" || k.attr("role") == Some("main") {
                out.push(k);
            } else {
                go(k, out);
            }
        }
    }
    let mut found = Vec::new();
    go(root, &mut found);
    let [m] = found[..] else { return None };
    let n = count(m, false);
    (n > 200 && n * 2 > count(root, false)).then_some(m)
}

/// Menus, and what only screen readers and printers are told.
fn junk(e: &El) -> bool {
    let role = e.attr("role").unwrap_or("");
    if e.name == "nav" || matches!(role, "navigation" | "menu" | "menubar" | "search" | "toolbar" | "tablist") {
        return true;
    }
    let names = format!("{} {}", e.attr("class").unwrap_or(""), e.attr("id").unwrap_or("")).to_ascii_lowercase();
    if names.split_whitespace().any(|n| matches!(n, "mw-editsection" | "sr-only" | "visually-hidden" | "screen-reader-text" | "skip-link" | "noprint" | "navbox")) {
        return true;
    }
    let maybe = matches!(e.name.as_str(), "header" | "footer") || matches!(role, "banner" | "contentinfo") || ["nav", "menu", "breadcrumb", "sidebar", "footer", "cookie", "share"].iter().any(|n| names.contains(n));
    if !maybe || soup::inline(&e.name) || matches!(e.name.as_str(), "li" | "td" | "h1" | "h2" | "h3") {
        return false;
    }
    let n = count(e, false);
    n > 0 && n < 4000 && count(e, true) * 10 > n * 7 && e.find("h1").is_none()
}

fn usual(e: &El) -> Look {
    let y = Some(true);
    let mut l = Look::default();
    match e.name.as_str() {
        "b" | "strong" | "dt" | "summary" => l.bold = y,
        "i" | "em" | "cite" | "dfn" | "var" | "address" => l.italic = y,
        "u" | "ins" => l.under = y,
        "s" | "strike" | "del" => l.strike = y,
        "code" | "kbd" | "samp" | "tt" => l.code = y,
        "sup" => l.shift = Some(1),
        "sub" => l.shift = Some(-1),
        "center" => l.align = Some(Align::Center),
        "big" => l.size = Some(Size::Times(1.2)),
        "small" => l.size = Some(Size::Times(0.83)),
        "font" => {
            l.color = e.attr("color").map(css::color);
            l.code = e.attr("face").map(|f| parts::mono(f.split(',').next().unwrap_or("")));
            l.size = e.attr("size").and_then(|s| {
                let n: i32 = s.trim().trim_start_matches('+').parse().ok()?;
                let n = if s.trim().starts_with(['+', '-']) { 3 + n } else { n };
                Some(Size::Points([7.5, 7.5, 10.0, 12.0, 13.5, 18.0, 24.0, 36.0][n.clamp(0, 7) as usize]))
            });
        }
        _ => {}
    }
    if let Some(a) = e.attr("align").filter(|_| e.name != "table" && e.name != "img") {
        l.over(&css::look(&format!("text-align:{a}")));
    }
    l
}

/// "a", "b" ... "aa", or Roman numbers.
pub fn numeral(n: u32, kind: char) -> String {
    let low = match kind {
        'a' | 'A' if n > 0 => {
            let (mut n, mut s) = (n, Vec::new());
            while n > 0 {
                s.push((b'a' + ((n - 1) % 26) as u8) as char);
                n = (n - 1) / 26;
            }
            s.iter().rev().collect()
        }
        'i' | 'I' if (1..4000).contains(&n) => {
            let (mut n, mut s) = (n, String::new());
            for (v, r) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
                while n >= v {
                    s += r;
                    n -= v;
                }
            }
            s
        }
        _ => n.to_string(),
    };
    if kind.is_ascii_uppercase() { low.to_ascii_uppercase() } else { low }
}

impl<'a> Web<'a> {
    fn look(&self, e: &El) -> Look {
        let mut l = usual(e);
        l.over(&self.sheet.get(&e.name, e.attr("class").unwrap_or(""), e.attr("id").unwrap_or("")));
        if let Some(s) = e.attr("style") {
            l.over(&css::look(s));
        }
        if e.attr("hidden").is_some_and(|h| h != "until-found") && l.hide != Some(false) {
            l.hide = Some(true);
        }
        l
    }

    /// Works out `now` again from all that is open.
    fn turn(&mut self) {
        self.now = self.base.clone();
        self.open.iter().filter(|o| o.on).for_each(|o| self.now.apply(o));
    }

    fn text(&mut self, t: &str) {
        let now = self.now.clone();
        let upper;
        let t = if now.upper {
            upper = t.to_uppercase();
            &upper
        } else {
            t
        };
        let mut s = String::with_capacity(t.len());
        let mut it = t.chars().peekable();
        while let Some(c) = it.next() {
            let white = matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
            if now.space != Space::Normal && c == '\n' {
                self.line.text(&now.link, &s, now.style, now.size);
                s.clear();
                self.line.add(&now.link, Inline::Break);
                self.last = None;
                continue;
            }
            if white && now.space != Space::Pre {
                if now.space == Space::Lines {
                    if self.last.is_some_and(|l| l != ' ') {
                        s.push(' ');
                        self.last = Some(' ');
                    }
                    continue;
                }
                let mut cut = c == '\n';
                while let Some(c) = it.next_if(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')) {
                    cut |= c == '\n';
                }
                let Some(l) = self.last.filter(|l| *l != ' ') else { continue };
                // Lines of Japanese go on without a space.
                if cut && wide(l) {
                    match it.peek() {
                        Some(n) if wide(*n) => continue,
                        None => {
                            self.held = true;
                            continue;
                        }
                        _ => {}
                    }
                }
                s.push(' ');
                self.last = Some(' ');
                continue;
            }
            if std::mem::take(&mut self.held) && !wide(c) {
                s.push(' ');
            }
            if c != '\r' {
                s.push(c);
                self.last = Some(c);
            }
        }
        self.line.text(&now.link, &s, now.style, now.size);
    }

    fn add(&mut self, i: Inline) {
        if std::mem::take(&mut self.held) {
            self.line.text(&None, " ", Style::default(), self.now.size);
        }
        self.last = if i == Inline::Break { None } else { Some('x') };
        let link = self.now.link.clone();
        self.line.add(&link, i);
    }

    /// The end of a paragraph. `end`: places that links lead to don't wait for the next one.
    fn flush(&mut self, end: bool) {
        (self.last, self.held) = (None, false);
        if self.line.is_empty() {
            return;
        }
        let size = self.line.size();
        let t = self.line.done();
        let shown = plain(&t);
        let things = t.iter().any(|i| matches!(i, Inline::Note(_) | Inline::Picture(_)) || matches!(i, Inline::Link(_, t) if t.iter().any(|i| matches!(i, Inline::Picture(_)))));
        if shown.trim().is_empty() && !things {
            let breaks = t.contains(&Inline::Break);
            let anchors: Vec<Inline> = t.into_iter().filter(|i| matches!(i, Inline::Anchor(_))).collect();
            if end && !anchors.is_empty() {
                self.out.push(Block::Para(anchors, Align::Start).into());
                return;
            }
            anchors.into_iter().for_each(|a| self.line.add(&None, a));
            // A line with nothing but a fixed space or a break is an empty one on purpose.
            if shown.contains('\u{a0}') || breaks {
                self.out.push(Block::Para(Vec::new(), Align::Start).into());
            }
            return;
        }
        let block = match self.head {
            Some(h) => Block::Heading(h, t),
            None => Block::Para(t, self.now.align),
        };
        let (mark, level) = match self.mark.take().filter(|_| self.head.is_none()) {
            Some((m, l)) => (Mark::from_shown(&m), l),
            None => (Mark::None, 0),
        };
        self.out.push(Piece { block: Some(block), mark, level, size, toc: false });
    }

    /// Everything in an element as blocks of their own.
    fn inside(&mut self, e: &'a El) -> Vec<Block> {
        self.apart(|w| w.kids(e))
    }

    fn apart(&mut self, f: impl FnOnce(&mut Self)) -> Vec<Block> {
        let out = std::mem::take(&mut self.out);
        let line = std::mem::take(&mut self.line);
        let (last, held, head) = (self.last.take(), std::mem::take(&mut self.held), self.head.take());
        f(self);
        self.flush(true);
        let pieces = std::mem::replace(&mut self.out, out);
        self.line = line;
        (self.last, self.held, self.head) = (last, held, head);
        build(pieces, false)
    }

    fn kids(&mut self, e: &'a El) {
        for k in &e.kids {
            match k {
                Node::Text(t) => self.text(t),
                Node::El(k) => self.element(k, e.attr("class").unwrap_or("")),
            }
        }
    }

    /// Does something with what the element says about its looks.
    fn with(&mut self, e: &'a El, look: Look, link: Option<Rc<str>>, f: impl FnOnce(&mut Self, &'a El)) {
        let (before, ended, from) = (self.now.clone(), self.ended, self.open.len());
        let o = Open { name: e.name.clone(), look, link, on: true };
        self.now.apply(&o);
        self.open.push(o);
        f(self, e);
        self.open.truncate(from);
        if self.ended == ended {
            self.now = before;
        } else {
            self.turn();
        }
    }

    /// <b>one<p>two</b>three: the b is over, though it is still open in the tree.
    fn end(&mut self, name: &str) {
        if let Some(o) = self.open.iter_mut().rfind(|o| o.on && o.name == name) {
            o.on = false;
            self.ended += 1;
            self.turn();
        }
    }

    fn element(&mut self, e: &'a El, parent: &str) {
        if self.skipped.contains(&(e as *const El)) && !self.in_note {
            return;
        }
        let look = self.look(e);
        let style = e.attr("style").unwrap_or("");
        if style.contains("mso-list") && style.replace(' ', "").to_ascii_lowercase().contains("mso-list:ignore") {
            if let Some(m) = &mut self.mark {
                m.0 = e.text();
            }
            return;
        }
        if look.hide == Some(true) && !self.all || !self.all && junk(e) {
            return;
        }
        for id in [e.attr("id"), e.attr("name").filter(|_| e.name == "a")].into_iter().flatten() {
            if self.targets.contains(id) {
                // It belongs to what comes, not to the paragraph before.
                if !soup::inline(&e.name) && !matches!(e.name.as_str(), "img" | "br" | "ruby") {
                    self.flush(false);
                }
                self.line.add(&None, Inline::Anchor(id.into()));
            }
        }
        match e.name.as_str() {
            "/" => self.end(&e.attr("name").unwrap_or("").to_string()),
            "script" | "style" | "template" | "noscript" | "iframe" | "object" | "embed" | "audio" | "video" | "canvas" | "select" | "button" | "textarea" | "datalist" | "title" | "xml" | "map" | "rp" | "meta" | "link" | "col" | "colgroup" | "progress" | "meter" | "noembed" => {}
            "dialog" if e.attr("open").is_none() && !self.all => {}
            "input" => {
                if e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox")) {
                    self.text(if e.attr("checked").is_some() { "☑ " } else { "☐ " });
                }
            }
            "br" => {
                if look.before == Some(true) {
                    self.flush(false);
                    self.out.push(Block::PageBreak.into());
                } else {
                    self.add(Inline::Break);
                }
            }
            "wbr" => {}
            "hr" => {
                self.flush(false);
                if !parent.to_ascii_lowercase().contains("footnote") && look.before != Some(true) && look.after != Some(true) {
                    self.out.push(Block::Rule.into());
                } else if !parent.to_ascii_lowercase().contains("footnote") {
                    self.out.push(Block::PageBreak.into());
                }
            }
            "img" => self.picture(e, &look),
            "svg" => {
                let small = ["width", "height"].iter().any(|k| e.attr(k).and_then(|v| v.trim_end_matches("px").parse::<f32>().ok()).is_some_and(|n| n <= 48.0)) || look.width.is_some_and(|w| w <= 36.0);
                let mut raw = e.attr("raw").unwrap_or("").to_string();
                if !raw.contains("xmlns=") {
                    raw = raw.replacen("<svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"", 1);
                }
                if !small && self.now.link.is_none() && raw.len() > 100 && raw.to_lowercase().contains("viewbox") {
                    self.show(raw.as_bytes(), "", look.width);
                }
            }
            "math" => {
                let mut t = Vec::new();
                parts::math(e, self.now.style, &mut t);
                t.into_iter().for_each(|i| self.add(i));
            }
            "ruby" => self.ruby(e),
            "q" => {
                self.text("“");
                self.with(e, look, None, |w, e| w.kids(e));
                self.text("”");
            }
            "a" => {
                if let Some(note) = self.notes.get(&(e as *const El)).copied().filter(|_| !self.in_note && self.noted < 20 << 20) {
                    self.noted += 100 + count(note, false);
                    self.in_note = true;
                    let plain = Now { style: Style::default(), align: Align::Start, space: Space::Normal, size: 10.0, upper: false, link: None };
                    let (now, base) = (std::mem::replace(&mut self.now, plain.clone()), std::mem::replace(&mut self.base, plain));
                    let (open, mark) = (std::mem::take(&mut self.open), self.mark.take());
                    let b = self.inside(note);
                    (self.now, self.base, self.open, self.mark) = (now, base, open, mark);
                    self.in_note = false;
                    return self.add(Inline::Note(b));
                }
                let href = e.attr("href").unwrap_or("").trim();
                // The way back from a footnote.
                if self.in_note && href.starts_with('#') && e.text().chars().count() < 8 {
                    return;
                }
                let link = Some(href).filter(|h| !h.is_empty() && *h != "#" && h.len() <= LONGEST_LINK).map(Rc::from);
                let look = Look { under: None, ..look };
                self.with(e, look, link, |w, e| w.kids(e));
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush(false);
                self.breaks(look.before);
                let old = self.head.replace(e.name.as_bytes()[1] - b'0');
                self.with(e, look, None, |w, e| {
                    w.kids(e);
                    w.flush(false);
                });
                self.head = old;
                self.breaks(look.after);
            }
            "blockquote" => {
                self.flush(false);
                let mut b = Vec::new();
                self.with(e, look, None, |w, e| b = w.inside(e));
                self.out.push(Block::Quote(b).into());
            }
            "ul" | "ol" | "menu" | "dir" => {
                self.flush(false);
                let mut b = Vec::new();
                self.with(e, look, None, |w, e| b = w.list(e, look.list));
                self.out.extend(b.into_iter().map(Piece::from));
            }
            "table" => {
                self.flush(false);
                let size = Look { align: None, ..look };
                self.with(e, size, None, |w, e| w.table(e));
            }
            "pre" | "listing" | "xmp" => {
                self.flush(false);
                if e.find("img").is_some() || e.find("table").is_some() || look.space.is_some_and(|s| s != Space::Pre) || look.code == Some(false) {
                    return self.with(e, Look { space: look.space.or(Some(Space::Pre)), ..look }, None, |w, e| {
                        w.kids(e);
                        w.flush(false);
                    });
                }
                let mut s = String::new();
                self.raw(e, &mut s);
                self.out.push(Block::Code(s.strip_prefix('\n').map(String::from).unwrap_or(s)).into());
            }
            n => {
                let block = look.block.unwrap_or(!soup::inline(n) && !n.contains(':') && n != "picture" && n != "rb" && n != "rt");
                if !block {
                    return self.with(e, look, None, |w, e| w.kids(e));
                }
                self.flush(false);
                self.breaks(look.before);
                if let Some((_, l)) = style.split_once("mso-list:").filter(|l| l.1.contains("level")) {
                    let level = l.split_once("level").and_then(|l| l.1.chars().next()).and_then(|c| c.to_digit(10)).unwrap_or(1);
                    self.mark = Some((String::new(), level.saturating_sub(1) as u8));
                }
                self.with(e, look, None, |w, e| {
                    w.kids(e);
                    w.flush(false);
                });
                if style.contains("mso-list") {
                    self.mark = None;
                }
                self.breaks(look.after);
            }
        }
    }

    fn breaks(&mut self, yes: Option<bool>) {
        if yes == Some(true) {
            self.out.push(Block::PageBreak.into());
        }
    }

    fn raw(&self, e: &El, out: &mut String) {
        for k in &e.kids {
            match k {
                Node::Text(t) => out.push_str(t),
                Node::El(k) if k.name == "br" => out.push('\n'),
                Node::El(k) if self.all || self.look(k).hide != Some(true) => {
                    self.raw(k, out);
                    if matches!(k.name.as_str(), "div" | "p" | "li") && !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                _ => {}
            }
        }
    }

    /// <ruby>漢<rt>かん</rt>字<rt>じ</rt></ruby>
    fn ruby(&mut self, e: &'a El) {
        fn top(e: &El, rt: bool, out: &mut String) {
            for k in &e.kids {
                match k {
                    Node::Text(t) if rt => out.push_str(t.trim()),
                    Node::El(k) => top(k, rt || k.name == "rt", out),
                    _ => {}
                }
            }
        }
        let mut base: Vec<&Node> = Vec::new();
        let mut tops = Vec::new();
        let kids: Vec<&Node> = e.kids.iter().flat_map(|k| if let Node::El(r) = k { if r.name == "rtc" || r.name == "rbc" { r.kids.iter().collect() } else { vec![k] } } else { vec![k] }).collect();
        let mut bases = Vec::new();
        for k in kids {
            match k {
                Node::El(r) if r.name == "rp" => {}
                Node::El(r) if r.name == "rt" => {
                    let mut t = String::new();
                    top(r, true, &mut t);
                    if !base.is_empty() || bases.len() == tops.len() {
                        bases.push(std::mem::take(&mut base));
                    }
                    tops.push(t);
                }
                Node::El(r) if r.name == "rb" => {
                    if base.iter().any(|b| !matches!(b, Node::Text(t) if t.trim().is_empty())) {
                        bases.push(std::mem::take(&mut base));
                    }
                    base = r.kids.iter().collect();
                }
                k => base.push(k),
            }
        }
        if !base.is_empty() {
            bases.push(base);
        }
        let mut tops = tops.into_iter();
        for b in bases {
            let line = std::mem::take(&mut self.line);
            let (last, held) = (self.last.replace('x'), std::mem::take(&mut self.held));
            for k in b {
                match k {
                    Node::Text(t) => self.text(t.trim()),
                    Node::El(k) => self.element(k, ""),
                }
            }
            let t = std::mem::replace(&mut self.line, line).done();
            (self.last, self.held) = (last, held);
            let t = t.into_iter().flat_map(|i| if let Inline::Link(_, t) = i { t } else { vec![i] }).collect::<Vec<_>>();
            let shown = plain(&t);
            match tops.next().filter(|r| !r.is_empty()) {
                _ if shown.trim().is_empty() => continue,
                Some(r) => self.add(Inline::Ruby(t, r)),
                None => t.into_iter().for_each(|i| self.add(i)),
            }
            self.last = shown.chars().last();
        }
    }

    fn show(&mut self, bytes: &[u8], alt: &str, width: Option<f32>) {
        // One dot is for counting visitors.
        let tiny = match bytes {
            [0x89, b'P', ..] => bytes.get(16..24).is_some_and(|d| d[..3] == [0; 3] && d[4..7] == [0; 3] && d[3].max(d[7]) < 4),
            [b'G', b'I', ..] => bytes.get(6..10).is_some_and(|d| d[1] == 0 && d[3] == 0 && d[0].max(d[2]) < 4),
            _ => false,
        };
        if tiny || width.is_some_and(|w| w <= 2.0) {
            return;
        }
        if let Some(picture) = parts::picture(&mut self.doc, bytes) {
            self.add(Inline::Picture(Shown { picture, alt: alt.trim().into(), width }));
        }
    }

    fn picture(&mut self, e: &El, look: &Look) {
        let px = e.attr("width").and_then(|w| w.trim().trim_end_matches("px").parse::<f32>().ok()).map(|n| n * 0.75);
        let (alt, width) = (e.attr("alt").unwrap_or(""), look.width.or(px).filter(|w| *w > 0.0));
        for src in [e.attr("src"), e.attr("data-src")].into_iter().flatten().map(str::trim) {
            if let Some(b) = data(src) {
                return self.show(&b, alt, width);
            }
            let files = self.files;
            if let Some(b) = files.get(src).or_else(|| files.get(src.strip_prefix("cid:")?)).or_else(|| files.get(&unquote(src))) {
                return self.show(b, alt, width);
            }
            if let Some(b) = beside(self.path, src) {
                return self.show(&b, alt, width);
            }
        }
    }

    fn list(&mut self, e: &'a El, css: Option<char>) -> Vec<Block> {
        let kind = e.attr("type").and_then(|t| t.chars().next().filter(|c| t.len() == 1 && "aAiI1".contains(*c))).or(css).unwrap_or(if e.name == "ol" { '1' } else { '*' });
        let mut n: u32 = e.attr("start").and_then(|s| s.trim().parse().ok()).unwrap_or(1);
        // Items, and the number each has.
        let mut items: Vec<(u32, Vec<Block>)> = Vec::new();
        for k in &e.kids {
            let Node::El(k) = k else {
                if matches!(k, Node::Text(t) if !t.trim().is_empty()) {
                    let Node::Text(t) = k else { continue };
                    items.push((n, self.apart(|w| w.text(t))));
                    n = n.saturating_add(1);
                }
                continue;
            };
            let mut b = self.apart(|w| w.element(k, ""));
            if b.is_empty() && k.name != "li" {
                continue;
            }
            match items.last_mut() {
                // Lists right in a list belong to the item before.
                Some(i) if k.name != "li" => i.1.append(&mut b),
                _ => {
                    n = k.attr("value").and_then(|v| v.trim().parse().ok()).unwrap_or(n);
                    if !(b.is_empty() && self.skipped.contains(&(k as *const El))) {
                        items.push((n, b));
                    }
                    n = n.saturating_add(1);
                }
            }
        }
        let mark = |n: u32| match kind {
            '*' => Mark::Dot,
            '-' => Mark::None,
            '1' => Mark::Number(n),
            k => Mark::Label(format!("{}.", numeral(n, k))),
        };
        parts::items(items.into_iter().map(|(n, b)| (mark(n), b)).collect())
    }

    fn table(&mut self, e: &'a El) {
        fn rows<'a>(e: &'a El, head: bool, out: &mut Vec<(bool, &'a El)>, caption: &mut Vec<&'a El>) {
            for k in e.els() {
                match k.name.as_str() {
                    "tr" => out.push((head, k)),
                    "thead" => rows(k, true, out, caption),
                    "table" | "colgroup" | "col" => {}
                    "td" | "th" | "div" | "p" | "caption" => caption.push(k),
                    _ => rows(k, head, out, caption),
                }
            }
        }
        let (mut found, mut others) = (Vec::new(), Vec::new());
        rows(e, false, &mut found, &mut others);
        for c in others {
            self.element(c, "");
            self.flush(false);
        }
        let cells = |r: &'a El| r.els().filter(|c| c.name == "td" || c.name == "th");
        let role = e.attr("role").unwrap_or("");
        let single = found.iter().all(|r| cells(r.1).count() < 2);
        let one_row = found.len() == 1 && cells(found[0].1).any(|c| count(c, false) > 300);
        // With tables in some of its cells, it's still one if it has a head or is even and short.
        let data = || {
            let all: Vec<&El> = found.iter().flat_map(|r| cells(r.1)).collect();
            let inner = all.iter().filter(|c| c.find("table").is_some()).count();
            let wide = cells(found[0].1).count();
            let even = found.len() > 1 && wide > 1 && found.iter().all(|r| cells(r.1).count() == wide);
            found[0].0 || cells(found[0].1).all(|c| c.name == "th") || even && inner * 3 <= all.len() && all.iter().all(|c| count(c, false) < 300)
        };
        // Tables that only put things in their places, as pages and mails used to.
        if matches!(role, "presentation" | "none") || single || one_row || e.find("table").is_some() && !data() {
            for (_, r) in found {
                for c in cells(r) {
                    self.element(c, "");
                    self.flush(false);
                }
            }
            return;
        }
        let mut t = Table::default();
        for (head, r) in found {
            let look = self.look(r);
            if look.hide == Some(true) && !self.all {
                continue;
            }
            let heads = head || r.els().all(|c| c.name != "td") && r.child("th").is_some();
            let mut row = Vec::new();
            for c in cells(r) {
                let look = self.look(c);
                if look.hide == Some(true) && !self.all || self.cells >= MOST_CELLS {
                    continue;
                }
                self.cells += 1;
                let span = |k: &str| c.attr(k).and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(1);
                let down = if span("rowspan") == 0 { u16::MAX } else { span("rowspan").min(65_000) as u16 };
                let look = Look { bold: look.bold.or((c.name == "th" && !heads).then_some(true)), ..look };
                let mut blocks = Vec::new();
                self.with(c, look, None, |w, c| blocks = w.inside(c));
                row.push(Cell { blocks, across: span("colspan").clamp(1, 1000) as u16, down });
            }
            if row.is_empty() {
                continue;
            }
            if heads && t.head == t.rows.len() {
                t.head += 1;
            }
            t.rows.push(row);
        }
        if t.head == t.rows.len() {
            t.head = t.head.min(1);
        }
        self.out.push(Block::Table(t).into());
    }

    /// Finds links to footnotes: short, like "1" or "[2]", and the place they lead to leads back.
    fn find_notes(&mut self, root: &'a El) {
        struct Seen<'a> {
            /// What each name stands in, and how far down the page that is.
            ids: HashMap<&'a str, (&'a El, usize)>,
            links: Vec<(&'a El, [&'a str; 3], usize)>,
            at: usize,
        }
        fn go<'a>(e: &'a El, home: Option<&'a El>, above: [&'a str; 2], s: &mut Seen<'a>) {
            for k in e.els() {
                s.at += 1;
                let id = k.attr("id").or(k.attr("name").filter(|_| k.name == "a")).unwrap_or("");
                let numbered = id.ends_with(|c: char| c.is_ascii_digit()) && ["fn", "ftn", "note"].iter().any(|n| id.contains(n));
                let home = match k.name.as_str() {
                    "li" | "aside" | "dd" => Some(k),
                    "div" if numbered => Some(k),
                    "p" if !home.is_some_and(|h| matches!(h.name.as_str(), "li" | "aside" | "dd" | "div")) => Some(k),
                    _ => home,
                };
                for id in [k.attr("id"), k.attr("name").filter(|_| k.name == "a")].into_iter().flatten() {
                    if let Some(h) = home {
                        let at = s.at;
                        s.ids.entry(id).or_insert((h, at));
                    }
                }
                let href = k.attr("href").unwrap_or("");
                if k.name == "a" && href.len() > 1 && href.starts_with('#') {
                    let inner = k.els().next().and_then(|i| i.attr("id")).unwrap_or("");
                    let names = [id, if above[1].is_empty() { above[0] } else { above[1] }, inner];
                    s.links.push((k, names, s.at));
                }
                go(k, home, [above[1], id], s);
            }
        }
        let mut s = Seen { ids: HashMap::new(), links: Vec::new(), at: 0 };
        go(root, None, ["", ""], &mut s);
        if s.links.len() > 20_000 {
            return;
        }
        for (a, names, at) in &s.links {
            let shown = a.text();
            let n = shown.chars().count();
            let kind = a.attr("epub:type").or(a.attr("role")).unwrap_or("");
            let said = kind.contains("noteref");
            if !(1..=8).contains(&n) || !said && shown.trim_matches(['[', ']', '(', ')', ' ']).chars().any(|c| c.is_alphabetic() && n > 3) {
                continue;
            }
            let Some(&(note, below)) = s.ids.get(&a.attr("href").unwrap_or("")[1..]) else { continue };
            let key = note as *const El;
            if below <= *at || count(note, false) > 20_000 {
                continue;
            }
            let back = || note.all("a").iter().any(|b| b.attr("href").and_then(|h| h.strip_prefix('#')).is_some_and(|h| !h.is_empty() && names.contains(&h)));
            if said || self.skipped.contains(&key) || back() {
                self.notes.insert(*a, note);
                self.skipped.insert(key);
            }
        }
    }
}

/// What a data: address holds.
fn data(src: &str) -> Option<Vec<u8>> {
    if !src.get(..5)?.eq_ignore_ascii_case("data:") {
        return None;
    }
    let (kind, body) = src[5..].split_once(',')?;
    if kind.to_ascii_lowercase().ends_with(";base64") { base64(&unquote(body)) } else { Some(unquote(body).into_bytes()) }
}

/// The letters of a page, in the encoding it names.
pub fn decode(b: &[u8]) -> String {
    let head = String::from_utf8_lossy(&b[..b.len().min(4096)]).to_lowercase();
    if encoding_rs::Encoding::for_bom(b).is_none() && std::str::from_utf8(b).is_err() {
        if let Some((_, r)) = head.split_once("charset=") {
            let label: String = r.trim_start_matches(['"', '\'', ' ']).chars().take_while(|c| c.is_ascii_alphanumeric() || "-_:".contains(*c)).collect();
            if let Some(e) = encoding_rs::Encoding::for_label(label.as_bytes()).filter(|e| *e != encoding_rs::UTF_8 && *e != encoding_rs::UTF_16LE && *e != encoding_rs::UTF_16BE) {
                return e.decode_without_bom_handling(b).0.into_owned();
            }
        }
    }
    parts::decode(b)
}

// ---- web archives ------------------------------------------------------------------------------

/// Whether this is a page with its pictures in one file, as browsers and Word save them and some
/// wikis call ".doc".
pub fn is_archive(b: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&b[..b.len().min(3000)]).to_lowercase();
    !head.trim_start().starts_with('<') && head.contains("multipart/related") && head.contains("boundary=")
}

pub fn archive(b: &[u8], path: &Path) -> Result<Doc, String> {
    // Each letter is one byte here, so nothing is lost in between.
    let s = encoding_rs::mem::decode_latin1(b);
    let low = s[..s.floor_char_boundary(6000)].to_lowercase();
    let at = low.find("boundary=").ok_or(tr(parts::DAMAGED))? + 9;
    let line = s[at..].trim_start_matches('"');
    let mark = format!("--{}", &line[..line.find(['"', '\r', '\n', ';']).unwrap_or(line.len())]);
    if mark.len() < 4 {
        return Err(tr(parts::DAMAGED).into());
    }
    let (mut page_, mut files) = (None, HashMap::new());
    for part in s.split(mark.as_str()).skip(1).take(5000) {
        let part = part.trim_start_matches(['\r', '\n']);
        let Some((head, body)) = part.split_once("\r\n\r\n").or_else(|| part.split_once("\n\n")) else { continue };
        let get = |name: &str| head.lines().find_map(|l| l.split_once(':').filter(|l| l.0.eq_ignore_ascii_case(name)).map(|l| l.1.trim().to_string())).unwrap_or_default();
        let bytes = match get("Content-Transfer-Encoding").to_lowercase().as_str() {
            "base64" => base64(body.trim()).unwrap_or_default(),
            "quoted-printable" => quoted(body),
            _ => encoding_rs::mem::encode_latin1_lossy(body).into_owned(),
        };
        if get("Content-Type").to_lowercase().starts_with("text/html") && page_.is_none() {
            page_ = Some(bytes);
        } else if get("Content-Type").to_lowercase().starts_with("image/") || get("Content-Location").contains("image") {
            // Word's page names them by the end of their address.
            let place = get("Content-Location");
            for (i, _) in place.match_indices('/').rev().take(2) {
                files.entry(place[i + 1..].to_string()).or_insert_with(|| bytes.clone());
            }
            files.insert(get("Content-ID").trim_matches(['<', '>']).to_string(), bytes.clone());
            files.insert(place, bytes);
        }
    }
    files.remove("");
    page(&decode(&page_.ok_or(tr(parts::DAMAGED))?), &files, path)
}

fn quoted(s: &str) -> Vec<u8> {
    let b = encoding_rs::mem::encode_latin1_lossy(s);
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        if b[i] != b'=' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let hex = b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            // The line goes on.
            None => i += 1 + b[i + 1..].iter().take(2).take_while(|c| matches!(c, b'\r' | b'\n')).count(),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(s: &str) -> Doc {
        page(s, &HashMap::new(), Path::new("a.html")).unwrap()
    }

    fn t(s: &str) -> Inline {
        Inline::Text(s.into(), Style::default())
    }

    fn p(s: &str) -> Block {
        Block::Para(vec![t(s)], Align::Start)
    }

    const DOT: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAD0lEQVR4nGNgGAWjYBRAAQAQAAGq";

    /// Pictures come from the document's own folder and below, never from elsewhere.
    #[test]
    fn pictures_beside_the_file() {
        let dir = std::env::temp_dir().join(format!("shorui-beside-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("own/a-pictures")).unwrap();
        let dot = |n: u8| {
            let mut b = data(DOT).unwrap();
            b.push(n);
            b
        };
        std::fs::write(dir.join("own/a-pictures/p 1.png"), dot(1)).unwrap();
        std::fs::write(dir.join("own/b.png"), dot(2)).unwrap();
        std::fs::write(dir.join("secret.png"), dot(3)).unwrap();
        let from = |src: &str| page(&format!("<p>x</p><img src=\"{src}\">"), &HashMap::new(), &dir.join("own/a.html")).unwrap().pictures.len();
        for good in ["a-pictures/p%201.png", "./b.png", "b.png?v=2"] {
            assert_eq!(from(good), 1, "{good}");
        }
        let full = dir.join("secret.png").display().to_string();
        for bad in ["../secret.png", "a-pictures/../../secret.png", "..\\secret.png", "%2e%2e/secret.png", &full, &format!("file:///{full}"), "/secret.png", "//host/x.png", "a.html", ""] {
            assert_eq!(from(bad), 0, "{bad}");
        }
        std::fs::write(dir.join("own/a.md"), "Text\n\n![](<a-pictures/p 1.png>)\n").unwrap();
        assert_eq!(super::super::markdown(&dir.join("own/a.md")).unwrap().pictures.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// One long address isn't copied for every paragraph under it.
    #[test]
    fn a_long_address_stays_away() {
        let page = |n: usize| format!("{:?}", doc(&format!("<a href=\"https://example.com/{}\">{}</a>", "x".repeat(n), "<p>words</p>".repeat(2000))));
        let long = page(100_000);
        assert!(long.len() < 10 << 20 && long.matches("words").count() == 2000);
        assert!(page(100).contains("https://example.com/"));
    }

    #[test]
    fn pages() {
        let d = doc(&format!("<!DOCTYPE html><title>T &amp; U</title><meta name=author content=Me><style>.x{{display:none}}.b{{font-weight:700}}</style><nav><a href=/>Home</a></nav><h1>One</h1>\n<p>A  b\n<span class=b>c</span><i>d</i><br>e<p class=x>no</p><p hidden>no</p><script>no()</script><ul><li>1<li>2<ol start=3><li>x</ol></ul><pre>\na\n  b\n</pre><blockquote>q</blockquote><img src='{DOT}' width=100 alt=dot><img src=http://x/y.png>"));
        assert_eq!((d.meta.title.as_str(), d.meta.author.as_str()), ("T & U", "Me"));
        let bold = Inline::Text("c".into(), Style { bold: true, ..Default::default() });
        let it = Inline::Text("d".into(), Style { italic: true, ..Default::default() });
        assert_eq!(
            d.blocks,
            [
                Block::Heading(1, vec![t("One")]),
                Block::Para(vec![t("A b "), bold, it, Inline::Break, t("e")], Align::Start),
                Block::List(None, vec![vec![p("1")], vec![p("2"), Block::List(Some(3), vec![vec![p("x")]])]]),
                Block::Code("a\n  b".into()),
                Block::Quote(vec![p("q")]),
                Block::Picture(Shown { picture: 0, alt: "dot".into(), width: Some(75.0) }),
            ]
        );
    }

    #[test]
    fn soup_and_spaces() {
        let d = doc("<p><b>one<p>two</b> three</p>four<br><br>five<p>日本\n  語<em>の</em>\nabc");
        let b = |s: &str| Inline::Text(s.into(), Style { bold: true, ..Default::default() });
        assert_eq!(d.blocks[0], Block::Para(vec![b("one")], Align::Start));
        assert_eq!(&d.blocks[2..4], [p("four"), p("five")]);
        assert_eq!(plain(if let Block::Para(t, _) = &d.blocks[4] { t } else { &[] }), "日本語の abc");
        let d = doc("<b>one<p>two</b>three</p>four");
        assert_eq!(d.blocks, [Block::Para(vec![b("one")], Align::Start), Block::Para(vec![b("two"), t("three")], Align::Start), p("four")]);
        // Nothing but hidden things and menus: better those than nothing.
        assert_eq!(doc("<nav>menu</nav>").blocks, [p("menu")]);
    }

    #[test]
    fn furigana_and_tables() {
        let d = doc("<p><ruby>漢<rp>(</rp><rt>かん</rt><rp>)</rp>字<rt>じ</rt></ruby>と<ruby><rb>東<rb>京<rt>とう<rt>きょう</ruby></p><table><tr><th>a<th>b<tr><td rowspan=2>c<td align=right>d<tr><td>e</table>");
        let r = |b: &str, r: &str| Inline::Ruby(vec![t(b)], r.into());
        assert_eq!(d.blocks[0], Block::Para(vec![r("漢", "かん"), r("字", "じ"), t("と"), r("東", "とう"), r("京", "きょう")], Align::Start));
        let Block::Table(x) = &d.blocks[1] else { panic!() };
        assert_eq!((x.head, x.rows.len(), x.rows[1][0].down, x.rows[2].len()), (1, 3, 2, 1));
        assert_eq!(x.rows[1][1].blocks, [Block::Para(vec![t("d")], Align::End)]);
        assert_eq!(doc("<table><tr><td>x<table><tr><td>y<td>z</table></table>").blocks.len(), 2);
    }

    #[test]
    fn notes_and_links() {
        let d = doc("<p>a<a href='#n1' id=r1><sup>1</sup></a> <a href='#s'>s</a> <a href='javascript:x()'>j</a> <a href='#gone'>g</a><h2 id=s>S</h2><div class=footnotes><hr><ol><li id=n1><p>Note <i>one</i> <a href='#r1'>↩</a></li></ol></div>");
        let Block::Para(x, _) = &d.blocks[0] else { panic!() };
        let Inline::Note(n) = &x[1] else { panic!("{x:?}") };
        let Block::Para(n, _) = &n[0] else { panic!() };
        assert_eq!(plain(n), "Note one");
        assert_eq!(x[3], Inline::Link("#s".into(), vec![t("s")]));
        assert_eq!(x[4], t(" j g"));
        assert_eq!(d.blocks[1..], [Block::Heading(2, vec![Inline::Anchor("s".into()), t("S")])]);
    }

    #[test]
    fn archives() {
        let b = format!("MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"XX\"\r\n\r\n--XX\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n<p>caf=C3=A9 so=\r\nft<img src=3D\"a.files/i.png\">\r\n--XX\r\nContent-Location: file:///C:/a.files/i.png\r\nContent-Type: image/png\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--XX--", &DOT[22..]);
        assert!(is_archive(b.as_bytes()) && !is_archive(b"<html>"));
        let d = archive(b.as_bytes(), Path::new("x")).unwrap();
        assert_eq!((d.pictures.len(), d.blocks.len()), (1, 1));
    }

    #[test]
    fn numerals() {
        assert_eq!([numeral(28, 'a'), numeral(1994, 'I'), numeral(0, 'i'), numeral(7, '1')], ["ab", "MCMXCIV", "0", "7"]);
    }
}
