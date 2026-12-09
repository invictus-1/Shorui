//! From lines in reading order to a document: running heads left out, paragraphs put together
//! again across lines, columns and pages, and headings, lists and footnotes told apart.

use std::collections::{HashMap, HashSet};

use super::{
    layout::{Area, Item, Line, Span, TableCell, common, rtl, solid, turned},
    read::Target,
};
use crate::convert::doc::{Align, Block, Cell, Doc, Inline, Shown, Style, Table};

/// A page that has been read.
#[derive(Default)]
pub struct Sheet {
    pub areas: Vec<Area>,
    pub w: f32,
    pub h: f32,
    pub vertical: bool,
    /// Which way its text runs on an upright page.
    pub turn: u8,
    /// Its text was read off a picture, so places are only about right.
    pub scan: bool,
    pub links: Vec<Target>,
}

/// A bookmark.
pub struct Mark {
    pub depth: u8,
    pub title: String,
    pub page: usize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sign {
    Dot(char),
    /// What kind of number, and which.
    Number(u8, u32),
}

enum Kind {
    Words,
    Toc,
    Code(String),
    Block(Block),
    Pause,
}

/// A paragraph, or something between two of them.
struct Par {
    kind: Kind,
    spans: Vec<Span>,
    text: String,
    lines: usize,
    size: f32,
    bold: bool,
    page: usize,
    y: f32,
    x0: f32,
    /// Where its other lines start.
    hang: f32,
    /// The column.
    l: f32,
    /// More room before it than between lines.
    gap: bool,
    /// The last line goes to the end.
    full: bool,
    align: Align,
    sign: Option<(Sign, usize)>,
}

struct Flow<'a> {
    pages: &'a [Sheet],
    notes: Vec<Vec<Line>>,
    words: HashSet<String>,
    body: f32,
    color: u32,
    /// Usual distance of two lines, by their size times four.
    leads: HashMap<i32, f32>,
    margins: HashMap<(i32, bool), [f32; 2]>,
    /// Paragraphs start a little to the right.
    indents: bool,
    /// Nearly everything is in a font for code, so that says nothing.
    typed: bool,
}

fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn lines(s: &Sheet) -> impl Iterator<Item = &Line> {
    s.areas.iter().flat_map(|a| &a.items).filter_map(|i| if let Item::Line(l) = i { Some(l) } else { None })
}

pub fn build(mut pages: Vec<Sheet>, marks: &[Mark], doc: &mut Doc) {
    heads(&mut pages);
    ornaments(&mut pages);
    let body = common(pages.iter().flat_map(lines).map(|l| (l.size, l.text().len()))).max(1.0);
    let notes = footnotes(&mut pages, body);
    let (mut words, mut colors) = (HashSet::new(), HashMap::new());
    let (mut mono, mut all) = (0, 0);
    for l in pages.iter().flat_map(lines) {
        let text = l.text();
        all += text.len();
        mono += if l.mono { text.len() } else { 0 };
        for s in &l.spans {
            *colors.entry(s.color).or_insert(0) += s.text.len();
        }
        let mut parts: Vec<&str> = text.split_whitespace().collect();
        if parts.pop().is_some_and(|last| !last.ends_with('-')) && words.len() < 400_000 {
            parts.extend(text.split_whitespace().last());
        }
        words.extend(parts.iter().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).filter(|w| w.len() > 1));
    }
    let color = colors.into_iter().max_by_key(|c| (c.1, c.0)).map_or(0, |c| c.0);
    let mut apart: HashMap<i32, Vec<f32>> = HashMap::new();
    for a in pages.iter().flat_map(|p| &p.areas) {
        for p in a.items.windows(2) {
            if let [Item::Line(a), Item::Line(b)] = p {
                let d = b.base - a.base;
                if (a.size - b.size).abs() < 0.3 && d > 0.8 * a.size && d < 2.6 * a.size {
                    apart.entry(key(a.size)).or_default().push(d);
                }
            }
        }
    }
    let leads = apart.into_iter().map(|(k, mut v)| {
        // Lines of a paragraph are the closest there are: not the middle, but below it.
        v.sort_by(f32::total_cmp);
        (k, v[v.len() * 2 / 5])
    });
    let mut flow = Flow { leads: leads.collect(), margins: margins(&pages), pages: &pages, notes, words, body, color, indents: false, typed: mono * 10 > all * 7 };
    flow.indents = flow.indented();
    let mut pars = flow.paragraphs();
    let levels = flow.headings(&mut pars, marks);
    if doc.meta.title.is_empty() {
        let first = pars.iter().zip(&levels).take(12).filter(|(p, l)| l.is_some() && p.page < 2 && !["contents", "tableofcontents", "inhalt", "inhaltsverzeichnis", "目次"].contains(&letters(&p.text).as_str())).map(|(p, _)| p).max_by(|a, b| a.size.total_cmp(&b.size));
        doc.meta.title = first.map(|p| p.text.trim().chars().take(200).collect()).unwrap_or_default();
    }
    flow.blocks(pars, levels, doc);
    doc.vertical = pages.iter().filter(|p| p.vertical).count() * 2 > pages.iter().filter(|p| !p.areas.is_empty()).count();
}

fn key(size: f32) -> i32 {
    (size * 4.0).round() as i32
}

// ------------------------------------------------------------------ heads, ornaments, notes

/// A page number, or none.
fn number(t: &str) -> Option<i64> {
    let t = t.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let t = t.strip_prefix("page").or(t.strip_prefix("seite")).or(t.strip_prefix("p.")).unwrap_or(&t).trim();
    // "3 of 12", "3/12"
    let all = |t: &str| t.trim().parse::<u32>().is_ok();
    let t = ["/", "of", "von", "|"].iter().find_map(|s| t.split_once(s).filter(|p| all(p.0) && all(p.1))).map_or(t, |p| p.0.trim());
    let wide: String = t.chars().map(|c| if ('０'..='９').contains(&c) { char::from(b'0' + (c as u32 - '０' as u32) as u8) } else { c }).collect();
    if wide.len() < 6 && !wide.is_empty() {
        return wide.parse().ok().or_else(|| roman(&wide).map(i64::from));
    }
    None
}

fn roman(t: &str) -> Option<u32> {
    let v: Vec<u32> = t.chars().map(|c| Some(match c.to_ascii_lowercase() { 'i' => 1, 'v' => 5, 'x' => 10, 'l' => 50, 'c' => 100, _ => return None })).collect::<Option<_>>()?;
    let mut n = 0i64;
    for (i, &d) in v.iter().enumerate() {
        n += if v.get(i + 1).is_some_and(|&e| e > d) { -(d as i64) } else { d as i64 };
    }
    u32::try_from(n).ok().filter(|n| *n > 0)
}

/// Leaves out running heads and page numbers.
fn heads(pages: &mut [Sheet]) {
    struct Edge {
        at: (usize, usize),
        text: String,
        number: Option<i64>,
        y: f32,
        low: bool,
        size: f32,
        x: [f32; 2],
        alone: bool,
        gone: bool,
    }
    let mut edges: Vec<Vec<Edge>> = Vec::new();
    for p in pages.iter() {
        let high = if p.turn % 2 == 1 { p.w } else { p.h };
        let mut v: Vec<(f32, f32, (usize, usize), &Line)> = Vec::new();
        for (i, a) in p.areas.iter().enumerate() {
            for (k, item) in a.items.iter().enumerate() {
                if let Item::Line(l) = item {
                    let r = turned(l.place, p.w, p.h, p.turn);
                    v.push((r[1], r[3], (i, k), l));
                }
            }
        }
        let mut page = Vec::new();
        for top in [true, false] {
            v.sort_by(|a, b| if top { a.0.total_cmp(&b.0) } else { b.1.total_cmp(&a.1) });
            for (n, (y0, y1, at, l)) in v.iter().enumerate().take(6) {
                let near = y1 - y0 < 0.1 * high && if top { *y0 < 0.14 * high } else { *y1 > 0.86 * high };
                let next = v[n + 1..].iter().find(|o| if top { o.0 > y1 - 2.0 } else { o.1 < y0 + 2.0 });
                let alone = next.is_none_or(|o| if top { o.0 - y1 > 0.35 * l.size } else { y0 - o.1 > 0.35 * l.size });
                if !near || page.iter().any(|e: &Edge| e.at == *at) {
                    continue;
                }
                let text = l.text();
                let mut plain = String::new();
                for c in text.chars().filter(|c| !c.is_whitespace()) {
                    if !c.is_numeric() {
                        plain.extend(c.to_lowercase());
                    } else if !plain.ends_with('#') {
                        plain.push('#');
                    }
                }
                page.push(Edge { at: *at, number: number(&text), text: plain, y: *y0, low: *y0 > 0.88 * high, size: l.size, x: [l.place[0], l.place[2]], alone, gone: false });
            }
        }
        edges.push(page);
    }
    for p in 0..edges.len() {
        for k in 0..edges[p].len() {
            let e = &edges[p][k];
            let mut gone = false;
            for q in p.saturating_sub(4)..(p + 5).min(edges.len()) {
                let same = |o: &Edge| {
                    (o.y - e.y).abs() < 6.0
                        && match (o.number, e.number) {
                            (Some(a), Some(b)) => a - b == q as i64 - p as i64,
                            _ => o.text == e.text && o.text.chars().count() > 1 && ((o.x[0] - e.x[0]).abs() < 8.0 || (o.x[1] - e.x[1]).abs() < 8.0 || (o.x[0] + o.x[1] - e.x[0] - e.x[1]).abs() < 16.0 || (q + p) % 2 == 1),
                        }
                };
                gone |= q != p && edges[q].iter().any(same);
            }
            let only = e.alone && e.low && (e.number.is_some() || ["#/#", "page#of#", "page#", "seite#", "#von#", "-#-"].contains(&e.text.as_str()));
            edges[p][k].gone = gone || only;
        }
    }
    // Heads that are there once, of a short chapter: in the same place as the others.
    let mut slots: HashMap<(i32, i32), usize> = HashMap::new();
    for e in edges.iter().flatten().filter(|e| e.gone) {
        *slots.entry((e.y.round() as i32, key(e.size))).or_default() += 1;
    }
    for e in edges.iter_mut().flatten().filter(|e| !e.gone && e.alone) {
        e.gone = (-1..=1).filter_map(|d| slots.get(&(e.y.round() as i32 + d, key(e.size)))).sum::<usize>() >= 3;
    }
    for (p, page) in pages.iter_mut().zip(edges) {
        let gone: HashSet<(usize, usize)> = page.into_iter().filter(|e| e.gone).map(|e| e.at).collect();
        for (i, a) in p.areas.iter_mut().enumerate() {
            let mut k = 0;
            a.items.retain(|_| {
                k += 1;
                !gone.contains(&(i, k - 1))
            });
        }
        p.areas.retain(|a| !a.items.is_empty());
        // A head is often wider than the text.
        let (w, h, down) = (p.w, p.h, p.vertical);
        let across = |r: [f32; 4]| if down { [r[1], r[3]] } else { [r[0], r[2]] };
        let x = p.areas.iter().flat_map(|a| &a.items).map(|i| match i {
            Item::Line(l) => [l.x0, l.x1],
            Item::Table(_, r) | Item::Picture(r, _) | Item::Shown(_, r) => across(*r),
        }).fold([w.max(h), 0.0], |x: [f32; 2], y| [x[0].min(y[0]), x[1].max(y[1])]);
        for a in &mut p.areas {
            (a.x0, a.x1) = if a.full { (x[0], x[1]) } else { (a.x0.max(x[0]), a.x1.min(x[1])) };
        }
    }
}

/// Pictures that are on many pages in the same place are part of the design.
fn ornaments(pages: &mut [Sheet]) {
    let spot = |i: &Item| match i {
        Item::Shown(n, r) => Some((*n, (r[0] / 4.0).round() as i32, (r[1] / 4.0).round() as i32)),
        _ => None,
    };
    let mut count: HashMap<_, usize> = HashMap::new();
    for s in pages.iter().flat_map(|p| &p.areas).flat_map(|a| &a.items).filter_map(spot) {
        *count.entry(s).or_default() += 1;
    }
    let most = (pages.len() / 8).max(2);
    for a in pages.iter_mut().flat_map(|p| &mut p.areas) {
        a.items.retain(|i| spot(i).is_none_or(|s| count[&s] <= most));
    }
}

/// The sign a footnote starts with, and how much of the line it takes.
fn label(l: &Line) -> Option<(String, bool)> {
    let first = l.spans.first()?;
    let t = first.text.trim();
    let sign = |t: &str| t.chars().count() <= 3 && !t.is_empty() && (t.chars().all(|c| c.is_ascii_digit() || "⁰¹²³⁴⁵⁶⁷⁸⁹".contains(c)) || t.chars().all(|c| "*†‡§¶‖".contains(c)));
    if first.raised && sign(t) {
        return Some((t.into(), true));
    }
    let word = l.text();
    let word = word.split_whitespace().next()?;
    let bare = word.trim_end_matches(['.', ')']);
    (sign(bare) && l.text().len() > word.len() + 2).then(|| (bare.to_string(), false))
}

/// Takes the notes from the foot of each page and ties them to the raised numbers in its text.
fn footnotes(pages: &mut [Sheet], body: f32) -> Vec<Vec<Line>> {
    let mut notes: Vec<Vec<Line>> = Vec::new();
    for p in pages {
        let small = |i: &Item| matches!(i, Item::Line(l) if l.size < 0.93 * body);
        let mut found: Vec<(usize, usize, Vec<(String, Vec<Line>)>)> = Vec::new();
        for (n, a) in p.areas.iter().enumerate() {
            let start = a.items.len() - a.items.iter().rev().take_while(|i| small(i)).count();
            let below = |l: &Line| p.vertical || l.place[1] > 0.4 * p.h;
            let Some(from) = (start..a.items.len()).find(|&k| matches!(&a.items[k], Item::Line(l) if below(l) && label(l).is_some())) else { continue };
            let mut list: Vec<(String, Vec<Line>)> = Vec::new();
            for i in &a.items[from..] {
                let Item::Line(l) = i else { continue };
                let mut l = l.clone();
                let prev = list.last().and_then(|n| n.0.parse::<u32>().ok());
                // A number in a note's text isn't the next note.
                match label(&l).filter(|(s, raised)| *raised || prev.is_none() || s.parse().ok() == prev.map(|p| p + 1)) {
                    Some((s, raised)) => {
                        if raised {
                            l.spans.remove(0);
                        } else if let Some(f) = l.spans.first_mut() {
                            let t = f.text.trim_start();
                            f.text = t[t.find(char::is_whitespace).unwrap_or(t.len())..].to_string();
                        }
                        if let Some(f) = l.spans.first_mut() {
                            f.text = f.text.trim_start().to_string();
                        }
                        list.push((s, vec![l]));
                    }
                    None => list.iter_mut().last().into_iter().for_each(|n| n.1.push(l.clone())),
                }
            }
            found.push((n, from, list));
        }
        for (n, from, list) in found {
            let mut left = list.len();
            let mut spots = Vec::new();
            for (s, _) in &list {
                let spot = p.areas.iter().enumerate().find_map(|(i, a)| {
                    a.items.iter().enumerate().take(if i == n { from } else { usize::MAX }).find_map(|(k, item)| match item {
                        Item::Line(l) if l.size > 0.93 * body => l.spans.iter().position(|x| x.note == 0 && x.text.trim() == s && (x.raised || "⁰¹²³⁴⁵⁶⁷⁸⁹*†‡§¶".contains(s.as_str()))).map(|j| (i, k, j)),
                        _ => None,
                    })
                });
                left -= spot.is_some() as usize;
                spots.push(spot);
            }
            // All or none: half a list at the foot of a page helps nobody.
            if left > 0 {
                continue;
            }
            for (spot, (_, lines)) in spots.into_iter().flatten().zip(list) {
                notes.push(lines);
                if let Item::Line(l) = &mut p.areas[spot.0].items[spot.1] {
                    l.spans[spot.2].note = notes.len() as u32;
                }
            }
            p.areas[n].items.truncate(from);
        }
        p.areas.retain(|a| !a.items.is_empty());
    }
    notes
}

/// Pages with little on them still have the margins of the others.
fn margins(pages: &[Sheet]) -> HashMap<(i32, bool), [f32; 2]> {
    let mut sums: HashMap<(i32, bool), [HashMap<i32, usize>; 2]> = HashMap::new();
    for p in pages {
        for a in p.areas.iter().filter(|a| a.full && a.items.len() > 5) {
            let s = sums.entry((p.w as i32, p.vertical)).or_default();
            *s[0].entry(a.x0.round() as i32).or_default() += a.items.len();
            *s[1].entry(a.x1.round() as i32).or_default() += a.items.len();
        }
    }
    let best = |m: HashMap<i32, usize>| m.into_iter().max_by_key(|e| (e.1, e.0)).map_or(0.0, |e| e.0 as f32);
    sums.into_iter().map(|(k, s)| (k, s.map(best))).collect()
}

// ------------------------------------------------------------------ paragraphs

/// What a line starts with: the sign of a list, and how many bytes it takes.
fn sign(t: &str) -> Option<(Sign, usize)> {
    let first = t.chars().next()?;
    let n = first.len_utf8();
    let spaced = t[n..].starts_with(' ');
    if "•◦▪▫●○■□‣⁃➢➤✓✔❖◆◇▶►➔∙".contains(first) && t.len() > n || "-–*·oＯ・".contains(first) && (spaced || first == '・') && t.len() > n + 1 {
        return Some((Sign::Dot(first), t.len() - t[n..].trim_start().len()));
    }
    if let '①'..='⑳' = first {
        return Some((Sign::Number(9, first as u32 - '①' as u32 + 1), t.len() - t[n..].trim_start().len()));
    }
    let open = first == '(';
    let word = t.split_whitespace().next()?;
    let rest = t[word.len()..].trim_start();
    let close = word.ends_with(')');
    let inner = word.strip_suffix(['.', ')'])?;
    let inner = if open { &inner[1..] } else { inner };
    if open && !close || rest.is_empty() || inner.is_empty() || inner.len() > 4 {
        return None;
    }
    let style = if open { 3 } else if close { 6 } else { 0 };
    let value = if let Ok(v) = inner.parse::<u32>() {
        (v < 1000 && inner.bytes().all(|b| b.is_ascii_digit())).then_some((style, v))
    } else if inner.len() == 1 && first.is_ascii_alphabetic() | open {
        let c = inner.bytes().next()?;
        c.is_ascii_alphabetic().then(|| (style + 1, (c.to_ascii_lowercase() - b'a') as u32 + 1))
    } else {
        roman(inner).map(|v| (style + 2, v))
    };
    value.map(|(k, v)| (Sign::Number(k, v), t.len() - rest.len()))
}

fn ends(t: &str) -> bool {
    t.trim_end().trim_end_matches(['"', '”', '’', '\'', ')', '」', '』', '）', '»']).ends_with(['.', '!', '?', ':', '。', '！', '？', '…', '.']) || t.trim_end().ends_with(['」', '』'])
}

impl Flow<'_> {
    fn lead(&self, size: f32) -> f32 {
        (-1..=1).find_map(|d| self.leads.get(&(key(size) + d)).copied()).unwrap_or(1.3 * size)
    }

    /// Its edges, and how wide the page is if it goes all across.
    fn area(&self, p: &Sheet, a: &Area) -> [f32; 3] {
        let wide = if !a.full { 0.0 } else if p.vertical { p.h } else { p.w };
        match self.margins.get(&(p.w as i32, p.vertical)) {
            Some(m) if a.full && m[0] < m[1] => [a.x0.min(m[0]), a.x1.max(m[1]), wide],
            _ => [a.x0, a.x1, wide],
        }
    }

    /// Whether a paragraph of this document can be told by its first line.
    fn indented(&self) -> bool {
        let (mut yes, mut no) = (0, 0);
        for p in self.pages {
            for a in &p.areas {
                let l0 = self.area(p, a)[0];
                for w in a.items.windows(3) {
                    let [Item::Line(a), Item::Line(b), Item::Line(c)] = w else { continue };
                    if [a, b, c].iter().any(|l| (l.size - self.body).abs() > 0.06 * self.body) || (c.x0 - l0).abs() > 2.0 {
                        continue;
                    }
                    let near = b.base - a.base < 1.2 * self.lead(b.size);
                    let step = b.x0 - l0;
                    yes += (near && step > 0.7 * b.size && step < 4.0 * b.size) as usize;
                    no += (!near && step.abs() < 2.0) as usize;
                }
            }
        }
        yes > no
    }

    /// The next word would have fitted: the line ends here on purpose.
    fn ended(&self, a: &Line, b: &Line, r: f32, scan: bool) -> bool {
        r - a.x1 > b.first + if scan { 1.5 } else { 0.35 } * a.size
    }

    fn code(&self, l: &Line) -> bool {
        l.mono && !self.typed
    }

    /// Puts a line behind the others of its paragraph.
    fn add(&self, to: &mut Vec<Span>, l: &Line) {
        let Some(last) = to.last_mut() else {
            to.extend(l.spans.iter().cloned());
            return;
        };
        let mut next = l.text();
        next.truncate(next.trim_end().len());
        let end = last.text.trim_end().len();
        last.text.truncate(end);
        let (a, b) = (last.text.chars().last().unwrap_or(' '), next.chars().next().unwrap_or(' '));
        let left = last.text.rsplit(char::is_whitespace).next().unwrap_or("").to_string();
        let right = next.split_whitespace().next().unwrap_or("");
        let before = left.trim_end_matches('-').chars().last();
        let split = a == '-' && before.is_some_and(char::is_alphanumeric) && !last.raised;
        if split && b.is_alphanumeric() {
            let half = left.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            let tail = right.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            let known = |w: String| self.words.contains(&w);
            let pair = ["self", "well", "half", "ill", "all", "ex", "so", "high", "low", "long", "short", "two", "three", "four", "five", "six", "ten", "twenty", "thirty", "forty", "fifty"].contains(&half.as_str());
            let keep = !b.is_lowercase() || !before.is_some_and(char::is_lowercase) && before.is_some_and(char::is_numeric) || half.contains('-') || !known(format!("{half}{tail}")) && (known(format!("{half}-{tail}")) || pair);
            if !keep {
                last.text.pop();
            }
        } else {
            let hangul = |c: char| ('\u{ac00}'..='\u{d7a3}').contains(&c);
            let address = left.contains("://") && last.link != 0 && l.spans.first().is_some_and(|s| s.link == last.link) && !right.contains("://");
            let solid = (solid(a) || solid(b)) && !hangul(a) && !hangul(b);
            if !solid && !address && !"—/".contains(a) && a != ' ' {
                last.text.push(' ');
            }
        }
        to.extend(l.spans.iter().cloned());
    }

    fn par(&self, page: usize, r: [f32; 3], l: &Line) -> Par {
        let mut spans = l.spans.clone();
        if let Some(s) = spans.first_mut() {
            s.text = s.text.trim_start().into();
        }
        let sign = sign(&l.text());
        Par {
            kind: if l.toc { Kind::Toc } else { Kind::Words },
            spans,
            text: String::new(),
            lines: 1,
            size: l.size,
            bold: l.bold,
            page,
            y: l.place[1],
            x0: l.x0,
            hang: l.x0,
            l: r[0],
            gap: false,
            full: false,
            align: Align::Start,
            sign,
        }
    }

    fn block(&self, page: usize, y: f32, kind: Kind) -> Par {
        Par { kind, ..self.par(page, [0.0; 3], &Line { place: [0.0, y, 0.0, y], ..Default::default() }) }
    }

    fn centered(&self, l: &Line, r: [f32; 3]) -> bool {
        let (a, b) = (l.x0 - r[0], r[1] - l.x1);
        let wide = r[1] - r[0];
        // In the middle of the page, when there is little else on it.
        if r[2] > 0.0 && (l.x0 + l.x1 - r[2]).abs() < 2.0 && l.x1 - l.x0 < 0.36 * r[2] {
            return true;
        }
        (a - b).abs() < 0.015 * wide + 0.25 * l.size && a > 0.05 * wide
    }

    /// The paragraphs of some lines that belong together.
    fn column(&self, list: &[&Line], page: usize, r: [f32; 3], scan: bool, out: &mut Vec<Par>) {
        let lead = |a: &Line, b: &Line| {
            let usual = self.lead(a.size.max(b.size));
            b.base - a.base > (1.22 * usual).max(usual + 0.12 * a.size) + if scan || b.spans.iter().any(|s| s.raised) { 0.35 * a.size } else { 0.0 }
        };
        // Parts with room around them. A quotation has edges of its own.
        let mut edges = vec![r; list.len()];
        let mut i = 0;
        while i < list.len() {
            let mut j = i + 1;
            while j < list.len() && !lead(list[j - 1], list[j]) && (list[j].size - list[i].size).abs() < 0.1 * list[i].size {
                j += 1;
            }
            let part = &list[i..j];
            let x0 = part.iter().map(|l| l.x0).fold(f32::MAX, f32::min);
            let x1 = part.iter().map(|l| l.x1).fold(f32::MIN, f32::max);
            let even = part.iter().filter(|l| x1 - l.x1 < 1.0).count();
            let quote = part.len() >= 2 && x0 > r[0] + 1.2 * list[i].size && !part.iter().all(|l| self.centered(l, r));
            if quote || part.len() >= 4 && even * 2 >= part.len() {
                edges[i..j].fill([x0, x1, 0.0]);
            }
            i = j;
        }
        // Two lines that start at the same place aren't centred.
        let same = |a: usize, b: usize| b < list.len() && a < list.len() && (list[a].x0 - list[b].x0).abs() < 0.6 && (list[a].size - list[b].size).abs() < 0.5 && !lead(list[a], list[b]);
        let mids: Vec<bool> = (0..list.len()).map(|i| self.centered(list[i], r) && sign(&list[i].text()).is_none() && !same(i, i + 1) && !(i > 0 && same(i - 1, i))).collect();
        // An indented line above a full one isn't centred either.
        let next = |i: usize| i + 1 < list.len() && !lead(list[i], list[i + 1]) && (list[i].size - list[i + 1].size).abs() < 0.1 * list[i].size && list[i].bold == list[i + 1].bold;
        let mids: Vec<bool> = (0..list.len()).map(|i| mids[i] && !(next(i) && !mids[i + 1] && list[i + 1].x0 < list[i].x0) && !(scan && i > 0 && next(i - 1) && !mids[i - 1])).collect();
        let mut k = 0;
        while k < list.len() {
            let l = list[k];
            if self.code(l) {
                // Code keeps its lines, its room in front and its empty lines.
                let n = list[k..].iter().take_while(|l| self.code(l)).count();
                let x0 = list[k..k + n].iter().map(|l| l.x0).fold(f32::MAX, f32::min);
                let mut text = String::new();
                for i in k..k + n {
                    let (l, t) = (list[i], list[i].text());
                    if i > k {
                        let rows = ((l.base - list[i - 1].base) / self.lead(l.size).max(1.0)).round().clamp(1.0, 4.0);
                        text.extend(std::iter::repeat_n('\n', rows as usize));
                    }
                    let wide = (l.x1 - l.x0) / t.chars().count().max(1) as f32;
                    text.extend(std::iter::repeat_n(' ', ((l.x0 - x0) / wide.max(1.0)).round().min(120.0) as usize));
                    text.push_str(t.trim_end());
                }
                out.push(self.block(page, l.place[1], Kind::Code(text)));
                k += n;
                continue;
            }
            let edge = edges[k];
            let mut par = self.par(page, r, l);
            par.gap = k == 0 || lead(list[k - 1], l) || self.code(list[k - 1]);
            let middle = mids[k];
            let mut n = 1;
            while let Some(&b) = list.get(k + n) {
                let a = list[k + n - 1];
                let big = l.size > 1.12 * self.body;
                let room = if big { b.base - a.base > 1.75 * l.size } else { lead(a, b) };
                let looks = (a.size - b.size).abs() > if scan { 0.25 } else { 0.07 } * a.size || a.bold != b.bold && (big || n == 1 && a.bold || b.bold && !scan) || self.code(b) || a.toc || b.toc;
                if room || looks || mids[k + n] != middle && (big || middle && !big) {
                    break;
                }
                let em = l.size;
                let mark = sign(&b.text());
                let listed = par.sign.is_some() && mark.is_some_and(|m| match (m.0, par.sign.map(|s| s.0)) {
                    (Sign::Number(a, x), Some(Sign::Number(b, y))) => a == b && x == y + 1,
                    (Sign::Dot(a), Some(Sign::Dot(b))) => a == b || !"-–*·o".contains(a),
                    (Sign::Dot(a), _) => !"-–*·o".contains(a),
                    (Sign::Number(_, x), _) => x == 1,
                });
                let dot = mark.is_some_and(|m| matches!(m.0, Sign::Dot(c) if !"-–*·o".contains(c)));
                let outer = par.sign.is_some() && mark.is_some() && b.x0 < l.x0 - 0.9 * em;
                if listed || dot || outer || mark.is_some() && self.ended(a, b, edge[1], scan) {
                    break;
                }
                if big && !middle && edge[1] - a.x1 > b.first + 5.0 * l.size {
                    break;
                }
                if !big && !middle {
                    let step = b.x0 - a.x0;
                    let slack = if scan { 0.9 } else { 0.6 } * em;
                    // To the right: a new first line, or the lines under a hanging one.
                    let hanging = n == 1 && (par.sign.is_some() || l.text().starts_with('[') || !self.indents && !self.ended(a, b, edge[1], scan) && list.get(k + 2).is_none_or(|c| (c.x0 - b.x0).abs() < slack));
                    if step > slack && !hanging || step < -slack && n > 1 || self.ended(a, b, edge[1], scan) {
                        break;
                    }
                }
                self.add(&mut par.spans, b);
                par.hang = if n == 1 { b.x0 } else { par.hang.min(b.x0) };
                par.lines += 1;
                n += 1;
            }
            let last = list[k + n - 1];
            par.full = last.x1 > edge[1] - 3.0 * last.size && !middle;
            if middle {
                par.align = Align::Center;
            } else if l.x0 > r[0] + 0.4 * (r[1] - r[0]) && list[k..k + n].iter().all(|l| r[1] - l.x1 < 1.0) && n < 4 {
                par.align = Align::End;
            } else if l.x0 < edge[0] + 0.7 * l.size && par.lines > 1 && par.hang < par.x0 {
                par.hang = par.x0;
            }
            // Where a quotation starts, not its first line.
            if par.lines > 1 && edge[0] > r[0] + 1.2 * l.size && par.sign.is_none() {
                par.hang = edge[0];
            }
            out.push(par);
            k += n;
        }
    }

    fn joins(&self, a: &Par, b: &Par, scan: bool) -> bool {
        let plain = |p: &Par| matches!(p.kind, Kind::Words) && p.align == Align::Start && p.size < 1.12 * self.body;
        if !plain(a) || !plain(b) || (a.size - b.size).abs() > if scan { 0.25 } else { 0.06 } * a.size || a.bold != b.bold || b.sign.is_some() {
            return false;
        }
        let text: String = a.spans.iter().map(|s| s.text.as_str()).collect();
        let start = b.spans.iter().flat_map(|s| s.text.chars()).next().unwrap_or(' ');
        let step = b.x0 - b.l;
        let pushed = step > 0.7 * b.size && (step - (a.hang - a.l)).abs() > 0.7 * b.size;
        if start.is_lowercase() && !ends(&text) {
            return true;
        }
        if text.trim_end().ends_with(['-', ',', '、']) && a.full && !pushed {
            return true;
        }
        a.full && !pushed && (self.indents || !ends(&text))
    }

    fn paragraphs(&self) -> Vec<Par> {
        let mut out: Vec<Par> = Vec::new();
        // The last paragraph of the column before.
        let mut open: Option<usize> = None;
        let mut pauses = Vec::new();
        let back = |l: &Line| {
            let t = l.text();
            t.chars().filter(|c| rtl(*c)).count() * 2 > t.chars().count()
        };
        for (n, p) in self.pages.iter().enumerate() {
            for a in &p.areas {
                let r = self.area(p, a);
                let mut i = 0;
                let mut fresh = true;
                while i < a.items.len() {
                    let mut list: Vec<&Line> = Vec::new();
                    while let Some(Item::Line(l)) = a.items.get(i).filter(|n| !matches!((n, list.first()), (Item::Line(l), Some(f)) if back(l) != back(f))) {
                        list.push(l);
                        i += 1;
                    }
                    let mut new = Vec::new();
                    // Right to left: seen in a mirror it is like the others.
                    let right = list.first().is_some_and(|l| back(l));
                    let flip: Vec<Line> = list.iter().filter(|_| right).map(|l| Line { x0: r[0] + r[1] - l.x1, x1: r[0] + r[1] - l.x0, ..(*l).clone() }).collect();
                    let list = if right { flip.iter().collect() } else { list };
                    self.column(&list, n, r, p.scan, &mut new);
                    for (k, par) in new.into_iter().enumerate() {
                        let words = matches!(par.kind, Kind::Words);
                        if words && caption(&par) {
                            out.push(par);
                            continue;
                        }
                        if std::mem::take(&mut fresh) {
                            // The first text of a column may go on from the one before.
                            if let Some(a) = open.filter(|&o| self.joins(&out[o], &par, p.scan)).map(|o| &mut out[o]) {
                                self.add(&mut a.spans, &Line { spans: par.spans, ..Default::default() });
                                a.lines += par.lines;
                                a.full = par.full;
                                continue;
                            }
                        }
                        if k > 0 && par.gap && words {
                            pauses.push(out.len());
                        }
                        open = words.then_some(out.len());
                        out.push(par);
                    }
                    match a.items.get(i) {
                        Some(Item::Table(t, place)) => {
                            let table = self.table(t, n);
                            // It goes on from the page before.
                            let wide = |t: &Table| t.rows.first().map_or(0, |r| r.iter().map(|c| c.across as usize).sum::<usize>());
                            match out.last_mut() {
                                Some(Par { kind: Kind::Block(Block::Table(o)), page, .. }) if *page + 1 == n && fresh && wide(o) == wide(&table) => {
                                    let again = o.rows.first() == table.rows.first();
                                    o.rows.extend(table.rows.into_iter().skip(again as usize));
                                    *page = n;
                                }
                                _ => out.push(self.block(n, place[1], Kind::Block(Block::Table(table)))),
                            }
                        }
                        Some(Item::Shown(picture, place)) => {
                            let width = if p.vertical { None } else { Some(place[2] - place[0]) };
                            out.push(self.block(n, place[1], Kind::Block(Block::Picture(Shown { picture: *picture, alt: String::new(), width }))));
                        }
                        // Lines in the other direction.
                        Some(Item::Line(_)) => continue,
                        _ => {}
                    }
                    i += 1;
                }
            }
        }
        // In a novel, room between two paragraphs is a new scene.
        let usual = |p: &Par| matches!(p.kind, Kind::Words) && (p.size - self.body).abs() < 0.06 * self.body && p.align == Align::Start && !p.bold && p.sign.is_none() && p.x0 < p.l + 4.0 * p.size;
        pauses.retain(|&i| i > 0 && usual(&out[i]) && usual(&out[i - 1]) && out[i].page == out[i - 1].page && !self.pages[out[i].page].scan);
        if self.indents && pauses.len() * 12 < out.len() {
            for i in pauses.into_iter().rev() {
                let (page, y) = (out[i].page, out[i].y);
                out.insert(i, self.block(page, y, Kind::Pause));
            }
        }
        for p in &mut out {
            p.text = p.spans.iter().map(|s| s.text.as_str()).collect();
        }
        out
    }

    fn table(&self, t: &[Vec<TableCell>], page: usize) -> Table {
        let bold = |r: &Vec<TableCell>| r.iter().any(|c| !c.lines.is_empty()) && r.iter().flat_map(|c| &c.lines).all(|l| l.bold);
        let head = (t.first().is_some_and(bold) && !t.iter().all(bold)) as usize;
        let rows = t.iter().enumerate().map(|(n, r)| {
            r.iter().map(|c| {
                let x0 = c.lines.iter().map(|l| l.x0).fold(f32::MAX, f32::min);
                let x1 = c.lines.iter().map(|l| l.x1).fold(f32::MIN, f32::max);
                let mut pars = Vec::new();
                let edge = [x0, if c.lines.len() > 1 { x1.max(x0 + 0.85 * c.width) } else { x1 }, 0.0];
                // What is centred in a cell is still one text.
                let lines: Vec<Line> = c.lines.iter().map(|l| Line { x0, x1: edge[0] + (l.x1 - l.x0), ..l.clone() }).collect();
                self.column(&lines.iter().collect::<Vec<_>>(), page, edge, false, &mut pars);
                let blocks = pars.into_iter().map(|p| match p.kind {
                    Kind::Code(t) => Block::Para(vec![Inline::Text(t, Style { code: true, ..Default::default() })], Align::Start),
                    _ => Block::Para(self.inlines(&p.spans, n < head, page), Align::Start),
                });
                Cell { blocks: blocks.collect(), across: c.across, down: c.down }
            }).collect()
        });
        Table { head, rows: rows.collect() }
    }

    // -------------------------------------------------------------- headings

    /// The level of each paragraph that is a heading.
    fn headings(&self, pars: &mut Vec<Par>, marks: &[Mark]) -> Vec<Option<u8>> {
        let mut out: Vec<Option<u8>> = vec![None; pars.len()];
        // What the bookmarks say comes first.
        let mut by_page: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, p) in pars.iter().enumerate().filter(|(_, p)| matches!(p.kind, Kind::Words) && p.text.len() < 400) {
            by_page.entry(p.page).or_default().push(i);
        }
        let top = marks.iter().map(|m| m.depth).min().unwrap_or(0);
        let mut named: HashMap<(i32, bool), Vec<u8>> = HashMap::new();
        for m in marks {
            let title = letters(&m.title);
            if title.is_empty() {
                continue;
            }
            let near: Vec<usize> = [m.page, m.page + 1].iter().filter_map(|p| by_page.get(p)).flatten().copied().filter(|&i| out[i].is_none()).collect();
            let level = (m.depth - top + 1).min(6);
            let alike = |i: &usize| {
                let t = letters(&pars[*i].text);
                t == title || t.chars().count() > 4 && title.ends_with(&t) && t.len() * 2 > title.len()
            };
            let Some(i) = near.iter().copied().find(alike) else {
                // "Chapter 1" and its name on two lines.
                let two = near.windows(2).find(|w| w[0] + 1 == w[1] && format!("{}{}", letters(&pars[w[0]].text), letters(&pars[w[1]].text)) == title);
                if let Some(w) = two {
                    out[w[0]] = Some(level);
                    out[w[1]] = Some(level);
                    named.entry((key(pars[w[1]].size), pars[w[1]].bold)).or_default().push(level);
                }
                continue;
            };
            out[i] = Some(level);
            named.entry((key(pars[i].size), pars[i].bold)).or_default().push(level);
        }
        let named: HashMap<(i32, bool), u8> = named.into_iter().map(|(k, mut v)| {
            v.sort();
            (k, v[v.len() / 2])
        }).collect();
        // Then size and weight against the rest of the text.
        let alone = |i: usize| {
            let p = &pars[i];
            let count = p.text.chars().filter(|c| c.is_alphanumeric()).count();
            let letter = p.text.chars().any(char::is_alphabetic);
            let long = if p.text.chars().any(solid) { count > 60 } else { count > 160 };
            matches!(p.kind, Kind::Words) && letter && !long && p.lines <= 4 && !matches!(p.sign, Some((Sign::Dot(_), _))) && !caption(p)
        };
        let next = |i: usize| pars[i + 1..].iter().take(3).any(|q| matches!(q.kind, Kind::Words | Kind::Block(_) | Kind::Code(_)));
        let mut sizes: Vec<(i32, bool)> = Vec::new();
        let mut picked = Vec::new();
        for i in 0..pars.len() {
            let p = &pars[i];
            let scan = self.pages[p.page].scan;
            let big = p.size > if scan { 1.35 } else if p.bold { 1.1 } else { 1.2 } * self.body || chapter(&p.text) && p.gap && p.size > 1.05 * self.body;
            let open = p.text.trim_end().ends_with([',', ';', '、', '。']) || p.text.trim_end().ends_with('.') && p.text.len() > 60;
            let heavy = p.bold && !scan && p.size > 0.97 * self.body && p.lines <= 2 && (p.gap || i > 0 && out[i - 1].is_some() || picked.last() == Some(&(i.wrapping_sub(1)))) && next(i) && !p.text.trim_end().ends_with('.');
            let like = named.contains_key(&(key(p.size), p.bold)) && p.size > 1.05 * self.body;
            if out[i].is_none() && alone(i) && !open && (big || heavy || like) {
                picked.push(i);
                let k = (key(p.size), p.bold && !big);
                if !named.contains_key(&(k.0, p.bold)) && !sizes.contains(&k) {
                    sizes.push(k);
                }
            }
        }
        // A bold line in a text that is bold all over says nothing, nor does a form.
        let heavy = picked.iter().filter(|&&i| pars[i].size < 1.12 * self.body).count();
        let words = pars.iter().filter(|p| matches!(p.kind, Kind::Words)).count();
        if heavy * 5 > words * 2 {
            picked.retain(|&i| pars[i].size > 1.12 * self.body);
        }
        // A title page has one title.
        let title = !pars.iter().take_while(|p| p.page == 0).any(|p| p.lines > 2 || p.sign.is_some() || !matches!(p.kind, Kind::Words));
        if self.pages.len() > 3 && title {
            let top = picked.iter().filter(|&&i| pars[i].page == 0).map(|&i| pars[i].size).fold(0.0, f32::max);
            picked.retain(|&i| pars[i].page > 0 || pars[i].size > 0.95 * top);
            sizes.retain(|s| picked.iter().any(|&i| key(pars[i].size) == s.0));
        }
        sizes.sort_by(|a, b| b.cmp(a));
        // Nearly the same size is the same kind of heading.
        let mut steps: Vec<(i32, bool)> = Vec::new();
        for s in sizes {
            if !steps.last().is_some_and(|l| l.0 - s.0 <= l.0 / 20 && l.1 == s.1) {
                steps.push(s);
            }
        }
        for i in picked {
            let p = &pars[i];
            let k = (key(p.size), p.bold && p.size < 1.12 * self.body);
            let level = named.get(&(k.0, p.bold)).copied().unwrap_or_else(|| {
                let place = steps.iter().position(|s| s.1 == k.1 && s.0 >= k.0 && s.0 - k.0 <= s.0 / 20).unwrap_or(0);
                let above = named.iter().filter(|n| n.0.0 > k.0).map(|n| *n.1).max();
                let top = steps.iter().filter(|s| above.is_some() && named.iter().all(|n| n.0.0 <= s.0)).count();
                match above {
                    Some(a) => a + 1,
                    None if named.is_empty() => place as u8 + 1,
                    None => (place - top.min(place)) as u8 + 1,
                }
            });
            out[i] = Some(level.clamp(1, 6));
        }
        // "Chapter 1" with its name under it is one heading, and so is a name on two lines.
        let mut i = 1;
        while i < pars.len() {
            let (a, b) = (&pars[i - 1], &pars[i]);
            let both = out[i - 1].is_some() && out[i].is_some() && a.page == b.page;
            let t = a.text.trim();
            let bare = t.chars().all(|c| c.is_ascii_digit() || c == '.') || roman(t).is_some();
            if both && (chapter(t) || bare) && b.y - a.y < 6.0 * b.size.max(a.size) {
                let b = pars.remove(i);
                let a = &mut pars[i - 1];
                a.spans.push(Span { text: "\n".into(), ..Default::default() });
                a.spans.extend(b.spans);
                a.text = format!("{} {}", a.text.trim(), b.text);
                let level = out.remove(i).min(out[i - 1]);
                out[i - 1] = level;
                a.size = a.size.max(b.size);
                continue;
            }
            i += 1;
        }
        out
    }

    // -------------------------------------------------------------- blocks

    fn inlines(&self, spans: &[Span], plain: bool, page: usize) -> Vec<Inline> {
        let mut out: Vec<Inline> = Vec::new();
        let links = &self.pages[page].links;
        // A colour for all of it is the design, for a word it means something.
        let main = {
            let mut sum: HashMap<u32, usize> = HashMap::new();
            spans.iter().for_each(|s| *sum.entry(s.color).or_default() += s.text.len());
            sum.into_iter().max_by_key(|c| (c.1, c.0)).map_or(0, |c| c.0)
        };
        let mut last = None;
        for (k, s) in spans.iter().enumerate() {
            if s.text == "\n" {
                out.push(Inline::Break);
                continue;
            }
            if s.note > 0 {
                let mut pars = Vec::new();
                if let Some(lines) = self.notes.get(s.note as usize - 1) {
                    let x = lines.iter().fold([f32::MAX, f32::MIN, 0.0], |x, l| [x[0].min(l.x0), x[1].max(l.x1), 0.0]);
                    // A note is one paragraph; telling more apart isn't worth the mistakes.
                    let mut one: Option<Par> = None;
                    for l in lines {
                        match &mut one {
                            Some(p) => self.add(&mut p.spans, l),
                            None => one = Some(self.par(page, x, l)),
                        }
                    }
                    pars.extend(one);
                }
                out.push(Inline::Note(pars.iter().map(|p| Block::Para(self.inlines(&p.spans, false, page), Align::Start)).collect()));
                if s.text.ends_with(' ') {
                    out.push(Inline::Text(" ".into(), Style::default()));
                }
                continue;
            }
            let web = s.link as usize;
            let target = links.get(web.wrapping_sub(1));
            let [_, r, g, b] = s.color.to_be_bytes().map(i32::from);
            let vivid = r.max(g).max(b) - r.min(g).min(b) > 90 && r.max(g).max(b) > 100 && r.min(g).min(b) < 120;
            let style = Style {
                bold: s.bold && !plain,
                italic: s.italic && !(plain && spans.iter().all(|s| s.italic)),
                under: s.under && target.is_none() && !plain,
                strike: s.strike,
                code: s.mono && !self.typed,
                raised: s.raised,
                lowered: s.lowered,
                color: (vivid && s.color != main && s.color != self.color && target.is_none() && !plain).then_some(s.color),
            };
            let mut text = s.text.clone();
            if k + 1 == spans.len() {
                text.truncate(text.trim_end().len());
            }
            if !style.code {
                while text.contains("  ") {
                    text = text.replace("  ", " ");
                }
            }
            if text.is_empty() {
                continue;
            }
            let piece = match &s.ruby {
                Some(r) => Inline::Ruby(vec![Inline::Text(text.trim_end().into(), style)], r.clone()),
                None => Inline::Text(text, style),
            };
            let address = target.map(|t| match t {
                Target::Web(u) => u.clone(),
                Target::Page(p, y) => format!("#p{p}-{}", *y as i32),
            });
            let into = match address {
                Some(a) => {
                    if last != Some(web) || !matches!(out.last(), Some(Inline::Link(..))) {
                        out.push(Inline::Link(a, Vec::new()));
                    }
                    match out.last_mut() {
                        Some(Inline::Link(_, v)) => v,
                        _ => unreachable!(),
                    }
                }
                None => &mut out,
            };
            match (into.last_mut(), piece) {
                (Some(Inline::Text(t, a)), Inline::Text(n, b)) if *a == b => t.push_str(&n),
                (Some(Inline::Text(t, a)), Inline::Text(n, _)) if n.trim().is_empty() && !a.code => t.push_str(&n),
                (_, p) => into.push(p),
            }
            last = Some(web);
        }
        out
    }

    fn blocks(&self, pars: Vec<Par>, levels: Vec<Option<u8>>, doc: &mut Doc) {
        // Where each block came from, for links inside the document.
        let mut from: Vec<(usize, f32)> = Vec::new();
        let titles: HashMap<String, usize> = pars.iter().zip(&levels).enumerate().filter(|(_, (_, l))| l.is_some()).map(|(i, (p, _))| (letters(&p.text), i)).collect();
        let mut wanted: HashSet<usize> = HashSet::new();
        let base = doc.blocks.len();
        let mut i = 0;
        while i < pars.len() {
            let (p, level) = (&pars[i], levels[i]);
            if level.is_none() && matches!(p.kind, Kind::Words) && p.sign.is_some() {
                let n = self.list(&pars[i..], &levels[i..], doc);
                if n > 0 {
                    from.push((p.page, p.y));
                    i += n;
                    continue;
                }
            }
            let stars = p.text.chars().filter(|c| !c.is_whitespace()).count();
            let block = match &p.kind {
                Kind::Block(b) => b.clone(),
                Kind::Pause => Block::Rule,
                Kind::Code(t) => match doc.blocks.last_mut() {
                    Some(Block::Code(o)) => {
                        o.push('\n');
                        o.push_str(t);
                        i += 1;
                        continue;
                    }
                    _ => Block::Code(t.clone()),
                },
                Kind::Words | Kind::Toc if p.text.trim().is_empty() => {
                    i += 1;
                    continue;
                }
                Kind::Toc => {
                    let mut text = self.inlines(&p.spans, false, p.page);
                    if let Some(&to) = titles.get(&letters(&p.text)).filter(|_| !text.iter().any(|t| matches!(t, Inline::Link(..)))) {
                        wanted.insert(to);
                        text = vec![Inline::Link(format!("#h{to}"), text)];
                    }
                    Block::Para(text, Align::Start)
                }
                Kind::Words if level.is_some() => {
                    let mut text = self.inlines(&p.spans, true, p.page);
                    text.insert(0, Inline::Anchor(format!("h{i}")));
                    Block::Heading(level.unwrap_or(1), text)
                }
                Kind::Words if (1..=5).contains(&stars) && p.text.chars().all(|c| c.is_whitespace() || "*⁂✻❦◇◆☆★~～#・•—".contains(c)) => Block::Rule,
                Kind::Words => {
                    let para = Block::Para(self.inlines(&p.spans, false, p.page), p.align);
                    let quote = p.lines > 1 && p.align == Align::Start && p.hang > p.l + 1.4 * p.size && p.x0 > p.l + 1.4 * p.size && p.size > 0.8 * self.body;
                    match doc.blocks.last_mut() {
                        Some(Block::Quote(q)) if quote => {
                            q.push(para);
                            i += 1;
                            continue;
                        }
                        _ if quote => Block::Quote(vec![para]),
                        _ => para,
                    }
                }
            };
            if !(block == Block::Rule && matches!(doc.blocks.last(), Some(Block::Rule) | None)) {
                doc.blocks.push(block);
                from.push((p.page, p.y));
            }
            i += 1;
        }
        self.anchors(doc, base, &from, &wanted);
    }

    /// A list from here on. Gives how many paragraphs it took, 0 if it isn't one after all.
    fn list(&self, pars: &[Par], levels: &[Option<u8>], doc: &mut Doc) -> usize {
        struct Open {
            x: f32,
            sign: Sign,
            start: Option<u32>,
            items: Vec<Vec<Block>>,
        }
        let next = |a: Sign, b: Sign| match (a, b) {
            (Sign::Dot(a), Sign::Dot(b)) => a == b,
            (Sign::Number(a, x), Sign::Number(b, y)) => a == b && y == x + 1,
            _ => false,
        };
        let shy = |s: Sign| matches!(s, Sign::Dot(c) if "-–*·oＯ・".contains(c)) || matches!(s, Sign::Number(_, n) if n != 1);
        let follows = |i: usize| pars[i + 1..].iter().take(4).find_map(|p| p.sign).is_some_and(|s| pars[i].sign.is_some_and(|a| next(a.0, s.0)));
        // One dash or one "1984." doesn't make a list.
        if shy(pars[0].sign.map_or(Sign::Dot('-'), |s| s.0)) && !follows(0) {
            return 0;
        }
        let mut stack: Vec<Open> = Vec::new();
        let close = |stack: &mut Vec<Open>| {
            if let Some(o) = stack.pop() {
                let block = Block::List(o.start, o.items);
                match stack.last_mut().and_then(|s| s.items.last_mut()) {
                    Some(item) => item.push(block),
                    None => return Some(block),
                }
            }
            None
        };
        let mut n = 0;
        // Pages and columns start elsewhere, so places count from the column's edge.
        while n < pars.len() {
            let p = &pars[n];
            if levels[n].is_some() || !matches!(p.kind, Kind::Words) || p.align != Align::Start && p.sign.is_none() {
                break;
            }
            let x = p.x0 - p.l;
            match p.sign {
                Some((sign, len)) => {
                    let em = 0.8 * p.size;
                    while stack.len() > 1 && stack.last().is_some_and(|o| x < o.x - em) {
                        close(&mut stack);
                    }
                    let deep = stack.len();
                    let Some(top) = stack.last_mut() else {
                        stack.push(Open { x, sign, start: first(sign), items: vec![vec![self.item(p, len)]] });
                        n += 1;
                        continue;
                    };
                    if x > top.x + em && (matches!(sign, Sign::Dot(_)) || !next(top.sign, sign)) && deep < 8 {
                        stack.push(Open { x, sign, start: first(sign), items: vec![vec![self.item(p, len)]] });
                    } else if next(top.sign, sign) || matches!((top.sign, sign), (Sign::Dot(_), Sign::Dot(_))) {
                        top.sign = sign;
                        top.items.push(vec![self.item(p, len)]);
                    } else {
                        break;
                    }
                }
                // More of the same item.
                None => {
                    let inside = stack.last().is_some_and(|o| x > o.x + 0.8 * p.size) && pars[n + 1..].iter().take(2).any(|q| q.sign.is_some_and(|s| stack.iter().any(|o| next(o.sign, s.0))));
                    let Some(item) = stack.last_mut().filter(|_| inside).and_then(|o| o.items.last_mut()) else { break };
                    item.push(Block::Para(self.inlines(&p.spans, false, p.page), Align::Start));
                }
            }
            n += 1;
        }
        while !stack.is_empty() {
            if let Some(block) = close(&mut stack) {
                doc.blocks.push(block);
            }
        }
        n
    }

    fn item(&self, p: &Par, mut len: usize) -> Block {
        let mut spans = p.spans.clone();
        spans.retain_mut(|s| {
            let cut = len.min(s.text.len());
            len -= cut;
            s.text = s.text.get(cut..).unwrap_or("").to_string();
            !s.text.is_empty()
        });
        Block::Para(self.inlines(&spans, false, p.page), Align::Start)
    }

    /// Puts an anchor where a link inside the document leads, and leaves out the ones nobody needs.
    fn anchors(&self, doc: &mut Doc, base: usize, from: &[(usize, f32)], wanted: &HashSet<usize>) {
        let mut names: HashSet<String> = HashSet::new();
        for b in &doc.blocks {
            links(b, &mut |l| {
                if let Some(n) = l.strip_prefix("#p") {
                    names.insert(n.into());
                }
            });
        }
        let mut spots: Vec<(usize, f32, String)> = names.into_iter().filter_map(|n| {
            let (p, y) = n.split_once('-')?;
            Some((p.parse().ok()?, y.parse().ok()?, n.clone()))
        }).collect();
        spots.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
        let text = |b: &Block| matches!(b, Block::Heading(..) | Block::Para(..));
        let mut good = HashSet::new();
        for (page, y, name) in spots {
            // The text at that height or the next one after it.
            let hit = (0..from.len()).find(|&k| text(&doc.blocks[base + k]) && (from[k].0 > page || from[k].0 == page && from[k].1 > y - 6.0));
            if let Some(Block::Heading(_, t) | Block::Para(t, _)) = hit.or((0..from.len()).rev().find(|&k| text(&doc.blocks[base + k]))).map(|k| &mut doc.blocks[base + k]) {
                t.insert(0, Inline::Anchor(format!("p{name}")));
                good.insert(name);
            }
        }
        for b in &mut doc.blocks {
            if let Block::Heading(_, t) = b {
                t.retain(|i| !matches!(i, Inline::Anchor(n) if n.strip_prefix('h').and_then(|n| n.parse().ok()).is_some_and(|n: usize| !wanted.contains(&n))));
            }
        }
    }
}

/// "Chapter 1", without its name.
fn chapter(t: &str) -> bool {
    let t = t.trim().to_lowercase();
    let named = ["chapter", "part", "book", "kapitel", "teil", "chapitre", "capítulo", "appendix", "section"].iter().any(|w| t.starts_with(w)) || t.starts_with('第') && t.ends_with(['章', '部', '話', '回', '編', '巻']);
    named && t.split_whitespace().count() <= 3 && t.chars().count() < 18
}

fn first(s: Sign) -> Option<u32> {
    if let Sign::Number(_, n) = s { Some(n) } else { None }
}

fn links(b: &Block, each: &mut dyn FnMut(&str)) {
    fn text(t: &[Inline], each: &mut dyn FnMut(&str)) {
        for i in t {
            match i {
                Inline::Link(l, t) => {
                    each(l);
                    text(t, each);
                }
                Inline::Note(b) => b.iter().for_each(|b| links(b, each)),
                _ => {}
            }
        }
    }
    match b {
        Block::Heading(_, t) | Block::Para(t, _) => text(t, each),
        Block::Quote(v) => v.iter().for_each(|b| links(b, each)),
        Block::List(_, v) => v.iter().flatten().for_each(|b| links(b, each)),
        Block::Table(t) => t.rows.iter().flatten().flat_map(|c| &c.blocks).for_each(|b| links(b, each)),
        _ => {}
    }
}

/// "Figure 3: ..."
fn caption(p: &Par) -> bool {
    let t: String = p.spans.iter().flat_map(|s| s.text.chars()).take(14).collect();
    ["Fig", "FIG", "Table", "TABLE", "Tab.", "Tabelle", "Abb", "Chart", "図", "表", "写真"].iter().any(|w| t.starts_with(w)) && t.chars().any(char::is_numeric)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_numbers() {
        assert_eq!(number("- 12 -"), Some(12));
        assert_eq!(number("Page 3 of 9"), Some(3));
        assert_eq!(number("12/8/26, 5:00 PM"), None);
        assert_eq!(number("1984 was a year"), None);
        assert_eq!(roman("xiv"), Some(14));
    }

    #[test]
    fn signs_of_lists() {
        assert_eq!(sign("• one"), Some((Sign::Dot('•'), 4)));
        assert_eq!(sign("12. twelve"), Some((Sign::Number(0, 12), 4)));
        assert!(matches!(sign("(b) second"), Some((Sign::Number(_, 2), 4))));
        for t in ["", "(", "()", "(é) x", "-5 degrees", "1984 was", "Mr. Smith"] {
            assert_eq!(sign(t), None, "{t}");
        }
    }
}
