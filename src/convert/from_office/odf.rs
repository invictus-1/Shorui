//! LibreOffice's formats: text, slides and sheets.

use crate::words::tr;
use std::{collections::HashMap, rc::Rc};

use super::{Seen, each, fresh, piece, pptx::order, shown, text, weight, xlsx::Grid};
use crate::{
    books::{
        book::unquote,
        xml::{El, Node},
        zip::Zip,
    },
    convert::{
        doc::*,
        from_text::{
            numeral,
            parts::{self, LARGE, Line, MOST_CELLS, Mark, Piece, build, hex, label, math, mono},
        },
    },
};

const DEEPEST: usize = 14;

#[derive(Clone, Default)]
struct Named {
    parent: Option<String>,
    name: String,
    bold: Option<bool>,
    italic: Option<bool>,
    under: Option<bool>,
    strike: Option<bool>,
    code: Option<bool>,
    hidden: Option<bool>,
    upper: Option<bool>,
    shift: Option<i8>,
    color: Option<Option<u32>>,
    /// In points, or as a part of the parent's.
    size: Option<f32>,
    align: Option<Align>,
    before: Option<bool>,
    after: Option<bool>,
    list: Option<String>,
    /// A table or row that isn't shown.
    gone: bool,
    /// With a line above or below.
    ruled: Option<bool>,
}

impl Named {
    fn under(&mut self, o: &Named) {
        macro_rules! take { ($($f:ident)*) => { $(self.$f = self.$f.or(o.$f);)* } }
        take!(bold italic under strike code hidden upper shift color size align before after ruled);
        self.list = self.list.take().or(o.list.clone());
    }
}

#[derive(Clone, Default)]
struct Level {
    dot: bool,
    kind: Option<char>,
    prefix: String,
    suffix: String,
    start: u32,
    shown: u32,
}

#[derive(Clone)]
struct Now {
    style: Style,
    size: f32,
    upper: bool,
    link: Option<Rc<str>>,
}

struct Odf<'a> {
    zip: &'a Zip,
    doc: Doc,
    /// By family and name.
    styles: HashMap<(String, String), Named>,
    lists: HashMap<String, Vec<Level>>,
    outline: Vec<Level>,
    heads: [u32; 10],
    /// The last number in each kind of list, for those that go on after a break.
    counts: HashMap<(String, usize), u32>,
    line: Line,
    space: bool,
    after: Vec<Block>,
    deep: usize,
    cells: usize,
    seen: Seen,
    /// In slides, every box is looked at on its own.
    slides: bool,
}

pub fn read(zip: &Zip, kind: &str) -> Result<Doc, String> {
    let xml = text(zip, "content.xml")?;
    let mut o = Odf { zip, doc: Doc::default(), styles: HashMap::new(), lists: HashMap::new(), outline: Vec::new(), heads: [0; 10], counts: HashMap::new(), line: Line::default(), space: true, after: Vec::new(), deep: 0, cells: 0, seen: Seen::new(), slides: false };
    if let Some(s) = zip.read_xml("styles.xml") {
        let fonts = fonts(&s);
        o.read_styles(&s, &fonts);
        if let Some(m) = s.find("master-page").and_then(|m| m.attr("page-layout-name")) {
            let layout = s.all("page-layout").into_iter().find(|l| l.attr("name") == Some(m));
            let way = layout.and_then(|l| l.child("page-layout-properties")).and_then(|p| p.attr("writing-mode"));
            o.doc.vertical = way.is_some_and(|w| w.starts_with("tb"));
        }
        let d = s.all("default-style").into_iter().find(|d| d.attr("family") == Some("paragraph")).and_then(|d| d.find("text-properties"));
        if let Some(l) = d.and_then(|d| d.attr("language")).filter(|l| *l != "none" && *l != "zxx") {
            o.doc.meta.language = l.into();
        }
    }
    // Only what comes before the body, which can be far too long for one tree.
    let cut = xml.find("<office:body").unwrap_or(xml.len());
    let top = crate::books::xml::parse(&xml[..cut]);
    let fonts = fonts(&top);
    o.read_styles(&top, &fonts);
    if let Some(m) = zip.read_xml("meta.xml") {
        let get = |n: &str| m.find(n).map(|e| e.text()).unwrap_or_default();
        o.doc.meta.title = get("title");
        o.doc.meta.author = Some(get("creator")).filter(|c| !c.is_empty()).unwrap_or_else(|| get("initial-creator"));
    }
    let body = &xml[cut..];
    if kind.contains("spreadsheet") || kind.is_empty() && body.contains("<office:spreadsheet") {
        o.sheets(body)?;
    } else if kind.contains("presentation") || kind.contains("graphics") || kind.is_empty() && body.contains("<office:presentation") {
        o.slides(body)?;
    } else {
        let mut out = Vec::new();
        each(body, "text", &mut |name, s| {
            if name == "section" && s.len() > 4 << 20 {
                each(s, "section", &mut |_, s| o.block(&piece(s), &mut out).map(|_| true))?;
            } else {
                o.block(&piece(s), &mut out)?;
            }
            Ok(true)
        })?;
        o.doc.blocks = build(out, true);
    }
    Ok(o.doc)
}

fn fonts(x: &El) -> HashMap<String, String> {
    x.all("font-face").iter().filter_map(|f| Some((f.attr("name")?.to_string(), format!("{} {}", f.attr("font-family").unwrap_or(""), if f.attr("font-pitch") == Some("fixed") { "monospace" } else { "" })))).collect()
}

/// "2.5cm" in points.
fn length(s: Option<&str>) -> Option<f32> {
    let s = s?.trim();
    let (n, unit) = s.split_at(s.find(|c: char| c.is_alphabetic() || c == '%').unwrap_or(s.len()));
    let n: f32 = n.parse().ok()?;
    Some(match unit {
        "cm" => n * 72.0 / 2.54,
        "mm" => n * 72.0 / 25.4,
        "in" => n * 72.0,
        "pc" => n * 12.0,
        "px" => n * 0.75,
        "pt" => n,
        _ => return None,
    })
}

fn count(e: &El, name: &str) -> usize {
    e.attr(name).and_then(|n| n.parse().ok()).unwrap_or(1)
}

impl Odf<'_> {
    fn read_styles(&mut self, x: &El, fonts: &HashMap<String, String>) {
        for s in x.all("style").into_iter().take(100_000) {
            let (Some(family), Some(name)) = (s.attr("family"), s.attr("name")) else { continue };
            let mut n = Named { parent: s.attr("parent-style-name").map(String::from), name: s.attr("display-name").unwrap_or(name).replace("_20_", " ").to_lowercase(), list: s.attr("list-style-name").map(String::from), ..Default::default() };
            for p in s.els() {
                match p.name.as_str() {
                    "text-properties" => {
                        let has = |a: &str| p.attr(a);
                        n.bold = has("font-weight").map(|w| w == "bold" || w.parse::<u32>().is_ok_and(|w| w >= 600));
                        n.italic = has("font-style").map(|s| s != "normal");
                        n.under = has("text-underline-style").map(|s| s != "none");
                        n.strike = has("text-line-through-style").or(has("text-line-through-type")).map(|s| s != "none");
                        n.hidden = has("display").map(|d| d == "none");
                        n.upper = has("text-transform").map(|t| t == "uppercase");
                        n.code = has("font-name").map(|f| mono(f) || fonts.get(f).is_some_and(|f| mono(f))).or(has("font-family").map(mono));
                        n.color = has("color").map(hex);
                        n.size = has("font-size").and_then(|s| length(Some(s)).or(s.strip_suffix('%').and_then(|p| p.parse::<f32>().ok()).map(|p| p * 0.12)));
                        n.shift = has("text-position").map(|t| match t.split(' ').next().unwrap_or("") {
                            "super" => 1,
                            "sub" => -1,
                            v => v.trim_end_matches('%').parse::<f32>().map_or(0, |v| v.signum() as i8 * (v != 0.0) as i8),
                        });
                        if has("text-emphasize").is_some_and(|e| e != "none") {
                            n.bold = Some(true);
                        }
                    }
                    "paragraph-properties" => {
                        n.align = p.attr("text-align").map(|a| match a {
                            "center" => Align::Center,
                            "end" | "right" => Align::End,
                            "justify" => Align::Justify,
                            _ => Align::Start,
                        });
                        n.before = p.attr("break-before").map(|b| b == "page");
                        n.ruled = p.attr("border-bottom").or(p.attr("border-top")).or(p.attr("border")).map(|b| b != "none");
                        n.after = p.attr("break-after").map(|b| b == "page");
                    }
                    "table-properties" => n.gone = p.attr("display") == Some("false"),
                    _ => {}
                }
            }
            if s.attr("master-page-name").is_some_and(|m| !m.is_empty()) && family == "paragraph" {
                n.before = Some(true);
            }
            self.styles.insert((family.into(), name.into()), n);
        }
        let level = |l: &El| Level {
            dot: l.name.contains("bullet") || l.name.contains("image"),
            kind: l.attr("num-format").and_then(|f| f.chars().next()),
            prefix: l.attr("num-prefix").unwrap_or("").into(),
            suffix: l.attr("num-suffix").unwrap_or("").into(),
            start: l.attr("start-value").and_then(|s| s.parse().ok()).unwrap_or(1),
            shown: l.attr("display-levels").and_then(|s| s.parse().ok()).unwrap_or(1),
        };
        for l in x.all("list-style") {
            self.lists.insert(l.attr("name").unwrap_or("").into(), l.els().take(10).map(level).collect());
        }
        if let Some(l) = x.find("outline-style") {
            self.outline = l.els().take(10).map(level).collect();
        }
    }

    /// A style with all that it takes over from others.
    fn named(&self, family: &str, name: Option<&str>) -> Named {
        let mut out = Named::default();
        let (mut at, mut left) = (name.map(String::from), 20);
        while let (Some(s), 1..) = (at.take().and_then(|n| self.styles.get(&(family.to_string(), n))), left) {
            if out.name.is_empty() || !known(&out.name) {
                out.name = s.name.clone();
            }
            out.gone |= s.gone;
            out.under(s);
            at = s.parent.clone();
            left -= 1;
        }
        out
    }

    fn block(&mut self, e: &El, out: &mut Vec<Piece>) -> Result<(), String> {
        if self.deep >= DEEPEST {
            return Ok(());
        }
        match e.name.as_str() {
            "p" | "h" => self.para(e, out),
            "list" => self.list(e, None, 0, out),
            "table" => {
                let t = self.table(e)?;
                out.push(Block::Table(t).into());
                Ok(())
            }
            "section" | "index-body" | "numbered-paragraph" | "index-title" => {
                if e.attr("display") == Some("none") {
                    return Ok(());
                }
                e.els().try_for_each(|k| self.block(k, out))
            }
            "table-of-content" | "alphabetical-index" | "illustration-index" | "table-index" | "user-index" | "object-index" => {
                let from = out.len();
                e.child("index-body").map(|b| self.block(b, out)).transpose()?;
                out[from..].iter_mut().for_each(|p| {
                    p.toc = true;
                    // Not a chapter of its own.
                    if let Some(Block::Heading(_, t)) = &mut p.block {
                        p.block = Some(Block::Para(std::mem::take(t), Align::Start));
                    }
                });
                Ok(())
            }
            "bibliography" => e.child("index-body").map_or(Ok(()), |b| self.block(b, out)),
            "frame" | "custom-shape" | "rect" | "g" | "ellipse" | "a" | "circle" | "polygon" | "path" | "line" | "connector" => {
                self.shape(e, &None)?;
                out.extend(self.after.drain(..).map(Piece::from));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn inside(&mut self, e: &El) -> Result<Vec<Block>, String> {
        if self.deep >= DEEPEST {
            return Ok(Vec::new());
        }
        self.deep += 1;
        let (line, after, space) = (std::mem::take(&mut self.line), std::mem::take(&mut self.after), self.space);
        let mut out = Vec::new();
        e.els().try_for_each(|k| self.block(k, &mut out))?;
        (self.line, self.after, self.space) = (line, after, space);
        self.deep -= 1;
        Ok(build(out, false))
    }

    fn para(&mut self, e: &El, out: &mut Vec<Piece>) -> Result<(), String> {
        let named = self.named("paragraph", e.attr("style-name"));
        let level = match e.attr("outline-level").and_then(|l| l.parse::<u8>().ok()) {
            Some(l) if e.name == "h" => Some(l.clamp(1, 10)),
            _ if e.name == "h" => Some(1),
            _ => named.name.strip_prefix("heading ").and_then(|n| n.parse().ok()).or((named.name == "title").then_some(1)),
        };
        let mut style = Style::default();
        if level.is_none() {
            (style.bold, style.italic, style.under, style.strike, style.code) = (named.bold == Some(true), named.italic == Some(true), named.under == Some(true), named.strike == Some(true), named.code == Some(true));
        }
        self.space = true;
        let now = Now { style, size: named.size.unwrap_or(12.0), upper: named.upper == Some(true), link: None };
        if named.hidden != Some(true) {
            self.line(e, &now)?;
        }
        let size = self.line.size();
        let t = self.line.done();
        let full = !plain(&t).trim().is_empty() || t.iter().any(|i| matches!(i, Inline::Picture(_)));
        let mut b = vec![match level.filter(|_| full && plain(&t).chars().count() < 300) {
            Some(l) => Block::Heading(l.min(6), t),
            None => {
                let things = t.iter().any(|i| !matches!(i, Inline::Text(..) | Inline::Break));
                let ruled = t.is_empty() && named.ruled == Some(true);
                let p = if ruled { Block::Rule } else { Block::Para(if full || things { t } else { Vec::new() }, named.align.unwrap_or_default()) };
                if full && named.name == "quotations" { Block::Quote(vec![p]) } else { p }
            }
        }];
        if let (Block::Heading(..), "h", Some(l)) = (&b[0], e.name.as_str(), level) {
            let shown = self.number_heading(l as usize, e);
            if !shown.is_empty() {
                label(&mut b, &shown);
            }
        }
        if named.before == Some(true) {
            out.push(Block::PageBreak.into());
        }
        let things = std::mem::take(&mut self.after);
        if !(b[0] == Block::Para(Vec::new(), named.align.unwrap_or_default()) && !things.is_empty()) {
            let toc = named.name.starts_with("contents ") && named.name != "contents heading" || named.name.starts_with("index ");
            out.push(Piece { block: b.pop(), size, toc, ..Default::default() });
        }
        out.extend(things.into_iter().map(Piece::from));
        if named.after == Some(true) {
            out.push(Block::PageBreak.into());
        }
        Ok(())
    }

    fn number_heading(&mut self, l: usize, e: &El) -> String {
        let Some(o) = self.outline.get(l - 1).cloned() else { return String::new() };
        if e.attr("is-list-header") == Some("true") {
            return String::new();
        }
        self.heads[l - 1] = if self.heads[l - 1] == 0 || e.attr("restart-numbering") == Some("true") { o.start } else { self.heads[l - 1].saturating_add(1) };
        self.heads[l..].fill(0);
        let Some(_) = o.kind else { return String::new() };
        let from = l.saturating_sub(o.shown.max(1) as usize);
        let parts: Vec<String> = (from..l).filter_map(|i| Some(numeral(self.heads[i].max(1), self.outline.get(i)?.kind?))).collect();
        format!("{}{}{}", o.prefix, parts.join("."), o.suffix).trim().into()
    }

    fn list(&mut self, e: &El, style: Option<&str>, level: usize, out: &mut Vec<Piece>) -> Result<(), String> {
        if self.deep >= DEEPEST {
            return Ok(());
        }
        let name = e.attr("style-name").or(style).unwrap_or("").to_string();
        let l = self.lists.get(&name).and_then(|l| l.get(level)).cloned();
        let key = (name.clone(), level);
        let goes_on = e.attr("continue-numbering") == Some("true") || e.attr("continue-list").is_some();
        let mut n = self.counts.get(&key).copied().filter(|_| goes_on).unwrap_or(l.as_ref().map_or(1, |l| l.start).wrapping_sub(1));
        self.deep += 1;
        for i in e.els().filter(|i| i.name == "list-item" || i.name == "list-header") {
            // One that only holds the next level isn't counted.
            let mut first = i.name == "list-item" && i.els().next().is_some_and(|k| k.name != "list");
            if first {
                n = i.attr("start-value").and_then(|s| s.parse().ok()).unwrap_or(n.wrapping_add(1));
                self.counts.insert(key.clone(), n);
            }
            for k in i.els() {
                if k.name == "list" {
                    self.list(k, Some(&name), level + 1, out)?;
                    continue;
                }
                let from = out.len();
                self.block(k, out)?;
                for p in &mut out[from..] {
                    match &mut p.block {
                        // A heading keeps its number, but is no item.
                        Some(Block::Heading(_, t)) => {
                            let has = plain(t).starts_with(|c: char| c.is_ascii_digit());
                            if let (true, false, Some((l, k))) = (first, has, l.as_ref().filter(|l| !l.dot).and_then(|l| Some((l, l.kind?)))) {
                                t.insert(0, Inline::Text(self.shown(&name, l, level, n, k) + " ", Style::default()));
                            }
                        }
                        Some(Block::PageBreak) | None => continue,
                        Some(_) => {
                            p.level = (level + !first as usize) as u8;
                            if first {
                                p.mark = self.mark(&name, l.as_ref(), level, n);
                            }
                        }
                    }
                    first = false;
                }
            }
        }
        self.deep -= 1;
        Ok(())
    }

    fn mark(&self, name: &str, l: Option<&Level>, level: usize, n: u32) -> Mark {
        let Some(l) = l.filter(|l| !l.dot) else { return Mark::Dot };
        match l.kind {
            Some('1') if l.shown < 2 && !l.prefix.contains(char::is_alphanumeric) && !l.suffix.contains(char::is_alphanumeric) => Mark::Number(n),
            Some(k) => Mark::Label(self.shown(name, l, level, n, k)),
            None => Mark::None,
        }
    }

    fn shown(&self, name: &str, l: &Level, level: usize, n: u32, kind: char) -> String {
        let from = (level + 1).saturating_sub(l.shown.max(1) as usize);
        let mut s = l.prefix.clone();
        for i in from..level {
            let k = self.lists.get(name).and_then(|l| l.get(i)).and_then(|l| l.kind).unwrap_or('1');
            s += &format!("{}.", numeral(self.counts.get(&(name.to_string(), i)).copied().unwrap_or(1), k));
        }
        s + &numeral(n, kind) + &l.suffix
    }

    fn table(&mut self, e: &El) -> Result<Table, String> {
        let mut t = Table::default();
        self.rows(e, false, &mut t)?;
        Ok(t)
    }

    /// Counts something that is there several times.
    fn many(&mut self, e: &El, times: usize) -> Result<(), String> {
        self.cells = self.cells.saturating_add(if times > 1 { weight(e).saturating_mul(times) } else { 1 });
        if self.cells > MOST_CELLS { Err(tr(LARGE).into()) } else { Ok(()) }
    }

    fn rows(&mut self, e: &El, head: bool, t: &mut Table) -> Result<(), String> {
        for r in e.els() {
            match r.name.as_str() {
                "table-header-rows" => self.rows(r, true, t)?,
                "table-rows" | "table-row-group" => self.rows(r, head, t)?,
                "table-row" => {
                    let mut row = Vec::new();
                    for c in r.els().filter(|c| c.name == "table-cell") {
                        let n = count(c, "number-columns-repeated").clamp(1, 100);
                        self.many(c, n)?;
                        let cell = Cell { blocks: self.inside(c)?, across: count(c, "number-columns-spanned").clamp(1, 1000) as u16, down: count(c, "number-rows-spanned").clamp(1, 60_000) as u16 };
                        row.extend(vec![cell; n]);
                    }
                    let n = count(r, "number-rows-repeated").clamp(1, 100);
                    if n > 1 {
                        for c in r.els() {
                            self.many(c, (n - 1) * count(c, "number-columns-repeated").clamp(1, 100))?;
                        }
                    }
                    for _ in 0..n {
                        if head && t.head == t.rows.len() {
                            t.head += 1;
                        }
                        t.rows.push(row.clone());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn put(&mut self, t: &str, now: &Now) {
        let up;
        let t = if now.upper {
            up = t.to_uppercase();
            &up
        } else {
            t
        };
        self.line.text(&now.link, t, now.style, now.size);
    }

    fn line(&mut self, e: &El, now: &Now) -> Result<(), String> {
        for k in &e.kids {
            let k = match k {
                Node::El(k) => k,
                Node::Text(t) => {
                    let mut s = String::with_capacity(t.len());
                    for c in t.chars() {
                        let white = matches!(c, ' ' | '\n' | '\t' | '\r');
                        if !(white && self.space) {
                            s.push(if white { ' ' } else { c });
                        }
                        self.space = white;
                    }
                    self.put(&s, now);
                    continue;
                }
            };
            match k.name.as_str() {
                "span" | "a" | "meta" | "meta-field" | "ruby-base" | "placeholder" => {
                    let s = self.named("text", k.attr("style-name"));
                    if s.hidden == Some(true) {
                        continue;
                    }
                    let mut n = now.clone();
                    let st = &mut n.style;
                    st.bold = s.bold.unwrap_or(st.bold);
                    st.italic = s.italic.unwrap_or(st.italic);
                    st.under = s.under.unwrap_or(st.under);
                    st.strike = s.strike.unwrap_or(st.strike);
                    st.code = s.code.unwrap_or(st.code);
                    st.color = s.color.unwrap_or(st.color);
                    if let Some(v) = s.shift {
                        (st.raised, st.lowered) = (v > 0, v < 0);
                    }
                    n.size = s.size.unwrap_or(n.size);
                    n.upper = s.upper.unwrap_or(n.upper);
                    if k.name == "a" {
                        // Links to headings look like "#Name|outline" and lead nowhere else.
                        n.link = k.attr("href").filter(|h| h.len() <= LONGEST_LINK).map(|h| h.split("|outline").next().unwrap_or(h).into());
                    }
                    self.line(k, &n)?;
                }
                "s" => {
                    let c = k.attr("c").and_then(|c| c.parse().ok()).unwrap_or(1usize).min(200);
                    self.put(&" ".repeat(c), now);
                    self.space = false;
                }
                "tab" => {
                    self.put("\t", now);
                    self.space = false;
                }
                "line-break" => {
                    self.line.add(&now.link, Inline::Break);
                    self.space = true;
                }
                "bookmark" | "bookmark-start" | "reference-mark" | "reference-mark-start" => {
                    if let Some(n) = k.attr("name") {
                        self.line.add(&None, Inline::Anchor(n.into()));
                    }
                }
                "bookmark-ref" | "reference-ref" => {
                    let link = k.attr("ref-name").map(|n| format!("#{n}").into());
                    self.line(k, &Now { link: now.link.clone().or(link), ..now.clone() })?;
                }
                "note" => {
                    if let Some(b) = k.child("note-body") {
                        let b = self.inside(b)?;
                        self.line.add(&now.link, Inline::Note(b));
                        self.space = false;
                    }
                }
                "ruby" => {
                    let line = std::mem::take(&mut self.line);
                    if let Some(b) = k.child("ruby-base") {
                        self.line(b, &Now { link: None, ..now.clone() })?;
                    }
                    let base = std::mem::replace(&mut self.line, line).done();
                    let top = k.child("ruby-text").map(|t| t.text()).unwrap_or_default();
                    self.line.add(&now.link, Inline::Ruby(base, top));
                    self.space = false;
                }
                "frame" | "custom-shape" | "rect" | "g" | "ellipse" | "circle" | "polygon" | "path" | "line" | "connector" | "control" => self.shape(k, &Some(now.clone()))?,
                "annotation" | "annotation-end" | "tracked-changes" | "change" | "change-start" | "change-end" | "soft-page-break" | "bookmark-end" | "alphabetical-index-mark" | "alphabetical-index-mark-start" | "toc-mark" | "toc-mark-start" | "user-index-mark" | "hidden-text" | "hidden-paragraph" | "number" | "script" | "event-listeners" | "ruby-text" => {}
                // Fields: what they show is their text.
                _ => self.line(k, now)?,
            }
        }
        Ok(())
    }

    /// Pictures, boxes with text and other drawings. In a line if they say so, else after it.
    fn shape(&mut self, e: &El, now: &Option<Now>) -> Result<(), String> {
        if self.deep >= DEEPEST {
            return Ok(());
        }
        match e.name.as_str() {
            "g" | "a" => {
                self.deep += 1;
                let r = e.els().try_for_each(|k| self.shape(k, &None));
                self.deep -= 1;
                return r;
            }
            "frame" => {}
            _ => {
                let mut b = self.inside(e)?;
                self.after.append(&mut b);
                return Ok(());
            }
        }
        let alt = e.child("desc").or(e.child("title")).map(|d| d.text()).unwrap_or_default();
        let width = length(e.attr("width")).filter(|w| *w > 1.0);
        for k in e.els() {
            match k.name.as_str() {
                "text-box" | "table" => {
                    let mut b = if k.name == "table" { vec![Block::Table(self.table(k)?)] } else { self.inside(k)? };
                    self.after.append(&mut b);
                    return Ok(());
                }
                "object" => {
                    let dir = unquote(k.attr("href").unwrap_or("")).trim_start_matches("./").trim_end_matches('/').to_string();
                    if dir.is_empty() || !fresh(&dir, &mut self.seen) {
                        continue;
                    }
                    let Some(x) = self.zip.read_xml(&format!("{dir}/content.xml")) else { continue };
                    if let Some(m) = x.find("math") {
                        let mut t = Vec::new();
                        math(m, now.as_ref().map(|n| n.style).unwrap_or_default(), &mut t);
                        match now {
                            Some(_) => t.into_iter().for_each(|i| self.line.add(&None, i)),
                            None => self.after.push(Block::Para(t, Align::Center)),
                        }
                        self.space = false;
                        return Ok(());
                    }
                    // A chart keeps the numbers it was made from.
                    if let Some(t) = x.find("chart").and_then(|c| c.find("table")) {
                        let mut t = self.table(t)?;
                        t.head = t.head.max(1);
                        self.after.push(Block::Table(t));
                        return Ok(());
                    }
                }
                "image" => {
                    let name = unquote(k.attr("href").unwrap_or(""));
                    let Some(picture) = shown(self.zip, name.trim_start_matches("./"), &mut self.doc, &mut self.seen) else { continue };
                    let shown = Shown { picture, alt, width: width.map(|w| if self.slides { w * 0.6 } else { w }) };
                    match now.as_ref().filter(|_| e.attr("anchor-type") == Some("as-char")) {
                        Some(n) => self.line.add(&n.link, Inline::Picture(shown)),
                        None => self.after.push(Block::Picture(shown)),
                    }
                    self.space = false;
                    return Ok(());
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn slides(&mut self, body: &str) -> Result<(), String> {
        self.slides = true;
        let outer = if body.contains("<office:drawing") { "drawing" } else { "presentation" };
        let mut n = 0;
        each(body, outer, &mut |name, s| {
            if name != "page" {
                return Ok(true);
            }
            let page = piece(s);
            n += 1;
            let (mut title, mut notes, mut found) = (Vec::new(), Vec::new(), Vec::new());
            for k in page.els() {
                let class = k.attr("class").unwrap_or("");
                // "Click to add text"
                if k.attr("placeholder") == Some("true") || matches!(class, "page" | "date-time" | "footer" | "header" | "page-number") {
                    continue;
                }
                if k.name == "notes" {
                    for f in k.els().filter(|f| matches!(f.attr("class"), None | Some("notes")) && f.attr("placeholder") != Some("true")) {
                        self.shape(f, &None)?;
                    }
                    notes = std::mem::take(&mut self.after);
                    continue;
                }
                self.shape(k, &None)?;
                let b = std::mem::take(&mut self.after);
                if class == "title" && title.is_empty() {
                    title = b;
                } else if !b.is_empty() {
                    found.push((length(k.attr("x")).zip(length(k.attr("y"))), b));
                }
            }
            self.doc.blocks.extend(super::pptx::slide(n, title, order(found), notes));
            Ok(true)
        })
    }

    fn sheets(&mut self, body: &str) -> Result<(), String> {
        each(body, "spreadsheet", &mut |name, s| {
            if name != "table" {
                return Ok(true);
            }
            let cut = s.find('>').map_or(s.len(), |i| i + 1);
            let head = piece(&s[..cut]);
            if self.named("table", head.attr("style-name")).gone {
                self.doc.hidden[2] += 1;
                return Ok(true);
            }
            let mut g = Grid::default();
            let (mut y, mut x) = (0u32, 0u32);
            self.sheet_rows(s, "table", &mut g, &mut y, &mut x)?;
            let table = g.done(&mut self.doc.hidden);
            if table.is_some() || !self.after.is_empty() {
                self.doc.blocks.push(Block::Heading(1, vec![Inline::Text(head.attr("name").unwrap_or("").into(), Style::default())]));
            }
            self.doc.blocks.extend(table);
            self.doc.blocks.append(&mut self.after);
            Ok(true)
        })
    }

    fn sheet_rows(&mut self, xml: &str, outer: &str, g: &mut Grid, y: &mut u32, col: &mut u32) -> Result<(), String> {
        each(xml, outer, &mut |name, s| {
            match name {
                "table-header-rows" | "table-rows" | "table-row-group" | "table-columns" | "table-header-columns" | "table-column-group" => self.sheet_rows(s, name, g, y, col)?,
                "shapes" => {
                    for k in piece(s).els() {
                        self.shape(k, &None)?;
                    }
                }
                "table-column" => {
                    let c = piece(s);
                    let n = count(&c, "number-columns-repeated").min(20_000) as u32;
                    if matches!(c.attr("visibility"), Some("collapse" | "filter")) {
                        g.hidden_columns.extend(*col..*col + n);
                    }
                    *col += n;
                }
                "table-row" => {
                    let r = piece(s);
                    let again = count(&r, "number-rows-repeated").min(2_000_000) as u32;
                    let from = *y;
                    *y = y.saturating_add(again);
                    if matches!(r.attr("visibility"), Some("collapse" | "filter")) {
                        if r.els().any(|c| c.name == "table-cell" && (!c.kids.is_empty() || c.attr("value").is_some())) {
                            g.hidden_rows.extend(from..*y);
                        }
                        return Ok(true);
                    }
                    let mut x = 0u32;
                    for c in r.els().filter(|c| c.name == "table-cell" || c.name == "covered-table-cell") {
                        let n = count(c, "number-columns-repeated").min(20_000) as u32;
                        let at = x;
                        x = x.saturating_add(n);
                        if c.name != "table-cell" || c.kids.is_empty() && c.attr("value").is_none() {
                            continue;
                        }
                        let mut blocks = self.inside(c)?;
                        blocks.retain(|b| !matches!(b, Block::Para(t, _) if t.is_empty()));
                        let number = matches!(c.attr("value-type"), Some("float" | "currency" | "percentage" | "date" | "time"));
                        if let (true, Some(v)) = (blocks.is_empty(), c.attr("value")) {
                            blocks = parts::cell(v, Style::default(), Align::End).blocks;
                        }
                        // Pictures that hang on a cell come after the table.
                        blocks.extract_if(.., |b| matches!(b, Block::Picture(_))).for_each(|b| self.after.push(b));
                        if blocks.is_empty() {
                            continue;
                        }
                        let bold = self.named("table-cell", c.attr("style-name")).bold == Some(true);
                        for b in &mut blocks {
                            if let Block::Para(t, a) = b {
                                if number {
                                    *a = Align::End;
                                }
                                for i in t {
                                    if let Inline::Text(_, s) = i {
                                        s.bold |= bold;
                                    }
                                }
                            }
                        }
                        self.many(c, (again as usize).saturating_mul(n as usize))?;
                        let (across, down) = (count(c, "number-columns-spanned") as u32, count(c, "number-rows-spanned") as u32);
                        if across > 1 || down > 1 {
                            g.merges.push((from, at, from.saturating_add(down.max(1) - 1), at.saturating_add(across.max(1) - 1)));
                        }
                        for r in 0..again {
                            for k in 0..n {
                                g.put(from + r, at + k, blocks.clone(), number);
                            }
                        }
                    }
                }
                _ => {}
            }
            Ok(true)
        })
    }
}

/// Names that mean something. Styles made by hand are passed over for the one they are made from.
fn known(name: &str) -> bool {
    ["heading ", "contents ", "index "].iter().any(|n| name.starts_with(n)) || matches!(name, "title" | "quotations")
}

#[cfg(test)]
mod tests {
    use super::super::made;
    use super::*;

    fn t(s: &str) -> Inline {
        Inline::Text(s.into(), Style::default())
    }

    fn p(s: &str) -> Block {
        Block::Para(vec![t(s)], Align::Start)
    }

    #[test]
    fn texts() {
        let d = made(
            "a.odt",
            &[
                ("mimetype", "application/vnd.oasis.opendocument.text"),
                ("meta.xml", "<office:meta><dc:title>T</dc:title><dc:creator>A</dc:creator></office:meta>"),
                ("Pictures/a.gif", "GIF89a----"),
                (
                    "content.xml",
                    r##"<office:document-content><office:automatic-styles><style:style style:name="B" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style><style:style style:name="P" style:family="paragraph"><style:paragraph-properties fo:break-before="page" fo:text-align="center"/></style:style>
                    <text:list-style style:name="L"><text:list-level-style-number text:level="1" style:num-format="1" style:num-suffix="."/><text:list-level-style-bullet text:level="2"/></text:list-style></office:automatic-styles>
                    <office:body><office:text><text:tracked-changes><text:deletion><text:p>no</text:p></text:deletion></text:tracked-changes><text:h text:outline-level="2">Head</text:h><text:p>a <text:span text:style-name="B">b</text:span><text:s text:c="2"/>c<text:line-break/>d<text:note><text:note-citation>1</text:note-citation><text:note-body><text:p>Note</text:p></text:note-body></text:note><text:ruby><text:ruby-base>漢</text:ruby-base><text:ruby-text>かん</text:ruby-text></text:ruby></text:p>
                    <text:list text:style-name="L"><text:list-item><text:p>one</text:p><text:list><text:list-item><text:p>in</text:p></text:list-item></text:list></text:list-item></text:list><text:p text:style-name="P">mid</text:p><text:list text:style-name="L" text:continue-numbering="true"><text:list-item><text:p>two</text:p></text:list-item></text:list>
                    <table:table><table:table-header-rows><table:table-row><table:table-cell table:number-columns-spanned="2"><text:p>h</text:p></table:table-cell><table:covered-table-cell/></table:table-row></table:table-header-rows><table:table-row><table:table-cell><text:p>x</text:p></table:table-cell><table:table-cell><text:p>y</text:p></table:table-cell></table:table-row></table:table>
                    <text:p><draw:frame svg:width="2.54cm"><draw:image xlink:href="Pictures/a.gif"/><svg:desc>alt</svg:desc></draw:frame></text:p></office:text></office:body></office:document-content>"##,
                ),
            ],
        )
        .unwrap();
        assert_eq!((d.meta.title.as_str(), d.meta.author.as_str()), ("T", "A"));
        assert_eq!(d.blocks[0], Block::Heading(2, vec![t("Head")]));
        let bold = Inline::Text("b".into(), Style { bold: true, ..Default::default() });
        assert_eq!(d.blocks[1], Block::Para(vec![t("a "), bold, t("  c"), Inline::Break, t("d"), Inline::Note(vec![p("Note")]), Inline::Ruby(vec![t("漢")], "かん".into())], Align::Start));
        assert_eq!(d.blocks[2..6], [Block::List(Some(1), vec![vec![p("one"), Block::List(None, vec![vec![p("in")]])]]), Block::PageBreak, Block::Para(vec![t("mid")], Align::Center), Block::List(Some(2), vec![vec![p("two")]])]);
        assert!(matches!(&d.blocks[6], Block::Table(t) if t.head == 1 && t.rows[0][0].across == 2));
        assert_eq!(d.blocks[7], Block::Picture(Shown { picture: 0, alt: "alt".into(), width: Some(72.0) }));
    }

    #[test]
    fn sheets_and_slides() {
        let d = made(
            "a.ods",
            &[("mimetype", "application/vnd.oasis.opendocument.spreadsheet"), ("content.xml", r#"<a><office:body><office:spreadsheet><table:table table:name="S"><table:table-column table:number-columns-repeated="2"/><table:table-row><table:table-cell><text:p>Day</text:p></table:table-cell><table:table-cell><text:p>N</text:p></table:table-cell><table:table-cell table:number-columns-repeated="16000"/></table:table-row><table:table-row table:number-rows-repeated="2"><table:table-cell office:value-type="date"><text:p>1.2.24</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="3"><text:p>3,00</text:p></table:table-cell></table:table-row><table:table-row table:number-rows-repeated="1048570"><table:table-cell table:number-columns-repeated="16384"/></table:table-row></table:table></office:spreadsheet></office:body></a>"#)],
        )
        .unwrap();
        assert_eq!(d.blocks[0], Block::Heading(1, vec![t("S")]));
        let Block::Table(x) = &d.blocks[1] else { panic!() };
        assert_eq!((x.head, x.rows.len(), x.rows[2][1].blocks[0].clone()), (1, 3, Block::Para(vec![t("3,00")], Align::End)));
        let d = made(
            "a.odp",
            &[("mimetype", "application/vnd.oasis.opendocument.presentation"), ("content.xml", r#"<a><office:body><office:presentation><draw:page draw:name="p1"><draw:frame presentation:class="outline" svg:x="1cm" svg:y="5cm"><draw:text-box><text:list><text:list-item><text:p>a</text:p></text:list-item></text:list></draw:text-box></draw:frame><draw:frame presentation:class="title"><draw:text-box><text:p>Hi</text:p></draw:text-box></draw:frame><presentation:notes><draw:frame presentation:class="notes"><draw:text-box><text:p>say it</text:p></draw:text-box></draw:frame></presentation:notes></draw:page></office:presentation></office:body></a>"#)],
        )
        .unwrap();
        assert_eq!(d.blocks, [Block::Heading(1, vec![t("Hi")]), Block::List(None, vec![vec![p("a")]]), Block::Quote(vec![p("say it")])]);
    }
}
