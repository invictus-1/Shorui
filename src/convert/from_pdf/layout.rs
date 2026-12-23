//! From letters at places to lines in reading order: direction of writing, furigana, tables,
//! drawings, columns.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::read::{Face, Letter, Page, Rect, Rule, area, cut, join};

/// Some letters that look the same.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub size: f32,
    pub color: u32,
    pub link: u16,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    pub under: bool,
    pub strike: bool,
    pub raised: bool,
    pub lowered: bool,
    pub ruby: Option<String>,
    /// The footnote it stands for, counted from 1.
    pub note: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub x0: f32,
    pub x1: f32,
    pub base: f32,
    pub size: f32,
    pub spans: Vec<Span>,
    /// All of it in a font for code.
    pub mono: bool,
    /// All of it bold.
    pub bold: bool,
    /// How wide its first word is.
    pub first: f32,
    /// Its place on the page as it is shown.
    pub place: Rect,
    /// An entry of a table of contents, without its page number.
    pub toc: bool,
}

impl Line {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}

#[derive(Clone, Debug, Default)]
pub struct TableCell {
    pub lines: Vec<Line>,
    pub width: f32,
    pub across: u16,
    pub down: u16,
}

#[derive(Clone, Debug)]
pub enum Item {
    Line(Line),
    Table(Vec<Vec<TableCell>>, Rect),
    /// Where it is on the page as shown. `true`: without the text over it.
    Picture(Rect, bool),
    /// The same, once it is one of the document's pictures.
    Shown(usize, Rect),
}

/// A column, or a band across the page.
#[derive(Clone, Debug, Default)]
pub struct Area {
    pub x0: f32,
    pub x1: f32,
    /// As wide as all of the page's text.
    pub full: bool,
    pub items: Vec<Item>,
}

#[derive(Default)]
pub struct Laid {
    pub areas: Vec<Area>,
    pub vertical: bool,
    /// Quarter turns of the page's text.
    pub turn: u8,
}

pub fn kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{30ff}' | '\u{ff66}'..='\u{ff9f}') && c != '・'
}

pub fn kanji(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}' | '々' | '〆' | 'ヶ' | '〇')
}

/// Written without spaces between the words.
pub fn solid(c: char) -> bool {
    kana(c) || kanji(c) || matches!(c, '\u{3000}'..='\u{303f}' | '・' | '\u{ff01}'..='\u{ff60}' | '\u{3200}'..='\u{33ff}' | '\u{2460}'..='\u{24ff}')
}

/// As if lines ran to the right and down.
pub fn turned(r: Rect, w: f32, h: f32, turn: u8) -> Rect {
    match turn {
        1 => [r[1], w - r[2], r[3], w - r[0]],
        2 => [w - r[2], h - r[3], w - r[0], h - r[1]],
        3 => [h - r[3], r[0], h - r[1], r[2]],
        _ => r,
    }
}

fn turned_back(r: Rect, w: f32, h: f32, turn: u8) -> Rect {
    match turn {
        1 => [w - r[3], r[0], w - r[1], r[2]],
        3 => [r[1], h - r[2], r[3], h - r[0]],
        _ => turned(r, w, h, turn),
    }
}

fn middle(r: Rect) -> [f32; 2] {
    [(r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0]
}

fn inside(r: Rect, p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3]
}

fn grown(r: Rect, by: f32) -> Rect {
    [r[0] - by, r[1] - by, r[2] + by, r[3] + by]
}

pub fn median(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// The size most letters have.
pub fn common(sizes: impl Iterator<Item = (f32, usize)>) -> f32 {
    let mut count: HashMap<i32, usize> = HashMap::new();
    for (s, n) in sizes {
        *count.entry((s * 4.0).round() as i32).or_insert(0) += n;
    }
    // Neighbours count too: sizes that differ by a hair are one size.
    let near = |k: i32| (-1..=1).filter_map(|d| count.get(&(k + d))).sum::<usize>() * 4 + count.get(&k).unwrap_or(&0);
    count.keys().copied().max_by_key(|&k| (near(k), k)).map_or(0.0, |k| k as f32 / 4.0)
}

/// Things that touch, put together.
struct Sets(Vec<usize>);

impl Sets {
    fn new(n: usize) -> Self {
        Sets((0..n).collect())
    }

    fn of(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    fn join(&mut self, i: usize, j: usize) {
        let (a, b) = (self.of(i), self.of(j));
        self.0[a.max(b)] = a.min(b);
    }
}

// ------------------------------------------------------------------ direction

/// Which letters stand in vertical lines, and whether that is most of them.
fn vertical(l: &[Letter]) -> (Vec<bool>, bool) {
    let n = l.len();
    let (mut down, mut right) = (vec![0u8; n], vec![0u8; n]);
    let mut next = vec![false; n]; // goes on to the right
    let (mut v, mut h) = (0, 0);
    for i in 1..n {
        let (a, b) = (&l[i - 1], &l[i]);
        let (p, q) = (middle(a.b), middle(b.b));
        let (dx, dy, s) = (q[0] - p[0], q[1] - p[1], a.size.max(b.size));
        if dx.abs() < 0.35 * s && dy > 0.3 * s && dy < 2.2 * s && (a.turn == 1 || b.turn == 1 || solid(a.c) || solid(b.c)) {
            down[i - 1] += 1;
            down[i] += 1;
            v += solid(a.c) as usize + solid(b.c) as usize;
        } else if a.turn == 0 && b.turn == 0 && dy.abs() < 0.35 * s && dx > 0.15 * s && dx < 2.2 * s {
            right[i - 1] += 1;
            right[i] += 1;
            next[i - 1] = true;
            h += solid(a.c) as usize + solid(b.c) as usize;
        }
    }
    let most = v > h && v > 12;
    // A lone digit is a page number.
    let over = |i: usize| {
        let (p, q, s) = (middle(l[i].b), middle(l[i + 1].b), l[i].size);
        (p[0] - q[0]).abs() < 0.6 * s && q[1] > p[1] && q[1] - p[1] < 2.2 * s
    };
    let alone = |i: usize| if most { right[i] == 0 && (solid(l[i].c) || i > 0 && over(i - 1) || i + 1 < n && over(i)) } else { down[i] > 0 && right[i] == 0 && solid(l[i].c) };
    let mut is: Vec<bool> = (0..n).map(|i| l[i].turn == 1 && most || l[i].turn == 0 && alone(i)).collect();
    if most {
        // Runs to the right are heads and page numbers, or two digits side by side in a line.
        let mut i = 0;
        while i < n {
            let mut j = i;
            while next[j] {
                j += 1;
            }
            if j > i {
                let r = join(l[i].b, l[j].b);
                let m = middle(r);
                let close = |k: usize| {
                    let (p, s) = (middle(l[k].b), l[k].size);
                    solid(l[k].c) && (p[0] - m[0]).abs() < 0.5 * s && (p[1] - m[1]).abs() < 1.6 * s
                };
                let digits = j - i < 4 && l[i..=j].iter().all(|c| c.c.is_ascii() && c.turn == 0) && r[2] - r[0] < l[i].size * 2.2;
                let chance = j - i == 1 && down[i] > 0 && down[j] > 0;
                let part = digits && (i > 0 && close(i - 1) || j + 1 < n && close(j + 1)) || chance;
                is[i..=j].fill(part);
            }
            i = j + 1;
        }
    }
    (is, most)
}

// ------------------------------------------------------------------ the page

pub fn lay(page: &mut Page, faces: &[Face]) -> Laid {
    let letters = std::mem::take(&mut page.letters);
    let (mut is, most) = vertical(&letters);
    // Few of them are a label or just neighbours by chance.
    if !most && is.iter().filter(|v| **v).count() < 16 {
        is.fill(false);
    }
    let (mut down, mut flat) = (Vec::new(), Vec::new());
    for (l, v) in letters.into_iter().zip(is) {
        if v { down.push(l) } else { flat.push(l) }
    }
    let turn = (0..4).max_by_key(|t| (flat.iter().filter(|l| l.turn == *t).count(), 4 - t)).unwrap_or(0);
    let (mut flat, side): (Vec<_>, Vec<_>) = flat.into_iter().partition(|l| l.turn == turn);
    let side = sideways(page, side, common(flat.iter().map(|l| (l.size, 1))));
    for l in &mut down {
        // Upright letters have no common foot line: take their middle.
        l.base = page.w - (l.b[0] + l.b[2]) / 2.0 + 0.35 * l.size;
        l.b = turned(l.b, page.w, page.h, 1);
    }
    for l in &mut flat {
        l.base = turned([l.at[0], l.at[1], l.at[0], l.at[1]], page.w, page.h, turn)[1];
        l.b = turned(l.b, page.w, page.h, turn);
    }
    if !most {
        let mut areas = sheet(page, flat, faces, turn, true);
        if !down.is_empty() {
            areas.extend(sheet(page, down, faces, 1, false));
        }
        areas.extend(aside(page, side, faces, &areas));
        return Laid { areas, vertical: false, turn };
    }
    let heads = sheet(page, flat, faces, 0, false);
    let mut areas = sheet(page, down, faces, 1, true);
    let top = |a: &Area| a.items.iter().map(|i| if let Item::Line(l) = i { l.place[1] } else { f32::MAX }).fold(f32::MAX, f32::min);
    let start = areas.iter().map(top).fold(f32::MAX, f32::min);
    let (above, below): (Vec<_>, Vec<_>) = heads.into_iter().partition(|a| top(a) < start + 1.0);
    areas.splice(0..0, above);
    areas.extend(below);
    areas.extend(aside(page, side, faces, &areas));
    Laid { areas, vertical: true, turn: 0 }
}

/// Letters in another direction than the page's, such as the heads of narrow columns, without the
/// stamps along the edge and the watermarks.
fn sideways(page: &Page, mut l: Vec<Letter>, body: f32) -> Vec<Letter> {
    let (x, y) = (page.w * 0.07, page.h * 0.07);
    l.retain(|l| l.turn < 4 && l.size < body * 2.5 && inside([x, y, page.w - x, page.h - y], middle(l.b)));
    l
}

/// These on their own, behind the rest. What is written on a picture is part of it.
fn aside(page: &Page, l: Vec<Letter>, faces: &[Face], rest: &[Area]) -> Vec<Area> {
    let pictures: Vec<Rect> = rest.iter().flat_map(|a| &a.items).filter_map(|i| if let Item::Picture(r, _) = i { Some(*r) } else { None }).collect();
    let mut out = Vec::new();
    for turn in 0..4 {
        let mut some: Vec<Letter> = l.iter().filter(|l| l.turn == turn && !pictures.iter().any(|p| inside(grown(*p, l.size * 2.0), middle(l.b)))).cloned().collect();
        for l in &mut some {
            l.base = turned([l.at[0], l.at[1], l.at[0], l.at[1]], page.w, page.h, turn)[1];
            l.b = turned(l.b, page.w, page.h, turn);
        }
        if !some.is_empty() {
            out.extend(sheet(page, some, faces, turn, false));
        }
    }
    out
}

struct Sheet<'a> {
    l: Vec<Letter>,
    faces: &'a [Face],
    ruby: Vec<String>,
    /// Which furigana a letter has, counted from 1.
    under: Vec<u32>,
    w: f32,
    h: f32,
    turn: u8,
}

/// Letters that follow each other closely on one line, or a picture or table.
struct Seg {
    b: Rect,
    /// Where its letters are, without what sticks out above and below.
    core: [f32; 2],
    base: f32,
    size: f32,
    ids: Vec<usize>,
    block: Option<usize>,
}

fn core(l: &Letter) -> [f32; 2] {
    [l.base - 0.7 * l.size, l.base]
}

fn beside(a: [f32; 2], b: [f32; 2]) -> bool {
    a[1].min(b[1]) - a[0].max(b[0]) >= 0.45 * (a[1] - a[0]).min(b[1] - b[0])
}

/// Everything in one direction of writing. `all`: with the page's pictures and lines.
fn sheet(page: &Page, l: Vec<Letter>, faces: &[Face], turn: u8, all: bool) -> Vec<Area> {
    let (w, h) = (page.w, page.h);
    let body = common(l.iter().map(|c| (c.size, 1))).max(1.0);
    let mut s = Sheet { under: vec![0; l.len()], l, faces, ruby: Vec::new(), w, h, turn };
    let mut pool: Vec<usize> = (0..s.l.len()).collect();
    s.twice(&mut pool);
    s.furigana(&mut pool);
    if all {
        s.dots(&mut pool, page);
    }
    s.initials(&pool, body);
    let mut blocks: Vec<(Rect, Item)> = Vec::new();
    let mut bars: Vec<Rect> = Vec::new();
    if all {
        let mut rules: Vec<Rule> = Vec::new();
        for r in &page.rules {
            let b = turned(if r.flat { [r.from, r.at, r.to, r.at] } else { [r.at, r.from, r.at, r.to] }, w, h, turn);
            rules.push(if r.flat == (turn % 2 == 0) { Rule { flat: true, at: b[1], from: b[0], to: b[2] } } else { Rule { flat: false, at: b[0], from: b[1], to: b[3] } });
        }
        let boxes: Vec<Rect> = page.boxes.iter().map(|b| turned(*b, w, h, turn)).collect();
        s.grids(&mut pool, &mut rules, &boxes, &mut blocks);
        s.pictures(&mut pool, page, &rules, &boxes, &mut blocks, body);
        let used = s.underline(&pool, &rules);
        let mut k = 0;
        rules.retain(|_| {
            k += 1;
            !used.contains(&(k - 1))
        });
        s.ruled(&mut pool, &rules, &boxes, &mut blocks, body);
        // A long line across the page ends a column.
        bars.extend(rules.iter().filter(|r| r.flat && r.to - r.from > 60.0).map(|r| [r.from, r.at - 0.5, r.to, r.at + 0.5]));
    }
    let mut segs = s.segments(&pool, 0.8);
    for (i, b) in blocks.iter().enumerate() {
        segs.push(Seg { b: b.0, core: [b.0[1], b.0[3]], base: b.0[3], size: 0.0, ids: Vec::new(), block: Some(i) });
    }
    if segs.is_empty() {
        return Vec::new();
    }
    let (x0, x1) = segs.iter().fold((f32::MAX, f32::MIN), |a, s| (a.0.min(s.b[0]), a.1.max(s.b[2])));
    let mut parts = Vec::new();
    s.columns(segs, &bars, [x0, x1], true, body, 0, &mut parts);
    parts.into_iter().map(|(segs, x, full)| Area { x0: x[0], x1: x[1], full, items: s.items(segs, &blocks, body) }).collect()
}

impl Sheet<'_> {
    fn back(&self, r: Rect) -> Rect {
        turned_back(r, self.w, self.h, self.turn)
    }

    /// The letters of `pool` in a part of the page.
    fn held(&self, pool: &[usize], r: Rect) -> Vec<usize> {
        pool.iter().copied().filter(|&i| inside(r, middle(self.l[i].b))).collect()
    }

    /// Letters printed twice to look bold, or with a shadow.
    fn twice(&mut self, pool: &mut Vec<usize>) {
        let mut seen: HashMap<(char, i32, i32), Vec<usize>> = HashMap::new();
        pool.retain(|&i| {
            let l = self.l[i].clone();
            let (x, y) = ((l.b[0] / 4.0).floor() as i32, (l.base / 4.0).floor() as i32);
            let same = |o: &Letter| (o.b[0] - l.b[0]).abs() < 0.14 * l.size && (o.base - l.base).abs() < 0.14 * l.size && (o.size - l.size).abs() < 0.1 * l.size;
            for (dx, dy) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                let near = seen.get(&(l.c, x + dx, y + dy)).into_iter().flatten().take(20);
                if let Some(&j) = near.into_iter().find(|&&j| same(&self.l[j])) {
                    self.l[j].bold = true;
                    return false;
                }
            }
            seen.entry((l.c, x, y)).or_default().push(i);
            true
        });
    }

    fn furigana(&mut self, pool: &mut Vec<usize>) {
        let biggest = pool.iter().filter(|&&i| solid(self.l[i].c)).map(|&i| self.l[i].size).fold(0.0, f32::max);
        let small: Vec<usize> = pool
            .iter()
            .copied()
            .filter(|&i| {
                let l = &self.l[i];
                (kana(l.c) || kanji(l.c) || "・﹅﹆•●○◎◉▲△".contains(l.c)) && l.size < biggest * 0.65
            })
            .collect();
        if small.is_empty() {
            return;
        }
        let mut gone = HashSet::new();
        let mut rows: HashMap<i32, Vec<usize>> = HashMap::new();
        for &i in pool.iter() {
            rows.entry((self.l[i].base / 8.0).floor() as i32).or_default().push(i);
        }
        for seg in self.segments(&small, 0.9) {
            let y = seg.base + 0.12 * seg.size;
            let mut under: Vec<usize> = Vec::new();
            for k in (y / 8.0).floor() as i32..=((y + 5.0 * seg.size) / 8.0).floor() as i32 {
                under.extend(rows.get(&k).into_iter().flatten().copied().filter(|&i| {
                    let l = &self.l[i];
                    let top = l.base - 0.85 * l.size;
                    let over = l.b[2].min(seg.b[2]) - l.b[0].max(seg.b[0]);
                    l.size > seg.size * 1.6 && l.size < seg.size * 3.2 && y - top < 0.35 * l.size && top - y < 0.45 * l.size && over > 0.1 * l.size
                }));
            }
            let base = under.iter().map(|&i| self.l[i].base).fold(f32::MAX, f32::min);
            under.retain(|&i| self.l[i].base - base < 0.3 * self.l[i].size);
            if under.is_empty() {
                continue;
            }
            let text: String = seg.ids.iter().map(|&i| self.l[i].c).collect();
            gone.extend(seg.ids.iter().copied());
            if !text.chars().any(|c| kana(c) || kanji(c)) {
                continue; // dots beside words, for weight
            }
            let reach = |i: usize| {
                let l = &self.l[i];
                (l.b[2].min(seg.b[2]) - l.b[0].max(seg.b[0])) / (l.b[2] - l.b[0]).max(0.1)
            };
            under.sort_by(|&a, &b| self.l[a].b[0].total_cmp(&self.l[b].b[0]));
            // The run of kanji with the most of it.
            let mut runs: Vec<Vec<usize>> = Vec::new();
            let mut last = false;
            for &i in &under {
                let k = kanji(self.l[i].c);
                match runs.last_mut() {
                    Some(r) if k && last => r.push(i),
                    _ if k => runs.push(vec![i]),
                    _ => {}
                }
                last = k;
            }
            let sum = |r: &Vec<usize>| r.iter().map(|&i| reach(i)).sum::<f32>();
            let mut run = runs.into_iter().max_by(|a, b| sum(a).total_cmp(&sum(b))).unwrap_or(under);
            let best = run.iter().copied().max_by(|&a, &b| reach(a).total_cmp(&reach(b)));
            run.retain(|&i| (reach(i) > 0.55 || Some(i) == best) && self.under[i] == 0);
            if !run.is_empty() {
                self.ruby.push(text);
                for i in run {
                    self.under[i] = self.ruby.len() as u32;
                }
            }
        }
        pool.retain(|i| !gone.contains(i));
    }

    /// Browsers draw the dots of a list. They become letters.
    fn dots(&mut self, pool: &mut Vec<usize>, page: &Page) {
        let all = page.shapes.iter().chain(&page.boxes).map(|b| turned(*b, self.w, self.h, self.turn));
        let small = |b: &Rect| (1.5..14.0).contains(&(b[2] - b[0])) && ((b[2] - b[0]) / (b[3] - b[1]).max(0.1) - 1.0).abs() < 0.2;
        let dots: Vec<Rect> = all.filter(small).take(1000).collect();
        if dots.len() * pool.len() > 20_000_000 {
            return;
        }
        for d in dots {
            let y = middle(d)[1];
            let row = |l: &Letter| y > l.base - 0.65 * l.size && y < l.base - 0.1 * l.size && d[2] - d[0] < 0.65 * l.size && l.c != '•';
            let near = |x: f32, l: &Letter| x > -0.2 * l.size && x < 2.2 * l.size;
            let next = pool.iter().copied().filter(|&i| row(&self.l[i]) && near(self.l[i].b[0] - d[2], &self.l[i])).min_by(|&a, &b| self.l[a].b[0].total_cmp(&self.l[b].b[0]));
            let Some(i) = next else { continue };
            if pool.iter().any(|&j| row(&self.l[j]) && self.l[j].b[0] < d[0] && near(d[0] - self.l[j].b[2], &self.l[j])) {
                continue;
            }
            let l = &self.l[i];
            self.l.push(Letter { c: '•', b: [d[0], l.b[1], d[2], l.b[3]], space: false, link: 0, ..l.clone() });
            self.under.push(0);
            pool.push(self.l.len() - 1);
        }
    }

    /// The big first letter of a chapter joins its word.
    fn initials(&mut self, pool: &[usize], body: f32) {
        let alone = |k: usize| {
            let l = &self.l[pool[k]];
            let other = |j: Option<&usize>| j.is_none_or(|&j| self.l[j].size < l.size * 0.6 || (self.l[j].base - l.base).abs() > 0.8 * l.size);
            l.size > body * 1.8 && l.c.is_alphabetic() && other(pool.get(k + 1)) && (k == 0 || other(pool.get(k - 1)))
        };
        let big: Vec<usize> = (0..pool.len()).filter(|&k| alone(k)).map(|k| pool[k]).take(20).collect();
        for i in big {
            let cap = self.l[i].clone();
            let mut lines: Vec<usize> = Vec::new();
            for &j in pool {
                let l = &self.l[j];
                let right = l.b[0] > cap.b[2] - 0.3 * l.size && l.b[0] < cap.b[2] + 2.5 * l.size;
                if j == i || l.size > cap.size * 0.6 || !right || l.base < cap.base - 0.85 * cap.size || l.base > cap.base + 0.3 * l.size {
                    continue;
                }
                match lines.iter_mut().find(|o| (self.l[**o].base - l.base).abs() < 0.4 * l.size) {
                    Some(o) if l.b[0] < self.l[*o].b[0] => *o = j,
                    Some(_) => {}
                    None => lines.push(j),
                }
            }
            lines.sort_by(|&a, &b| self.l[a].base.total_cmp(&self.l[b].base));
            if lines.len() < 2 {
                continue;
            }
            let first = self.l[lines[0]].clone();
            // Only these are words.
            let word = first.space && (!first.c.is_lowercase() || "AIOEY".contains(cap.c));
            self.l[lines[0]].space = word;
            let x1 = if word { first.b[0] - 0.3 * first.size } else { first.b[0] };
            let b = [cap.b[0].min(x1), first.b[1], x1, first.b[3]];
            self.l[i] = Letter { b, base: first.base, size: first.size, face: first.face, color: first.color, ..cap };
            for &j in &lines[1..] {
                self.l[j].b[0] = b[0];
            }
        }
    }

    fn segments(&self, pool: &[usize], gap: f32) -> Vec<Seg> {
        let row = |y: f32| (y / 6.0).floor() as i32;
        let span = |c: [f32; 2]| row(c[0])..=row(c[1]).min(row(c[0]) + 200);
        let mut rows: HashMap<i32, Vec<usize>> = HashMap::new();
        let mut order = pool.to_vec();
        order.sort_by(|&a, &b| self.l[a].b[0].total_cmp(&self.l[b].b[0]));
        // Numbers within `order` from here on.
        let l = |k: usize| &self.l[order[k]];
        for k in 0..order.len() {
            for r in span(core(l(k))) {
                rows.entry(r).or_default().push(k);
            }
        }
        let mut sets = Sets::new(order.len());
        for i in 0..order.len() {
            let (a, c) = (l(i), core(l(i)));
            let mut best: Option<usize> = None;
            for r in span(c) {
                let Some(v) = rows.get(&r) else { continue };
                let from = v.partition_point(|&j| j <= i);
                for &j in v[from..].iter().take(40) {
                    let o = l(j);
                    if o.b[0] - a.b[2] > gap * a.size.max(o.size) && o.b[0] - a.b[2] > gap * a.size * 2.0 {
                        break;
                    }
                    if beside(c, core(o)) {
                        if o.b[0] - a.b[2] <= gap * a.size.max(o.size) && best.is_none_or(|b| j < b) {
                            best = Some(j);
                        }
                        break;
                    }
                }
            }
            if let Some(j) = best {
                sets.join(i, j);
            }
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for k in 0..order.len() {
            groups.entry(sets.of(k)).or_default().push(order[k]);
        }
        groups.into_values().map(|ids| self.seg(ids)).collect()
    }

    fn seg(&self, ids: Vec<usize>) -> Seg {
        let size = common(ids.iter().map(|&i| (self.l[i].size, 1)));
        let base = median(ids.iter().map(|&i| &self.l[i]).filter(|l| l.size > size * 0.85).map(|l| l.base).collect());
        let b = ids.iter().map(|&i| self.l[i].b).reduce(join).unwrap_or_default();
        // As high as its usual letters.
        let b = [b[0], base - 0.9 * size, b[2], base + 0.25 * size];
        Seg { b, core: [base - 0.7 * size, base], base, size, ids, block: None }
    }

    /// Pieces next to each other become rows.
    fn rows(&self, mut segs: Vec<Seg>) -> Vec<Vec<Seg>> {
        let mid = |s: &Seg| s.core[0] + s.core[1];
        segs.sort_by(|a, b| mid(a).total_cmp(&mid(b)));
        let mut rows: Vec<Vec<Seg>> = Vec::new();
        for s in segs {
            let fits = |r: &&mut Vec<Seg>| {
                s.block.is_none() && r[0].block.is_none() && r.iter().any(|o| beside(o.core, s.core)) && !r.iter().any(|o| o.b[0] < s.b[2] - 1.0 && s.b[0] < o.b[2] - 1.0)
            };
            match rows.iter_mut().rev().take(6).find(fits) {
                Some(r) => r.push(s),
                None => rows.push(vec![s]),
            }
        }
        for r in &mut rows {
            r.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
        }
        rows.sort_by(|a, b| mid(&a[0]).total_cmp(&mid(&b[0])));
        rows
    }

    // -------------------------------------------------------------- lines

    fn line<'s>(&self, segs: impl IntoIterator<Item = &'s Seg>) -> Line {
        let mut ids: Vec<usize> = segs.into_iter().flat_map(|s| s.ids.iter().copied()).collect();
        let l = |i: usize| &self.l[i];
        ids.sort_by(|&a, &b| l(a).b[0].total_cmp(&l(b).b[0]));
        if self.turn == 1 {
            // Digits side by side share one place in a vertical line.
            let mut k = 0;
            while k < ids.len() {
                let mut j = k + 1;
                while j < ids.len() && l(ids[j]).b[0] - l(ids[k]).b[0] < 0.2 * l(ids[k]).size && l(ids[j]).c.is_ascii() && l(ids[k]).c.is_ascii() && l(ids[k]).turn == 0 {
                    j += 1;
                }
                ids[k..j].sort_by(|&a, &b| l(b).b[1].total_cmp(&l(a).b[1]));
                k = j;
            }
        }
        let right = ids.iter().filter(|&&i| rtl(l(i).c)).count() * 2 > ids.len();
        let main = self.seg(ids.clone());
        let (size, base) = (main.size.max(0.1), main.base);
        // Letters set apart evenly aren't words of one letter.
        let gaps: Vec<f32> = ids.windows(2).map(|p| l(p[1]).b[0] - l(p[0]).b[2]).collect();
        let track = if gaps.len() >= 4 { median(gaps.clone()).clamp(0.0, size) } else { 0.0 };
        let mut out = Line { x0: main.b[0], x1: main.b[2], base, size, place: self.back(main.b), mono: true, bold: true, first: -1.0, ..Default::default() };
        let mut ruby = 0;
        for (k, &i) in ids.iter().enumerate() {
            let c = l(i);
            let face = self.faces.get(c.face as usize).copied().unwrap_or_default();
            let small = c.size < size * 0.9;
            let group = self.under[i];
            let span = Span {
                text: String::new(),
                size: c.size,
                color: c.color,
                link: c.link,
                bold: face.bold || c.bold,
                italic: face.italic,
                mono: face.mono,
                under: c.under,
                strike: c.strike,
                raised: small && base - c.base > 0.14 * size,
                lowered: small && c.base - base > 0.06 * size,
                ruby: self.ruby.get((group as usize).wrapping_sub(1)).cloned(),
                note: 0,
            };
            out.mono &= face.mono;
            out.bold &= span.bold || !c.c.is_alphanumeric();
            if k > 0 {
                let (p, gap) = (l(ids[k - 1]), gaps[k - 1]);
                let em = c.size.max(p.size).min(size * 1.2);
                let dense = solid(p.c) || solid(c.c);
                // In a script that runs left the space is noted on the other side.
                let told = if right { p.space } else { c.space };
                let space = if dense {
                    (told && gap > 0.15 * em || gap > 0.9 * em) as usize
                } else if face.mono && p.face == c.face {
                    let wide = (c.b[2] - c.b[0]).max(0.1);
                    ((gap / wide).round().max((told && gap > 0.2 * wide) as u8 as f32) as usize).min(200)
                } else {
                    (told && gap > track + 0.04 * em || gap > track + if track > 0.0 { 0.2 } else { 0.17 } * em) as usize
                };
                if space > 0 {
                    if out.first < 0.0 {
                        out.first = p.b[2] - out.x0;
                    }
                    if let Some(s) = out.spans.last_mut() {
                        s.text.extend(std::iter::repeat_n(' ', space));
                    }
                }
            }
            let same = |s: &Span| group == ruby && Span { text: String::new(), size: span.size, ..s.clone() } == span;
            match out.spans.last_mut() {
                Some(s) if same(s) => s.text.push(c.c),
                _ => out.spans.push(Span { text: c.c.into(), ..span }),
            }
            ruby = group;
        }
        if right {
            turn_round(&mut out.spans);
        }
        if out.first < 0.0 {
            out.first = out.x1 - out.x0;
        }
        if ids.first().is_some_and(|&i| solid(l(i).c)) {
            out.first = out.first.min(size * 2.0);
        }
        unspread(&mut out.spans);
        out
    }

    /// A column's lines from the top down, with its pictures and tables between them.
    fn items(&self, segs: Vec<Seg>, blocks: &[(Rect, Item)], body: f32) -> Vec<Item> {
        let rows = self.rows(segs);
        let mut out = Vec::new();
        let mut at = 0;
        while at < rows.len() {
            if let Some(i) = rows[at][0].block {
                out.push(blocks[i].1.clone());
                at += 1;
            } else if let Some(n) = self.lined_up(&rows[at..], body, &mut out) {
                at += n;
            } else {
                let mut line = self.line(&rows[at]);
                leader(&mut line);
                out.push(Item::Line(line));
                at += 1;
            }
        }
        out
    }

    // -------------------------------------------------------------- columns

    /// Cuts at the white strip between two columns, and goes on in the parts.
    #[allow(clippy::too_many_arguments)]
    fn columns(&self, segs: Vec<Seg>, bars: &[Rect], x: [f32; 2], full: bool, body: f32, depth: u8, out: &mut Vec<(Vec<Seg>, [f32; 2], bool)>) {
        if segs.is_empty() {
            return;
        }
        let best = if depth < 24 && (3..3000).contains(&segs.len()) { self.strip(&segs, bars, x, body) } else { None };
        let Some((at, y)) = best else {
            return out.push((segs, x, full));
        };
        let (mut above, mut left, mut right, mut below) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for s in segs {
            let m = (s.core[0] + s.core[1]) / 2.0;
            let to = match () {
                _ if m < y[0] => &mut above,
                _ if m > y[1] => &mut below,
                _ if (s.b[0] + s.b[2]) / 2.0 < at => &mut left,
                _ => &mut right,
            };
            to.push(s);
        }
        let end = left.iter().map(|s| s.b[2]).fold(x[0], f32::max);
        let start = right.iter().map(|s| s.b[0]).fold(x[1], f32::min);
        self.columns(above, bars, x, full, body, depth + 1, out);
        self.columns(left, bars, [x[0], end], false, body, depth + 1, out);
        self.columns(right, bars, [start, x[1]], false, body, depth + 1, out);
        self.columns(below, bars, x, full, body, depth + 1, out);
    }

    /// The best white strip: its middle, and from where to where.
    fn strip(&self, segs: &[Seg], bars: &[Rect], x: [f32; 2], body: f32) -> Option<(f32, [f32; 2])> {
        const STEP: f32 = 2.0;
        let bins = (((x[1] - x[0]) / STEP) as usize).min(2000);
        let min = (0.7 * body).clamp(5.0, 14.0);
        let mut best: Option<(f32, f32, [f32; 2])> = None;
        let (top, end) = segs.iter().fold((f32::MAX, f32::MIN), |a, s| (a.0.min(s.b[1]), a.1.max(s.b[3])));
        let mut tried: Vec<[f32; 4]> = Vec::new();
        for k in 1..bins {
            let at = x[0] + k as f32 * STEP;
            let mut ys: Vec<[f32; 2]> = segs.iter().filter(|s| s.b[0] < at && s.b[2] > at).map(|s| s.core).collect();
            ys.extend(bars.iter().filter(|b| b[0] < at - 12.0 && b[2] > at + 12.0 && b[1] > top && b[3] < end).map(|b| [b[1], b[3]]));
            ys.push([end, end]);
            ys.sort_by(|a, b| a[0].total_cmp(&b[0]));
            let mut from = top;
            for y in ys {
                let part = [from, y[0]];
                from = from.max(y[1]);
                if part[1] - part[0] < 1.8 * body {
                    continue;
                }
                // As wide as it gets over this height.
                let (mut a, mut b) = (x[0], x[1]);
                for s in segs.iter().filter(|s| s.core[1] > part[0] && s.core[0] < part[1]) {
                    if s.b[2] <= at {
                        a = a.max(s.b[2]);
                    } else if s.b[0] >= at {
                        b = b.min(s.b[0]);
                    }
                }
                if b - a < min || tried.contains(&[a, b, part[0], part[1]]) {
                    continue;
                }
                tried.push([a, b, part[0], part[1]]);
                if let Some((score, y)) = self.worth(segs, a, b, part, body) {
                    if best.is_none_or(|o| score > o.0) {
                        best = Some((score, (a + b) / 2.0, y));
                    }
                }
            }
        }
        best.map(|b| (b.1, b.2))
    }

    /// Whether left and right of a white strip are columns, not the cells of a table.
    fn worth(&self, segs: &[Seg], a: f32, b: f32, y: [f32; 2], body: f32) -> Option<(f32, [f32; 2])> {
        struct Side {
            /// Foot line, width, size.
            rows: Vec<[f32; 3]>,
            wide: f32,
            pictures: usize,
        }
        let side = |left: bool| {
            let within = |s: &&Seg| s.core[0] + s.core[1] > 2.0 * y[0] && s.core[0] + s.core[1] < 2.0 * y[1] && if left { s.b[2] <= a + 0.1 } else { s.b[0] >= b - 0.1 };
            let mut v: Vec<&Seg> = segs.iter().filter(within).collect();
            v.sort_by(|a, b| a.base.total_cmp(&b.base));
            let mut rows: Vec<[f32; 3]> = Vec::new();
            for s in v.iter().filter(|s| s.block.is_none()) {
                match rows.last_mut() {
                    Some(r) if (r[0] - s.base).abs() < 0.3 * s.size => r[1] += s.b[2] - s.b[0],
                    _ => rows.push([s.base, s.b[2] - s.b[0], s.size]),
                }
            }
            let x = v.iter().fold([f32::MAX, f32::MIN], |x, s| [x[0].min(s.b[0]), x[1].max(s.b[2])]);
            Side { rows, wide: x[1] - x[0], pictures: v.iter().filter(|s| s.block.is_some() && s.b[3] - s.b[1] > 30.0).count() }
        };
        let (l, r) = (side(true), side(false));
        let prose = |s: &Side| s.wide > 7.0 * body && s.rows.len() >= 3 && s.rows.iter().filter(|r| r[1] > 0.72 * s.wide).count() * 2 >= s.rows.len();
        let (few, many) = if l.rows.len() < r.rows.len() { (&l, &r) } else { (&r, &l) };
        if few.rows.is_empty() {
            // A picture beside a text.
            let ok = few.pictures > 0 && many.rows.len() >= 3 && b - a > 0.8 * body;
            return ok.then_some((many.rows.len() as f32, y));
        }
        let same = few.rows.iter().filter(|q| many.rows.iter().any(|r| (r[0] - q[0]).abs() < 0.12 * r[2])).count();
        let wide = |s: &Side| s.wide > 5.0 * body;
        // Lists side by side on a slide.
        let loose = few.rows.len() >= 2 && b - a > 2.2 * body && wide(&l) && wide(&r) && (same * 3 < few.rows.len() * 2 || self.marked(segs, b, y));
        if !(prose(&l) && prose(&r) || loose || few.pictures > 0 && prose(many) && wide(few)) {
            return None;
        }
        // Both sides have to be there for a while, or it is a margin.
        let (first, last) = (|s: &Side| s.rows[0][0], |s: &Side| s.rows[s.rows.len() - 1][0]);
        if last(&l).min(last(&r)) - first(&l).max(first(&r)) < 1.2 * body && l.pictures + r.pictures == 0 {
            return None;
        }
        // A title at the left with nothing beside it starts a new part of the page.
        let mut y = y;
        for w in l.rows.windows(2) {
            let (p, q) = (w[0], w[1]);
            let empty = !r.rows.iter().any(|r| r[0] > p[0] + 0.5 * p[2] && r[0] < q[0] + 0.9 * q[2]);
            if q[2] > 1.15 * body && q[0] - p[0] > 1.5 * q[2] && empty && q[0] > first(&r) {
                y[1] = q[0] - q[2];
                break;
            }
        }
        let rows = |s: &Side| s.rows.iter().filter(|r| r[0] < y[1]).count() as f32;
        Some((rows(&l).min(rows(&r)) + 0.2 * rows(&l).max(rows(&r)), y))
    }

    /// A list starts right after `x`.
    fn marked(&self, segs: &[Seg], x: f32, y: [f32; 2]) -> bool {
        let dot = |s: &&Seg| s.b[0] > x - 2.0 && s.base > y[0] && s.core[0] < y[1] && s.ids.first().is_some_and(|&i| "•◦▪●○■‣➢✓".contains(self.l[i].c));
        segs.iter().filter(dot).count() >= 2
    }

    // -------------------------------------------------------------- tables

    fn cell(&self, ids: &[usize], width: f32) -> TableCell {
        TableCell { lines: self.rows(self.segments(ids, 3.0)).iter().map(|r| self.line(r)).collect(), width, across: 1, down: 1 }
    }

    /// Tables with lines around their cells.
    fn grids(&self, pool: &mut Vec<usize>, rules: &mut Vec<Rule>, boxes: &[Rect], blocks: &mut Vec<(Rect, Item)>) {
        let mut all = rules.clone();
        if boxes.len() < 1500 {
            for b in boxes.iter().filter(|b| area(**b) < 0.5 * self.w * self.h && b[3] - b[1] > 7.0 && b[2] - b[0] > 7.0) {
                all.extend([1, 3].map(|k| Rule { flat: true, at: b[k], from: b[0], to: b[2] }));
                all.extend([0, 2].map(|k| Rule { flat: false, at: b[k], from: b[1], to: b[3] }));
            }
        }
        all.retain(|r| r.to - r.from > 5.0);
        if all.len() < 4 || all.len() > 5000 {
            return;
        }
        const NEAR: f32 = 3.0;
        let mut sets = Sets::new(all.len());
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate().skip(i + 1) {
                let touch = if a.flat == b.flat {
                    (a.at - b.at).abs() < NEAR && a.from < b.to + NEAR && b.from < a.to + NEAR
                } else {
                    a.at > b.from - NEAR && a.at < b.to + NEAR && b.at > a.from - NEAR && b.at < a.to + NEAR
                };
                if touch {
                    sets.join(i, j);
                }
            }
        }
        let mut groups: BTreeMap<usize, Vec<Rule>> = BTreeMap::new();
        for (i, r) in all.into_iter().enumerate() {
            groups.entry(sets.of(i)).or_default().push(r);
        }
        for g in groups.into_values().filter(|g| g.len() >= 4) {
            let r = g.iter().map(|r| if r.flat { [r.from, r.at, r.to, r.at] } else { [r.at, r.from, r.at, r.to] }).reduce(join).unwrap_or_default();
            let Some(rows) = self.grid(&g, r, pool) else { continue };
            pool.retain(|&i| !inside(grown(r, 1.0), middle(self.l[i].b)));
            rules.retain(|q| !inside(grown(r, 2.0), if q.flat { [(q.from + q.to) / 2.0, q.at] } else { [q.at, (q.from + q.to) / 2.0] }));
            blocks.push((r, Item::Table(rows, self.back(r))));
        }
    }

    fn grid(&self, g: &[Rule], r: Rect, pool: &[usize]) -> Option<Vec<Vec<TableCell>>> {
        let stops = |flat: bool, ends: [f32; 2]| {
            let mut v: Vec<f32> = g.iter().filter(|r| r.flat == flat).map(|r| r.at).chain(ends).collect();
            v.sort_by(f32::total_cmp);
            let mut out: Vec<f32> = Vec::new();
            for x in v {
                if out.last().is_none_or(|l| x - l > 4.0) {
                    out.push(x);
                }
            }
            out
        };
        let (xs, ys) = (stops(false, [r[0], r[2]]), stops(true, [r[1], r[3]]));
        let (nc, nr) = (xs.len() - 1, ys.len() - 1);
        if nc < 2 || nr < 1 || nc > 60 || nr > 400 {
            return None;
        }
        let find = |v: &[f32], x: f32| v.partition_point(|s| *s <= x).clamp(1, v.len() - 1) - 1;
        let mut cells: Vec<Vec<usize>> = vec![Vec::new(); nc * nr];
        for &i in pool {
            let (l, m) = (&self.l[i], middle(self.l[i].b));
            if inside(grown(r, 1.0), m) {
                cells[find(&ys, l.base - 0.35 * l.size) * nc + find(&xs, m[0])].push(i);
            }
        }
        let wall = |flat: bool, at: f32, a: f32, b: f32| {
            let there: f32 = g.iter().filter(|r| r.flat == flat && (r.at - at).abs() < 4.5).map(|r| (r.to.min(b) - r.from.max(a)).max(0.0)).sum();
            there > 0.55 * (b - a)
        };
        let mut seen = vec![false; nc * nr];
        let (mut rows, mut full, mut count, mut used) = (Vec::new(), 0, 0, HashSet::new());
        for y in 0..nr {
            let mut row = Vec::new();
            for x in 0..nc {
                if seen[y * nc + x] {
                    continue;
                }
                let mut x2 = x + 1;
                while x2 < nc && !seen[y * nc + x2] && !wall(false, xs[x2], ys[y], ys[y + 1]) {
                    x2 += 1;
                }
                let mut y2 = y + 1;
                while y2 < nr && (x..x2).all(|c| !seen[y2 * nc + c] && !wall(true, ys[y2], xs[c], xs[c + 1])) {
                    y2 += 1;
                }
                let mut ids = Vec::new();
                for cy in y..y2 {
                    for cx in x..x2 {
                        seen[cy * nc + cx] = true;
                        ids.append(&mut cells[cy * nc + cx]);
                    }
                }
                count += 1;
                if !ids.is_empty() {
                    full += 1;
                    used.insert(x);
                }
                row.push(TableCell { across: (x2 - x) as u16, down: (y2 - y) as u16, ..self.cell(&ids, xs[x2] - xs[x]) });
            }
            rows.push(row);
        }
        // One box in another, or a chart's grid.
        if used.len() < 2 || full * 5 < count * 2 || full < 3 {
            return None;
        }
        let rows: Vec<Vec<TableCell>> = rows.into_iter().flat_map(split_row).collect();
        (rows.len() > 1).then(|| tidy(rows))
    }

    /// Tables that only have lines along their rows.
    fn ruled(&self, pool: &mut Vec<usize>, rules: &[Rule], boxes: &[Rect], blocks: &mut Vec<(Rect, Item)>, body: f32) {
        let mut flat: Vec<Rule> = rules.iter().filter(|r| r.flat && r.to - r.from > 8.0).cloned().collect();
        // Rows with a colour behind them.
        let band = |b: &&Rect| b[2] - b[0] > 100.0 && (8.0..80.0).contains(&(b[3] - b[1]));
        flat.extend(boxes.iter().filter(band).take(300).flat_map(|b| [1, 3].map(|k| Rule { flat: true, at: b[k], from: b[0], to: b[2] })));
        if flat.len() > 3000 {
            return;
        }
        // Some are drawn cell by cell.
        flat.sort_by(|a, b| ((a.at / 1.5).round() as i64).cmp(&((b.at / 1.5).round() as i64)).then(a.from.total_cmp(&b.from)));
        let mut lines: Vec<Rule> = Vec::new();
        for r in flat {
            match lines.last_mut() {
                Some(l) if (l.at - r.at).abs() < 1.6 && r.from < l.to + 2.5 => l.to = l.to.max(r.to),
                _ => lines.push(r),
            }
        }
        lines.retain(|r| r.to - r.from > 60.0);
        while let Some(first) = lines.first().cloned() {
            let (group, rest): (Vec<Rule>, Vec<Rule>) = lines.into_iter().partition(|r| (r.from - first.from).abs() < 4.0 && (r.to - first.to).abs() < 4.0);
            lines = rest;
            let mut from = 0;
            while from + 1 < group.len() {
                // As many lines as belong together.
                let mut done = None;
                for to in (from + 1..group.len().min(from + 80)).rev() {
                    let mut r = [first.from - 2.0, group[from].at, first.to + 2.0, group[to].at];
                    if r[3] - r[1] < 1.5 * body || blocks.iter().any(|b| area(cut(b.0, r)) > 0.0) {
                        continue;
                    }
                    let held = |r: Rect| pool.iter().copied().filter(|&i| inside(r, [middle(self.l[i].b)[0], self.l[i].base - 0.3 * self.l[i].size])).collect::<Vec<usize>>();
                    let mut ids = held(r);
                    // The first row often has a line under it only, the last one over it.
                    for k in [1, 3] {
                        let row = if k == 1 { [r[0], r[1] - 2.0 * body, r[2], r[1]] } else { [r[0], r[3], r[2], r[3] + 2.0 * body] };
                        let more = held(row);
                        let rows = self.rows(self.segments(&more, 0.8));
                        let (a, b) = (stops(&self.rows(self.segments(&ids, 0.8))), stops(&self.rows(self.segments(&[&ids[..], &more].concat(), 0.8))));
                        let free = !blocks.iter().any(|b| area(cut(b.0, row)) > 0.0);
                        if rows.len() == 1 && rows[0].len() > 1 && free && a.is_some() && a.map(|c| c.len()) == b.map(|c| c.len()) {
                            r[k] = if k == 1 { rows[0][0].b[1] } else { rows[0][0].b[3] };
                            ids.extend(more);
                        }
                    }
                    let ys: Vec<f32> = group[from..=to].iter().map(|r| r.at).collect();
                    if let Some(t) = self.open_table(&ids, &ys, body) {
                        done = Some((to, r, ids, t));
                        break;
                    }
                }
                let Some((to, r, ids, t)) = done else {
                    from += 1;
                    continue;
                };
                let ids: HashSet<usize> = ids.into_iter().collect();
                pool.retain(|i| !ids.contains(i));
                blocks.push((r, Item::Table(t, self.back(r))));
                from = to;
            }
        }
    }

    fn open_table(&self, ids: &[usize], ys: &[f32], body: f32) -> Option<Vec<Vec<TableCell>>> {
        let rows = self.rows(self.segments(ids, 0.8));
        let several = rows.iter().filter(|r| r.len() > 1).count();
        if rows.len() < 2 || several * 5 < rows.len() * 3 || ys.len() < 3 && several < 3 {
            return None;
        }
        // Wide gaps are the end of the table and the start of something else.
        let gap = rows.windows(2).map(|p| p[1][0].base - p[0][0].base).fold(0.0, f32::max);
        let cols = stops(&rows)?;
        if gap > 7.0 * body || prose(&rows, &cols, body) {
            return None;
        }
        // Between two lines there is one row, or as many as have something in most columns.
        let mut table: Vec<(usize, Vec<Vec<usize>>)> = Vec::new();
        for r in &rows {
            let mut cells = vec![Vec::new(); cols.len()];
            for &i in r.iter().flat_map(|s| &s.ids) {
                let x = middle(self.l[i].b)[0];
                cells[cols.iter().position(|c| x < c[1]).unwrap_or(cols.len() - 1)].push(i);
            }
            table.push((ys.iter().filter(|l| **l < r[0].base).count(), cells));
        }
        let whole = |t: &&(usize, Vec<Vec<usize>>)| !t.1[0].is_empty() && t.1.iter().filter(|c| !c.is_empty()).count() * 2 > cols.len();
        let mut out: Vec<Vec<Vec<usize>>> = Vec::new();
        let mut last = usize::MAX;
        for (band, cells) in &table {
            let several = table.iter().filter(|t| t.0 == *band).filter(whole).count() > 1;
            match out.last_mut() {
                Some(o) if *band == last && (!several || cells[0].is_empty()) => o.iter_mut().zip(cells).for_each(|(o, c)| o.extend(c)),
                _ => out.push(cells.clone()),
            }
            last = *band;
        }
        let rows = out.into_iter().map(|r| r.iter().zip(&cols).map(|(c, x)| self.cell(c, x[1] - x[0])).collect()).collect::<Vec<Vec<_>>>();
        (rows.len() > 1).then(|| tidy(rows))
    }

    /// Rows without any lines whose cells stand under each other. Only when it is very clear.
    fn lined_up(&self, rows: &[Vec<Seg>], body: f32, out: &mut Vec<Item>) -> Option<usize> {
        let ok = |r: &&Vec<Seg>| r.len() > 1 && r[0].block.is_none() && r.windows(2).all(|p| p[1].b[0] - p[0].b[2] > 0.95 * body);
        let mut n = rows.iter().take(400).take_while(ok).count();
        let text = |s: &Seg| s.ids.iter().map(|&i| self.l[i].c).collect::<String>();
        while n >= 3 {
            let part = &rows[..n];
            let gaps: Vec<f32> = part.windows(2).map(|p| p[1][0].base - p[0][0].base).collect();
            let usual = median(gaps.clone());
            if let Some(k) = gaps.iter().position(|g| *g > 1.9 * usual) {
                n = k + 1;
                continue;
            }
            let cols = stops(part)?;
            if cols.len() == 2 && n < 4 || prose(part, &cols, body) {
                return None;
            }
            // "1." and what follows is a list, dots and a number a table of contents.
            let mark = |t: String| t.chars().count() < 4 && !t.chars().all(char::is_alphanumeric);
            if part.iter().filter(|r| mark(text(&r[0]))).count() * 2 > n || part.iter().flatten().map(text).any(|t| t.contains("....") || t.contains("……")) {
                return None;
            }
            let last: Vec<u32> = part.iter().filter_map(|r| text(&r[r.len() - 1]).parse().ok()).collect();
            if cols.len() == 2 && last.len() == n && last.windows(2).all(|p| p[0] <= p[1]) && last[n - 1] > last[0] {
                for r in part {
                    out.push(Item::Line(Line { toc: true, ..self.line(&r[..r.len() - 1]) }));
                }
                return Some(n);
            }
            // Each column keeps one edge, or its middle.
            let within = |s: &&Seg, c: &[f32; 2]| s.b[0] >= c[0] - 1.0 && s.b[2] <= c[1] + 1.0;
            let straight = cols.iter().all(|c| {
                let v: Vec<&Seg> = part.iter().flatten().filter(|s| within(s, c)).collect();
                let close = |f: &dyn Fn(&Seg) -> f32| {
                    let m = median(v.iter().map(|s| f(s)).collect());
                    v.iter().filter(|s| (f(s) - m).abs() < 0.3 * body).count() * 5 >= v.len() * 4
                };
                v.len() * 5 >= n * 3 && (close(&|s| s.b[0]) || close(&|s| s.b[2]) || close(&|s| (s.b[0] + s.b[2]) / 2.0))
            });
            if !straight {
                return None;
            }
            let table = part.iter().map(|r| {
                cols.iter().map(|c| self.cell(&r.iter().filter(|s| within(s, c)).flat_map(|s| s.ids.iter().copied()).collect::<Vec<_>>(), c[1] - c[0])).collect()
            });
            let r = part.iter().flatten().map(|s| s.b).reduce(join).unwrap_or_default();
            out.push(Item::Table(tidy(table.collect()), self.back(r)));
            return Some(n);
        }
        None
    }

    // -------------------------------------------------------------- pictures

    /// How much of a part of the page its letters fill.
    fn ink(&self, ids: &[usize], r: Rect) -> f32 {
        ids.iter().map(|&i| self.l[i].size * self.l[i].size * 0.5).sum::<f32>() / area(r).max(1.0)
    }

    fn pictures(&self, pool: &mut Vec<usize>, page: &Page, rules: &[Rule], boxes: &[Rect], blocks: &mut Vec<(Rect, Item)>, body: f32) {
        let (w, h) = if self.turn % 2 == 1 { (self.h, self.w) } else { (self.w, self.h) };
        let sheet = w * h;
        let tables: Vec<Rect> = blocks.iter().map(|b| b.0).collect();
        let mut found: Vec<(Rect, bool)> = Vec::new(); // a photo?
        for b in page.images.iter().map(|i| turned(i.b, self.w, self.h, self.turn)) {
            // Pictures come in strips, too, so thin ones count once they are joined.
            if b[2] - b[0] > 2.0 && b[3] - b[1] > 2.0 && !(area(b) > 0.75 * sheet && pool.len() > 20) && found.len() < 3000 {
                found.push((b, true));
            }
        }
        self.drawings(pool, page, rules, boxes, &tables, [w, h], &mut found);
        together(&mut found);
        for (mut r, photo) in found {
            let (bw, bh) = (r[2] - r[0], r[3] - r[1]);
            if bw.max(bh) < 24.0 || bw.min(bh) < 8.0 || bw.max(bh) > 25.0 * bw.min(bh) || tables.iter().any(|t| area(cut(*t, r)) > 0.5 * area(r)) {
                continue;
            }
            let text = self.held(pool, r);
            if text.len() > 400 || text.len() > 60 && (self.ink(&text, r) > 0.22 || area(r) > 0.6 * sheet) {
                continue; // something behind a text
            }
            let mut near: Vec<usize> = Vec::new();
            if !photo {
                // Names and numbers along the edges of a chart.
                let segs = self.segments(pool, 0.8);
                for _ in 0..2 {
                    let edge = grown(r, 1.1 * body.min(14.0));
                    let mut wider = r;
                    for s in &segs {
                        if near.contains(&s.ids[0]) || area(cut(edge, s.b)) <= 0.0 || inside(r, middle(s.b)) {
                            continue;
                        }
                        let t: String = s.ids.iter().take(8).map(|&i| self.l[i].c).collect();
                        let says = ["Fig", "Tab", "図", "表", "Abb", "Cha"].iter().any(|w| t.starts_with(w));
                        let small = s.ids.len() < 25 && s.b[2] - s.b[0] < 0.45 * bw && s.size < 1.05 * body && s.b[0] > r[0] - 60.0 && s.b[2] < r[2] + 60.0;
                        if small && !says && !blocks.iter().any(|b| area(cut(b.0, s.b)) > 0.0) {
                            wider = join(wider, s.b);
                            near.extend(&s.ids);
                        }
                    }
                    r = wider;
                }
                // No line of text may be cut by it.
                for s in segs.iter().filter(|s| s.ids.len() > 24 && !near.contains(&s.ids[0])) {
                    if area(cut(r, s.b)) <= 0.0 || inside(r, middle(s.b)) {
                        continue;
                    }
                    if s.b[1] + s.b[3] > r[1] + r[3] {
                        r[3] = r[3].min(s.b[1]);
                    } else {
                        r[1] = r[1].max(s.b[3]);
                    }
                }
            }
            // Titles over a picture stay text.
            let big = text.len() > 2 && text.iter().any(|&i| self.l[i].size > 1.25 * body && self.l[i].size > 11.0);
            if !big {
                let gone: HashSet<usize> = self.held(pool, r).into_iter().chain(near).collect();
                pool.retain(|i| !gone.contains(i));
            }
            let r = cut(grown(r, if photo { 0.0 } else { 2.0 }), [0.0, 0.0, w, h]);
            if area(r) > 0.0 {
                blocks.push((r, Item::Picture(self.back(r), big)));
            }
        }
    }

    /// Charts and the like: shapes that touch each other, found on a coarse net.
    #[allow(clippy::too_many_arguments)]
    fn drawings(&self, pool: &[usize], page: &Page, rules: &[Rule], boxes: &[Rect], tables: &[Rect], [w, h]: [f32; 2], found: &mut Vec<(Rect, bool)>) {
        const NET: f32 = 8.0;
        let sheet = w * h;
        let free = |r: &Rect| !tables.iter().any(|t| inside(grown(*t, 3.0), middle(*r)));
        let quick = page.shapes.len() + boxes.len() < 3000;
        let mut parts: Vec<(Rect, usize)> = Vec::new();
        for s in page.shapes.iter().map(|b| turned(*b, self.w, self.h, self.turn)).filter(free) {
            // Round corners around a text are a box, not a drawing.
            if area(s) < 0.6 * sheet && (area(s) < 400.0 || !quick || self.held(pool, s).len() < 12) {
                parts.push((s, 2));
            }
        }
        parts.extend(boxes.iter().filter(|b| free(b) && area(**b) < 0.4 * sheet && quick && self.held(pool, **b).len() < 8).map(|b| (*b, 1)));
        if parts.is_empty() {
            return;
        }
        for r in rules.iter().filter(|r| r.to - r.from < 0.8 * w) {
            let b = if r.flat { [r.from, r.at, r.to, r.at] } else { [r.at, r.from, r.at, r.to] };
            if free(&b) {
                parts.push((b, 0));
            }
        }
        let (nx, ny) = (((w / NET) as usize + 1).min(2000), ((h / NET) as usize + 1).min(2000));
        let at = |v: f32, n: usize| ((v.max(0.0) / NET) as usize).min(n - 1);
        let mut net = vec![0usize; nx * ny];
        let mut cells = 0;
        for (b, _) in &parts {
            for y in at(b[1], ny)..=at(b[3], ny) {
                net[y * nx + at(b[0], nx)..=y * nx + at(b[2], nx)].fill(usize::MAX);
                cells += 1;
            }
            if cells > 10_000_000 {
                return;
            }
        }
        let mut n = 0;
        for start in 0..net.len() {
            if net[start] != usize::MAX {
                continue;
            }
            n += 1;
            net[start] = n;
            let mut todo = vec![start];
            while let Some(i) = todo.pop() {
                let (x, y) = (i % nx, i / nx);
                for q in y.saturating_sub(1)..=(y + 1).min(ny - 1) {
                    for p in x.saturating_sub(1)..=(x + 1).min(nx - 1) {
                        if net[q * nx + p] == usize::MAX {
                            net[q * nx + p] = n;
                            todo.push(q * nx + p);
                        }
                    }
                }
            }
        }
        let mut groups: Vec<(Rect, [usize; 3], Vec<Rect>)> = vec![([f32::MAX, f32::MAX, f32::MIN, f32::MIN], [0; 3], Vec::new()); n];
        for (b, kind) in &parts {
            let g = &mut groups[net[at(b[1], ny) * nx + at(b[0], nx)] - 1];
            g.0 = join(g.0, *b);
            g.1[*kind] += 1;
            if *kind == 1 && g.2.len() < 200 {
                g.2.push(*b);
            }
        }
        for (r, [lines, bars, curves], rects) in groups {
            let r = cut(r, [0.0, 0.0, w, h]);
            if r[2] - r[0] < 50.0 || r[3] - r[1] < 36.0 || area(r) > 0.85 * sheet {
                continue;
            }
            // Bars of a chart: not all the same, and not under each other like a table's rows.
            let apart = |k: usize| rects.iter().any(|a| (a[k] - rects[0][k]).abs() > 2.0);
            let uneven = apart(0) && (apart(1) || apart(3)) || apart(2) && apart(1);
            let text = self.held(pool, r);
            let drawing = curves >= 4 || curves >= 1 && (curves + bars + lines >= 4 || text.len() < 4) || bars >= 3 && uneven;
            if drawing && text.len() < 260 && self.ink(&text, r) < 0.3 {
                found.push((r, false));
            }
        }
    }

    /// Lines right under words, or through them. Gives those that are.
    fn underline(&mut self, pool: &[usize], rules: &[Rule]) -> HashSet<usize> {
        let mut flat: Vec<usize> = (0..rules.len()).filter(|&k| rules[k].flat).collect();
        flat.sort_by(|&a, &b| rules[a].at.total_cmp(&rules[b].at));
        let mut hits: Vec<(usize, usize, bool)> = Vec::new();
        for &i in pool {
            let l = &self.l[i];
            let x = middle(l.b)[0];
            let from = flat.partition_point(|&k| rules[k].at < l.base - 0.45 * l.size);
            for &k in flat[from..].iter().take(60).take_while(|&&k| rules[k].at < l.base + 0.3 * l.size) {
                let r = &rules[k];
                if x > r.from && x < r.to && (r.at > l.base || r.at < l.base - 0.15 * l.size) {
                    hits.push((k, i, r.at < l.base));
                }
            }
        }
        // A line of its own is longer than the words over it.
        let mut wide = vec![0.0; rules.len()];
        for h in &hits {
            wide[h.0] += self.l[h.1].b[2] - self.l[h.1].b[0];
        }
        hits.retain(|h| wide[h.0] > 0.7 * (rules[h.0].to - rules[h.0].from));
        for &(_, i, strike) in &hits {
            self.l[i].strike |= strike;
            self.l[i].under |= !strike;
        }
        hits.into_iter().map(|h| h.0).collect()
    }
}

/// Strips of one picture, and what is drawn over it.
fn together(found: &mut Vec<(Rect, bool)>) {
    let mut k = 0;
    while k < found.len() {
        let a = found[k].0;
        let hit = (k + 1..found.len()).find(|&j| {
            let b = found[j].0;
            let row = (a[0] - b[0]).abs() < 2.0 && (a[2] - b[2]).abs() < 2.0 || (a[1] - b[1]).abs() < 2.0 && (a[3] - b[3]).abs() < 2.0;
            area(cut(a, b)) > 0.15 * area(a).min(area(b)) || row && area(cut(grown(a, 0.8), b)) > 0.0
        });
        match hit {
            Some(j) => {
                // The bigger one is looked at again, with all that came before it.
                let o = found.swap_remove(j);
                found[k] = (join(a, o.0), found[k].1 && o.1);
                let grown = found.remove(k);
                found.insert(0, grown);
                k = 0;
            }
            None => k += 1,
        }
    }
}

/// The columns all rows share.
fn stops(rows: &[Vec<Seg>]) -> Option<Vec<[f32; 2]>> {
    let mut v: Vec<[f32; 2]> = rows.iter().filter(|r| r.len() > 1).flatten().map(|s| [s.b[0], s.b[2]]).collect();
    v.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut out: Vec<[f32; 2]> = Vec::new();
    for s in v {
        match out.last_mut() {
            Some(l) if s[0] < l[1] + 2.0 => l[1] = l[1].max(s[1]),
            _ => out.push(s),
        }
    }
    (2..=40).contains(&out.len()).then_some(out)
}

/// Columns of text next to each other, not cells.
fn prose(rows: &[Vec<Seg>], cols: &[[f32; 2]], body: f32) -> bool {
    let filled = cols.iter().filter(|c| {
        let v: Vec<f32> = rows.iter().flatten().filter(|s| s.b[0] >= c[0] - 1.0 && s.b[2] <= c[1] + 1.0).map(|s| s.b[2] - s.b[0]).collect();
        c[1] - c[0] > 12.0 * body && v.len() >= 4 && v.iter().filter(|w| **w > 0.8 * (c[1] - c[0])).count() * 2 > v.len()
    });
    let n = filled.count();
    n >= 2 || n == 1 && cols.len() == 2 && rows.len() > 12
}

/// A row between two lines that holds several rows of text, all next to each other.
fn split_row(row: Vec<TableCell>) -> Vec<Vec<TableCell>> {
    let n = row[0].lines.len();
    let used: Vec<&TableCell> = row.iter().filter(|c| !c.lines.is_empty()).collect();
    let level = || used.iter().all(|c| c.lines.len() == n && c.lines.iter().zip(&row[0].lines).all(|(a, b)| (a.base - b.base).abs() < 0.3 * a.size));
    let wrapped = || used.iter().flat_map(|c| c.lines.iter().map(move |l| l.x1 - l.x0 > 0.8 * c.width && c.width > 12.0 * l.size)).filter(|w| *w).count() * 4 > n;
    if n < 3 || used.len() < 2 || row.iter().any(|c| c.down > 1) || !level() || wrapped() {
        return vec![row];
    }
    (0..n).map(|k| row.iter().map(|c| TableCell { lines: c.lines.get(k).cloned().into_iter().collect(), ..*c }).collect()).collect()
}

/// Leaves out columns and rows with nothing in them, if no cell covers more than one.
fn tidy(mut rows: Vec<Vec<TableCell>>) -> Vec<Vec<TableCell>> {
    if rows.iter().flatten().any(|c| c.across != 1 || c.down != 1) {
        return rows;
    }
    rows.retain(|r| r.iter().any(|c| !c.lines.is_empty()));
    let n = rows.first().map_or(0, Vec::len);
    for k in (0..n).rev() {
        if rows.iter().all(|r| r.get(k).is_some_and(|c| c.lines.is_empty())) {
            rows.iter_mut().for_each(|r| drop(r.remove(k)));
        }
    }
    rows
}

/// "T H E  E N D" and "目 次" typed with spaces.
fn unspread(spans: &mut [Span]) {
    for s in spans {
        let parts: Vec<&str> = s.text.split(' ').filter(|p| !p.is_empty()).collect();
        if parts.iter().all(|p| p.chars().count() == 1) && (parts.len() >= 4 && parts.iter().all(|p| p.chars().all(char::is_uppercase)) || parts.len() > 1 && parts.iter().all(|p| p.chars().all(|c| kana(c) || kanji(c)))) {
            s.text = parts.concat();
        }
    }
}

pub fn rtl(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefe}')
}

/// Right to left: the letters were put in order from the left.
fn turn_round(spans: &mut [Span]) {
    let left = |c: char| c.is_ascii_alphanumeric() || c.is_numeric();
    spans.reverse();
    for s in spans {
        let chars: Vec<char> = s.text.chars().rev().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let mut j = i;
            while j < chars.len() && (left(chars[j]) || j > i && j + 1 < chars.len() && left(chars[j + 1]) && ".,:/- ".contains(chars[j])) {
                j += 1;
            }
            if j > i {
                out.extend(chars[i..j].iter().rev());
                i = j;
            } else {
                out.push(match chars[i] {
                    '(' => ')',
                    ')' => '(',
                    '[' => ']',
                    ']' => '[',
                    c => c,
                });
                i += 1;
            }
        }
        s.text = out;
    }
}

/// "Chapter 1 ........ 12" keeps its name only.
pub fn leader(line: &mut Line) {
    let text = line.text();
    let dot = |c: char| matches!(c, '.' | ' ' | '·' | '…' | '‥' | '・' | '_' | '．');
    let end = text.trim_end();
    let name = end.trim_end_matches(|c: char| c.is_ascii_digit() || "ivxlcIVXLC-–A".contains(c));
    let short = name.trim_end_matches(dot);
    let dots = name[short.len()..].chars().map(|c| if c == ' ' { 0 } else if c == '…' || c == '‥' { 2 } else { 1 }).sum::<usize>();
    if name.len() == end.len() || dots < 4 || short.is_empty() {
        return;
    }
    line.toc = true;
    let mut left = short.len();
    line.spans.retain_mut(|s| {
        s.text.truncate(left.min(s.text.len()));
        left -= s.text.len();
        !s.text.is_empty()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents() {
        let line = |t: &str| {
            let mut l = Line { spans: vec![Span { text: t.into(), ..Default::default() }], ..Default::default() };
            leader(&mut l);
            (l.text(), l.toc)
        };
        assert_eq!(line("Chapter 1 ........ 12"), ("Chapter 1".into(), true));
        assert_eq!(line("第一章……… 5"), ("第一章".into(), true));
        assert_eq!(line("And then... 12"), ("And then... 12".into(), false));
    }
}
