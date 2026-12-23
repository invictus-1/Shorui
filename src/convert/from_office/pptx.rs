//! PowerPoint: a heading per slide, and below it what is on the slide from top to bottom.

use crate::words::tr;
use std::{collections::HashMap, rc::Rc};

use super::{Rel, Seen, boxes, chart, exact, fresh, linked, points, rels};
use crate::{
    books::{xml::El, zip::Zip},
    convert::{
        doc::*,
        from_text::{
            numeral,
            parts::{DAMAGED, LARGE, Line, MOST_CELLS, Mark, Piece, all, build, hex, math, mono},
        },
    },
};

const DEEPEST: usize = 12;
/// How close to each other the tops of two things are that stand side by side, in points.
const NEAR: f32 = 24.0;

/// From top to bottom, and what is side by side from left to right. Places are in points.
pub(super) fn order(mut found: Vec<(Option<(f32, f32)>, Vec<Block>)>) -> Vec<Block> {
    let y = |f: &(Option<(f32, f32)>, Vec<Block>)| f.0.map_or(0.0, |p| p.1);
    found.sort_by(|a, b| y(a).total_cmp(&y(b)));
    let mut out = Vec::new();
    while !found.is_empty() {
        let top = y(&found[0]);
        let n = found.iter().take_while(|f| y(f) <= top + NEAR).count();
        let mut row: Vec<_> = found.drain(..n).collect();
        row.sort_by(|a, b| a.0.map_or(0.0, |p| p.0).total_cmp(&b.0.map_or(0.0, |p| p.0)));
        out.extend(row.into_iter().flat_map(|r| r.1));
    }
    out
}

/// One slide, put together.
pub(super) fn slide(n: usize, title: Vec<Block>, body: Vec<Block>, notes: Vec<Block>) -> Vec<Block> {
    let mut head: Vec<Inline> = Vec::new();
    for b in title {
        if let Block::Para(t, _) | Block::Heading(_, t) = b {
            if !head.is_empty() && !plain(&t).trim().is_empty() {
                head.push(Inline::Break);
            }
            head.extend(t);
        }
    }
    let mut body: Vec<Block> = body.into_iter().filter(|b| !matches!(b, Block::Para(t, _) if t.is_empty())).collect();
    if plain(&head).trim().is_empty() {
        // A short first line will do as its name.
        head = match body.first() {
            Some(Block::Para(t, _)) if (1..60).contains(&plain(t).trim().chars().count()) => match body.remove(0) {
                Block::Para(t, _) => t,
                _ => Vec::new(),
            },
            _ => vec![Inline::Text(n.to_string(), Style::default())],
        };
    }
    let mut out = vec![Block::Heading(1, head)];
    out.append(&mut body);
    let notes: Vec<Block> = notes.into_iter().filter(|b| !matches!(b, Block::Para(t, _) if plain(t).trim().is_empty())).collect();
    if !notes.is_empty() {
        out.push(Block::Quote(notes));
    }
    out
}

struct Deck<'a> {
    zip: &'a Zip,
    doc: Doc,
    rels: HashMap<String, Rel>,
    /// The slide's layout and the master below it.
    below: Vec<Rc<El>>,
    wide: f32,
    cells: usize,
    seen: Seen,
}

pub fn read(zip: &Zip, main: &str) -> Result<Doc, String> {
    let x = zip.read_xml(main).ok_or(tr(DAMAGED))?;
    let links = rels(zip, main);
    let mut slides: Vec<String> = Vec::new();
    for s in x.all("sldId").into_iter().take(20_000) {
        // Two ids, and only one of them is in the list.
        if let Some(r) = s.attrs.iter().filter(|a| a.0 == "id").find_map(|a| links.get(&a.1)) {
            slides.push(r.target.clone());
        }
    }
    if slides.is_empty() {
        return Err(tr(DAMAGED).into());
    }
    let wide = points(x.find("sldSz").and_then(|s| s.attr("cx"))).unwrap_or(960.0);
    let mut d = Deck { zip, doc: Doc::default(), rels: HashMap::new(), below: Vec::new(), wide, cells: 0, seen: Seen::new() };
    let mut parts: HashMap<String, Option<Rc<El>>> = HashMap::new();
    let mut get = |name: &str| parts.entry(name.into()).or_insert_with(|| zip.read_xml(name).map(Rc::new)).clone();
    for (i, name) in slides.iter().enumerate() {
        let Some(x) = zip.read_xml(name) else { continue };
        d.rels = rels(zip, name);
        let of = |links: &HashMap<String, Rel>, kind: &str| links.values().find(|r| r.kind == kind).map(|r| r.target.clone());
        d.below.clear();
        if let Some(l) = of(&d.rels, "slideLayout") {
            d.below.extend(get(&l));
            d.below.extend(of(&rels(zip, &l), "slideMaster").and_then(|m| get(&m)));
        }
        let (mut title, mut found) = (Vec::new(), Vec::new());
        if let Some(tree) = x.find("spTree") {
            d.shapes(tree, None, 0, &mut title, &mut found)?;
        }
        let mut notes = Vec::new();
        if let Some(n) = of(&d.rels, "notesSlide") {
            if let Some(x) = zip.read_xml(&n) {
                d.rels = rels(zip, &n);
                d.below.clear();
                for s in x.all("sp") {
                    // Only what is meant for the one who speaks, not the page number.
                    if let (None | Some("body"), Some(t)) = (s.find("ph").map(|p| p.attr("type").unwrap_or("body")), s.child("txBody")) {
                        notes.extend(d.text(t, false, None));
                    }
                }
            }
        }
        d.doc.blocks.extend(slide(i + 1, title, order(found), notes));
    }
    Ok(d.doc)
}

impl Deck<'_> {
    /// The place on the layout or master that a box on the slide fills.
    fn place(&self, ph: &El) -> Vec<&El> {
        let kind = |p: &El| match p.attr("type").unwrap_or("obj") {
            "ctrTitle" => "title".to_string(),
            "subTitle" | "obj" => "body".into(),
            k => k.to_string(),
        };
        self.below
            .iter()
            .enumerate()
            .filter_map(|(i, x)| {
                let all: Vec<&El> = x.all("sp").into_iter().filter(|s| s.find("ph").is_some()).collect();
                let same = |s: &&&El, by: bool| s.find("ph").is_some_and(|p| if by { p.attr("idx").is_some() && p.attr("idx") == ph.attr("idx") } else { kind(p) == kind(ph) });
                all.iter().find(|s| i == 0 && same(s, true)).or(all.iter().find(|s| same(s, false))).copied()
            })
            .collect()
    }

    fn shapes(&mut self, tree: &El, at: Option<(f32, f32)>, deep: usize, title: &mut Vec<Block>, found: &mut Vec<(Option<(f32, f32)>, Vec<Block>)>) -> Result<(), String> {
        if deep > DEEPEST {
            return Ok(());
        }
        let spot = |e: &El| {
            let o = e.find("xfrm")?.child("off")?;
            let n = |k: &str| o.attr(k)?.parse::<f32>().ok().map(|n| n / 12_700.0);
            Some((n("x")?, n("y")?))
        };
        for s in tree.els() {
            let info = s.find("cNvPr").filter(|_| s.name != "spTree");
            if info.and_then(|i| i.attr("hidden")).is_some_and(|h| h == "1" || h == "true") {
                continue;
            }
            let alt = info.and_then(|i| i.attr("descr")).unwrap_or("").split("Description automatically generated").next().unwrap_or("").trim().to_string();
            match s.name.as_str() {
                // Things in a group keep together, where the group is.
                "grpSp" => {
                    let here = at.or_else(|| s.child("grpSpPr").and_then(spot));
                    let mut inner = Vec::new();
                    self.shapes(s, None, deep + 1, title, &mut inner)?;
                    found.push((here, order(inner)));
                }
                "AlternateContent" => {
                    if let Some(c) = s.child("Choice").or(s.child("Fallback")) {
                        let n = found.len();
                        self.shapes(c, at, deep + 1, title, found)?;
                        if found.len() == n {
                            s.child("Fallback").map(|f| self.shapes(f, at, deep + 1, title, found)).transpose()?;
                        }
                    }
                }
                "sp" | "cxnSp" => {
                    let ph = s.find("ph");
                    let kind = ph.map(|p| p.attr("type").unwrap_or("obj")).unwrap_or("");
                    if matches!(kind, "dt" | "ftr" | "sldNum" | "hdr") {
                        continue;
                    }
                    let mut b = Vec::new();
                    if let Some(p) = s.child("spPr").and_then(|p| p.child("blipFill")) {
                        b.extend(self.picture(p, alt, None));
                    }
                    let dots = matches!(kind, "body" | "obj");
                    if let Some(t) = s.child("txBody") {
                        b.extend(self.text(t, dots, ph));
                    }
                    if matches!(kind, "title" | "ctrTitle") && title.is_empty() {
                        *title = b;
                    } else if !b.is_empty() {
                        let here = s.child("spPr").and_then(spot).or_else(|| self.place(ph?).iter().find_map(|p| spot(p)));
                        found.push((here.or(at), b));
                    }
                }
                "pic" => {
                    // Films and sounds show their first picture.
                    let width = points(s.find("xfrm").and_then(|x| x.child("ext")).and_then(|e| e.attr("cx")));
                    if let Some(b) = s.child("blipFill").and_then(|f| self.picture(f, alt, width)) {
                        let here = s.child("spPr").and_then(spot).or_else(|| self.place(s.find("ph")?).iter().find_map(|p| spot(p)));
                        found.push((here.or(at), vec![b]));
                    }
                }
                "graphicFrame" => {
                    let mut b = Vec::new();
                    if let Some(t) = s.find("tbl") {
                        b.push(Block::Table(self.table(t)?));
                    } else if let Some(r) = s.find("graphicData").and_then(|g| g.child("chart")).and_then(|c| self.rels.get(c.attr("id")?)).filter(|r| !r.outside && fresh(&r.target, &mut self.seen)) {
                        b = chart(self.zip, &r.target);
                    } else if let Some(r) = s.find("relIds").and_then(|c| self.rels.get(c.attr("dm")?)).filter(|r| !r.outside && fresh(&r.target, &mut self.seen)) {
                        b.extend(boxes(self.zip, &r.target));
                    } else if let Some(p) = s.find("pic").and_then(|p| p.child("blipFill")) {
                        b.extend(self.picture(p, alt, None));
                    }
                    if !b.is_empty() {
                        found.push((spot(s).or(at), b));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn picture(&mut self, fill: &El, alt: String, width: Option<f32>) -> Option<Block> {
        let b = fill.find("blip")?;
        let id = b.attr("embed").or(b.find("svgBlip").and_then(|s| s.attr("embed")))?;
        let picture = linked(self.zip, &self.rels, id, &mut self.doc, &mut self.seen)?;
        // As much of the paper as it took of the slide.
        let width = width.map(|w| (w / self.wide).min(1.0) * 450.0);
        Some(Block::Picture(Shown { picture, alt, width }))
    }

    fn table(&mut self, t: &El) -> Result<Table, String> {
        let first = t.child("tblPr").and_then(|p| p.attr("firstRow")).is_some_and(|f| f == "1" || f == "true");
        let mut out = Table { head: first as usize, rows: Vec::new() };
        for r in t.els().filter(|r| r.name == "tr") {
            let mut row = Vec::new();
            for c in r.els().filter(|c| c.name == "tc") {
                let is = |n: &str| c.attr(n).is_some_and(|v| v == "1" || v == "true");
                if is("hMerge") || is("vMerge") {
                    continue;
                }
                self.cells += 1;
                if self.cells > MOST_CELLS {
                    return Err(tr(LARGE).into());
                }
                let span = |n: &str| c.attr(n).and_then(|s| s.parse::<u16>().ok()).unwrap_or(1).clamp(1, 1000);
                let mut blocks = c.child("txBody").map(|t| self.text(t, false, None)).unwrap_or_default();
                blocks.retain(|b| !matches!(b, Block::Para(t, _) if t.is_empty()));
                row.push(Cell { blocks, across: span("gridSpan"), down: span("rowSpan") });
            }
            out.rows.push(row);
        }
        if out.rows.len() < 2 {
            out.head = 0;
        }
        Ok(out)
    }

    /// What a box says. `dots`: it's one whose lines are the points of a list.
    fn text(&self, body: &El, dots: bool, ph: Option<&El>) -> Vec<Block> {
        let below = ph.filter(|_| dots).map(|p| self.place(p)).unwrap_or_default();
        let master = self.below.last().and_then(|m| m.find("bodyStyle")).filter(|_| dots);
        let mut out: Vec<Piece> = Vec::new();
        let mut counts: HashMap<u8, u32> = HashMap::new();
        for p in body.els().filter(|p| p.name == "p") {
            let empty = El::default();
            let pr = p.child("pPr").unwrap_or(&empty);
            let level = pr.attr("lvl").and_then(|l| l.parse::<u8>().ok()).unwrap_or(0).min(8);
            let name = format!("lvl{}pPr", level + 1);
            // The first to say something about the dot counts.
            let says = |e: &El| e.els().find(|k| matches!(k.name.as_str(), "buNone" | "buChar" | "buAutoNum" | "buBlip")).map(|k| (k.name.clone(), k.attr("type").unwrap_or("").to_string(), k.attr("startAt").and_then(|s| s.parse::<u32>().ok())));
            let lists = [body.child("lstStyle")].into_iter().chain(below.iter().map(|b| b.find("lstStyle"))).chain([master]).flatten();
            let dot = says(pr).or_else(|| lists.filter_map(|l| l.child(&name)).find_map(says)).or(dots.then(|| ("buChar".into(), String::new(), None)));
            let mut line = Line::default();
            self.line(p, &mut line);
            let t = line.done();
            let full = !plain(&t).trim().is_empty();
            let mark = match dot.filter(|_| full) {
                Some((k, ..)) if k == "buNone" => Mark::None,
                Some((k, kind, start)) if k == "buAutoNum" => {
                    let n = counts.get(&level).map_or(start.unwrap_or(1), |n| n.saturating_add(1));
                    counts.insert(level, n);
                    let kind_ = match &kind {
                        k if k.starts_with("alphaLc") => 'a',
                        k if k.starts_with("alphaUc") => 'A',
                        k if k.starts_with("romanLc") => 'i',
                        k if k.starts_with("romanUc") => 'I',
                        _ => '1',
                    };
                    match kind_ {
                        '1' => Mark::Number(n),
                        k => Mark::Label(numeral(n, k) + if kind.contains("Paren") { ")" } else { "." }),
                    }
                }
                Some(_) => Mark::Dot,
                None => Mark::None,
            };
            if !matches!(mark, Mark::Number(_) | Mark::Label(_)) && full {
                counts.remove(&level);
            }
            counts.retain(|l, _| *l <= level || !full);
            let align = match pr.attr("algn") {
                Some("ctr") => Align::Center,
                Some("r") => Align::End,
                Some("just" | "dist") => Align::Justify,
                _ => Align::Start,
            };
            let level = if mark == Mark::None { 0 } else { level };
            out.push(Piece { block: Some(Block::Para(if full { t } else { Vec::new() }, align)), mark, level, ..Default::default() });
        }
        // One point alone isn't a list, but a line.
        if let [p] = &mut out[..] {
            p.mark = Mark::None;
        }
        let mut b = build(out, false);
        // A whole box in bold is only its look.
        if let [Block::Para(t, _)] = &mut b[..] {
            if t.len() == 1 && all(t, &|s| s.bold) && plain(t).chars().count() > 80 {
                if let Inline::Text(_, s) = &mut t[0] {
                    s.bold = false;
                }
            }
        }
        b
    }

    fn line(&self, p: &El, out: &mut Line) {
        for r in p.els() {
            match r.name.as_str() {
                "r" | "fld" => {
                    let empty = El::default();
                    let pr = r.child("rPr").unwrap_or(&empty);
                    let yes = |n: &str| pr.attr(n).is_some_and(|v| v == "1" || v == "true");
                    let shift = pr.attr("baseline").and_then(|b| b.parse::<i32>().ok()).unwrap_or(0);
                    let style = Style {
                        bold: yes("b"),
                        italic: yes("i"),
                        under: pr.attr("u").is_some_and(|u| u != "none"),
                        strike: pr.attr("strike").is_some_and(|s| s != "noStrike"),
                        code: pr.child("latin").and_then(|l| l.attr("typeface")).is_some_and(mono),
                        raised: shift > 0,
                        lowered: shift < 0,
                        color: pr.child("solidFill").and_then(|f| f.child("srgbClr")).and_then(|c| hex(c.attr("val")?)),
                    };
                    let link = pr.child("hlinkClick").and_then(|h| self.rels.get(h.attr("id")?)).filter(|r| r.outside).map(|r| Rc::from(r.target.as_str()));
                    let mut t = String::new();
                    r.els().filter(|k| k.name == "t").for_each(|k| exact(k, &mut t));
                    // A line break in the middle of the text.
                    for (i, part) in t.split(['\u{b}', '\n']).enumerate() {
                        if i > 0 {
                            out.add(&link, Inline::Break);
                        }
                        out.text(&link, part, style, 12.0);
                    }
                }
                "br" => out.add(&None, Inline::Break),
                "oMathPara" | "oMath" | "m" => {
                    let mut t = Vec::new();
                    r.els().for_each(|k| math(k, Style::default(), &mut t));
                    t.into_iter().for_each(|i| out.add(&None, i));
                }
                "AlternateContent" => {
                    if let Some(c) = r.child("Choice").or(r.child("Fallback")) {
                        self.line(c, out);
                    }
                }
                _ => {}
            }
        }
    }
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
    fn decks() {
        let sp = |ph: &str, y: u32, text: &str| format!(r#"<p:sp><p:nvSpPr><p:cNvPr id="1"/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="{y}"/></a:xfrm></p:spPr><p:txBody>{text}</p:txBody></p:sp>"#);
        let l = |s: &str, lvl: u8| format!(r#"<a:p><a:pPr lvl="{lvl}"/><a:r><a:t>{s}</a:t></a:r></a:p>"#);
        let one = format!(
            "<p:sld><p:cSld><p:spTree>{}{}{}{}<p:graphicFrame><p:xfrm><a:off x=\"0\" y=\"9000000\"/></p:xfrm><a:graphic><a:graphicData><a:tbl><a:tblPr firstRow=\"1\"/><a:tr><a:tc gridSpan=\"2\"><a:txBody>{}</a:txBody></a:tc><a:tc hMerge=\"1\"/></a:tr><a:tr><a:tc><a:txBody>{}</a:txBody></a:tc><a:tc/></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>",
            sp("", 8_000_000, &l("below", 0)),
            sp(r#"<p:ph idx="1"/>"#, 2_000_000, &(l("a", 0) + &l("b", 1) + &l("c", 0))),
            sp(r#"<p:ph type="title"/>"#, 9, &l("Title", 0)),
            sp(r#"<p:ph type="sldNum"/>"#, 9, &l("7", 0)),
            l("h", 0),
            l("x", 0)
        );
        let d = made(
            "a.pptx",
            &[
                ("ppt/presentation.xml", r#"<p:presentation><p:sldMasterIdLst/><p:sldIdLst><p:sldId id="256" r:id="r1"/></p:sldIdLst></p:presentation>"#),
                ("ppt/_rels/presentation.xml.rels", r#"<Relationships><Relationship Id="r1" Type="x/slide" Target="slides/slide1.xml"/></Relationships>"#),
                ("ppt/slides/slide1.xml", &one),
                ("ppt/slides/_rels/slide1.xml.rels", r#"<Relationships><Relationship Id="n" Type="x/notesSlide" Target="../notes.xml"/></Relationships>"#),
                ("ppt/notes.xml", &format!("<p:notes>{}</p:notes>", sp(r#"<p:ph type="body"/>"#, 0, &l("note", 0)))),
            ],
        )
        .unwrap();
        assert_eq!(d.blocks[..3], [Block::Heading(1, vec![t("Title")]), Block::List(None, vec![vec![p("a"), Block::List(None, vec![vec![p("b")]])], vec![p("c")]]), p("below")]);
        assert!(matches!(&d.blocks[3], Block::Table(t) if t.head == 1 && t.rows[0][0].across == 2 && t.rows[1].len() == 2));
        assert_eq!(d.blocks[4], Block::Quote(vec![p("note")]));
    }
}
