//! Drawing and writing on the pages of the window: the bar with the tools, and what the mouse does with each of them.
//! What comes of it goes to the engine as a [`Change`], see render/marks.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use egui::{Color32, CornerRadius, CursorIcon, FontId, Id, Key, Modifiers, Painter, PointerButton, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use crate::{
    menu,
    render::marks::{Change, Item, Mark, PAD, Shape, Target, What, around},
    settings::HIGHLIGHTS,
    theme::{self, Icon, *},
    words::{fill, key, tr},
};

/// The colours of the pen, the same ones as on the bookshelf (ui/reader.js).
pub const PENS: [(&str, [u8; 3]); 4] = [(key("black"), [26, 24, 32]), (key("red"), [225, 29, 72]), (key("blue"), [37, 99, 235]), (key("green"), [22, 163, 74])];
const WIDTHS: [f32; 4] = [1.0, 2.0, 4.0, 8.0];
const SIZES: [f32; 6] = [8.0, 11.0, 14.0, 18.0, 24.0, 36.0];
/// How close the mouse has to come to something, in dots of the screen.
const NEAR: f32 = 7.0;
/// Shapes smaller than that, in points, weren't meant.
const LEAST: f32 = 3.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Select,
    Pen,
    Highlighter,
    Eraser,
    Shape(Shape),
    Text,
    Note,
}

impl Tool {
    /// The mouse does something else with it than choosing text.
    pub fn busy(self) -> bool {
        self != Tool::Highlighter
    }

    fn hint(self) -> &'static str {
        match self {
            Tool::Select => tr("Click a mark to move or change it. Double-click changes its text."),
            Tool::Pen => tr("Draw on the page."),
            Tool::Highlighter => tr("Drag over text to highlight it."),
            Tool::Eraser => tr("Drag over marks to take them away, whole strokes at a time."),
            Tool::Shape(Shape::Line | Shape::Arrow) => tr("Drag on the page. Shift keeps it straight."),
            Tool::Shape(_) => tr("Drag on the page. Shift keeps both sides the same."),
            Tool::Text => tr("Click on the page and type. A click beside it finishes."),
            Tool::Note => tr("Click where the note belongs."),
        }
    }
}

/// The colour, thickness and letter size chosen last. Kept in the settings.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Style {
    pub color: usize,
    pub width: f32,
    pub size: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self { color: 1, width: 2.0, size: 14.0 }
    }
}

impl Style {
    pub fn rgb(&self) -> [u8; 3] {
        PENS[self.color.min(PENS.len() - 1)].1
    }

    pub fn to_setting(self) -> String {
        format!("{}|{}|{}", self.color, self.width, self.size)
    }

    /// What isn't one of the choices stays as it usually is.
    pub fn from_setting(text: &str) -> Self {
        let (mut parts, usual) = (text.split('|'), Self::default());
        let mut next = || parts.next().unwrap_or("");
        let color = next().parse().ok().filter(|c| *c < PENS.len()).unwrap_or(usual.color);
        let mut one = |of: &[f32], usual| next().parse().ok().filter(|v| of.contains(v)).unwrap_or(usual);
        Self { color, width: one(&WIDTHS, usual.width), size: one(&SIZES, usual.size) }
    }
}

/// What a button or a key of the bar does.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Do {
    Tool(Tool),
    Color(usize),
    Width(f32),
    Size(f32),
    Highlight(usize),
    /// Select what is at this place of a page, from the menu.
    Change(u32, Vec2),
    Take(u32, Target),
    /// Takes away what is selected.
    Remove,
    Unselect,
    EndTyping,
    Done,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Grip {
    All,
    /// Left, top, right and bottom: those that move.
    Sides([bool; 4]),
    /// An end of a line. True: where it goes to.
    End(bool),
}

enum Drag {
    New { page: u32, tool: Tool, from: Vec2, to: Vec2, seen: u64 },
    Sweep { paths: Vec<(u32, Vec<[f32; 2]>)>, seen: u64 },
    Grab { grip: Grip, from: Vec2, to: Vec2, straight: bool },
}

struct Chosen {
    page: u32,
    item: Item,
}

/// A text that is being typed.
struct Typing {
    page: u32,
    seen: u64,
    /// What is written on the page: its place, look and width. None for a note.
    mark: Option<Mark>,
    /// Beside this the note is written, or this is covered meanwhile.
    rect: [f32; 4],
    text: String,
    /// The one that is changed, and how it was.
    of: Option<(Target, String, Option<Mark>)>,
    /// It had the keyboard.
    begun: bool,
}

/// What is drawn on, selected and typed in one document.
#[derive(Default)]
pub struct Drawing {
    items: HashMap<u32, Arc<Vec<Item>>>,
    asked: HashSet<u32>,
    chosen: Option<Chosen>,
    /// What is selected was changed by itself, so it stays selected when the change comes back.
    stays: bool,
    drag: Option<Drag>,
    typing: Option<Typing>,
}

/// Where the pages are, and what the mouse does.
pub struct Hand<'a> {
    pub resp: &'a Response,
    /// The pages in view and where they are.
    pub pages: &'a [(u32, Rect)],
    /// Dots of the screen to a point.
    pub k: f32,
    pub pointer: Option<Pos2>,
    /// The state of the pages these are.
    pub seen: u64,
    pub tool: Tool,
    pub style: Style,
    /// A change is on its way: what is on the page may be somewhere else in a moment.
    pub waiting: bool,
}

impl Hand<'_> {
    /// The page there, its size, and the place on it.
    fn on(&self, pos: Pos2) -> Option<(u32, Vec2, Vec2)> {
        let (page, r) = self.pages.iter().find(|p| p.1.contains(pos))?;
        Some((*page, r.size() / self.k, (pos - r.min) / self.k))
    }

    /// The nearest place on this page.
    fn within(&self, page: u32, pos: Pos2) -> Option<(Vec2, Vec2)> {
        let (_, r) = self.pages.iter().find(|p| p.0 == page)?;
        Some((r.size() / self.k, (pos.clamp(r.min, r.max) - r.min) / self.k))
    }
}

fn arr(v: Vec2) -> [f32; 2] {
    [v.x, v.y]
}

fn vec([x, y]: [f32; 2]) -> Vec2 {
    vec2(x, y)
}

/// From one end of a shape to the other, with Shift: a line goes straight up, across or halfway between, and a
/// rectangle has equal sides. It stays on the page.
fn kept(shape: Shape, from: Vec2, to: Vec2, page: Vec2) -> Vec2 {
    let d = to - from;
    let d = if matches!(shape, Shape::Line | Shape::Arrow) {
        let step = std::f32::consts::FRAC_PI_4;
        let to = Vec2::angled((d.y.atan2(d.x) / step).round() * step);
        let long = d.dot(to);
        // Not a hair's breadth off because of rounding.
        vec2(if to.x.abs() < 0.1 { 0.0 } else { to.x * long }, if to.y.abs() < 0.1 { 0.0 } else { to.y * long })
    } else {
        let side = d.x.abs().max(d.y.abs());
        vec2(side.copysign(d.x), side.copysign(d.y))
    };
    let room = |from: f32, d: f32, size: f32| if d > 0.0 { ((size - from) / d).min(1.0) } else if d < 0.0 { (from / -d).min(1.0) } else { 1.0 };
    from + d * room(from.x, d.x, page.x).min(room(from.y, d.y, page.y)).max(0.0)
}

fn shape_of(tool: Tool, from: Vec2, to: Vec2, style: &Style) -> Option<Mark> {
    let Tool::Shape(shape) = tool else { return None };
    Some(Mark::Shape { shape, from: arr(from), to: arr(to), color: style.rgb(), width: style.width })
}

/// The rectangle a mark is pulled by.
fn hull(item: &Item) -> [f32; 4] {
    let lines = item.mark.as_ref().map(Mark::lines).unwrap_or_default();
    around(lines.into_iter().flatten()).unwrap_or(item.rect)
}

/// Which part of the selected mark is there.
fn grip(item: &Item, at: Vec2, reach: f32) -> Option<Grip> {
    if let (Some(Mark::Shape { shape: Shape::Line | Shape::Arrow, from, to, .. }), true) = (&item.mark, item.own) {
        let (a, b) = ((at - vec(*from)).length(), (at - vec(*to)).length());
        if a.min(b) <= reach {
            return Some(Grip::End(b <= a));
        }
        return item.touched(&[arr(at)], reach).then_some(Grip::All);
    }
    let r = hull(item);
    if at.x < r[0] - reach || at.x > r[2] + reach || at.y < r[1] - reach || at.y > r[3] + reach {
        return None;
    }
    let near = |a: f32, b: f32, p: f32| {
        let (a, b) = ((p - a).abs(), (p - b).abs());
        (a < reach && a <= b, b < reach && b < a)
    };
    let ((l, right), (t, b)) = (near(r[0], r[2], at.x), near(r[1], r[3], at.y));
    let sides = match &item.mark {
        // The height of a text comes from its lines. One that lies on its side can only be moved.
        Some(Mark::Text { quarters: 0, .. }) if item.own => [l, false, right, false],
        Some(Mark::Pen { .. } | Mark::Shape { .. }) if item.own => [l, t, right, b],
        _ => [false; 4],
    };
    Some(if sides.contains(&true) { Grip::Sides(sides) } else { Grip::All }).filter(|g| *g != Grip::All || item.moves)
}

/// The selected mark as it would be if it was let go now: how far it moved, and what it is made of then.
fn pulled(item: &Item, grip: Grip, from: Vec2, to: Vec2, page: Vec2, straight: bool) -> (Vec2, Option<Mark>) {
    let by = to - from;
    let r = hull(item);
    match (grip, &item.mark) {
        (Grip::End(end), Some(Mark::Shape { shape, from: a, to: b, color, width })) => {
            let (mut a, mut b) = (*a, *b);
            let (still, moving) = if end { (vec(a), &mut b) } else { (vec(b), &mut a) };
            let to = (vec(*moving) + by).clamp(Vec2::ZERO, page);
            *moving = arr(if straight { kept(*shape, still, to, page) } else { to });
            (Vec2::ZERO, Some(Mark::Shape { shape: *shape, from: a, to: b, color: *color, width: *width }))
        }
        (Grip::Sides(sides), Some(mark)) => {
            let side = |k: usize| if sides[k] { (r[k] + arr(by)[k % 2]).clamp(0.0, arr(page)[k % 2]) } else { r[k] };
            let mut n = [side(0), side(1), side(2), side(3)];
            if let Mark::Text { at, size, text, color, quarters, .. } = mark {
                let least = size + 2.0 * PAD;
                let left = if sides[0] { n[0].min(r[2] - least) } else { r[0] };
                let wide = (n[2].max(left + least) - left - 2.0 * PAD).max(*size);
                return (Vec2::ZERO, Some(Mark::Text { at: [left, at[1]], wide, size: *size, text: text.clone(), color: *color, quarters: *quarters }));
            }
            // A corner, with Shift: both sides the same.
            if let (true, Mark::Shape { shape, .. }, 2) = (straight, mark, sides.iter().filter(|s| **s).count()) {
                let still = vec2(if sides[0] { r[2] } else { r[0] }, if sides[1] { r[3] } else { r[1] });
                let to = kept(*shape, still, vec2(if sides[0] { n[0] } else { n[2] }, if sides[1] { n[1] } else { n[3] }), page);
                n = [still.x, still.y, to.x, to.y];
            }
            let along = |p: f32, a: f32, b: f32, na: f32, nb: f32| if b - a > 0.01 { na + (p - a) / (b - a) * (nb - na) } else { p };
            // Nothing is pulled so thin that it can't be taken hold of again.
            if (n[2] - n[0]).abs() < 1.0 && r[2] - r[0] > 1.0 || (n[3] - n[1]).abs() < 1.0 && r[3] - r[1] > 1.0 {
                return (Vec2::ZERO, Some(mark.clone()));
            }
            (Vec2::ZERO, Some(mark.put(|p| [along(p[0], r[0], r[2], n[0], n[2]), along(p[1], r[1], r[3], n[1], n[3])])))
        }
        _ => {
            // Not off the page.
            let by = vec2(by.x.min(page.x - r[2]).max(-r[0].max(0.0)), by.y.min(page.y - r[3]).max(-r[1].max(0.0)));
            (by, item.mark.as_ref().map(|m| m.put(|p| [p[0] + by.x, p[1] + by.y])))
        }
    }
}

type Changes = Vec<(Change, u64)>;

impl Drawing {
    /// The pages of these in view whose marks aren't known yet.
    pub fn unknown(&mut self, pages: &[(u32, Rect)]) -> Vec<u32> {
        let Self { items, asked, .. } = self;
        pages.iter().map(|p| p.0).filter(|p| !items.contains_key(p) && asked.insert(*p)).collect()
    }

    pub fn arrived(&mut self, page: u32, items: Arc<Vec<Item>>) {
        self.asked.remove(&page);
        if let Some(c) = self.chosen.as_mut().filter(|c| c.page == page) {
            match items.iter().find(|i| i.index == c.item.index && i.what == c.item.what) {
                Some(i) => c.item = i.clone(),
                None => self.chosen = None,
            }
        }
        // A long file isn't kept whole.
        if self.items.len() > 200 {
            self.items.clear();
        }
        self.items.insert(page, items);
    }

    /// These pages have changed.
    pub fn changed(&mut self, pages: &[u32]) {
        self.asked.clear();
        self.items.retain(|p, _| !pages.contains(p));
        if !self.stays {
            self.chosen = None;
            self.drag.take_if(|d| matches!(d, Drag::Grab { .. }));
        }
    }

    /// Every change that was sent is answered.
    pub fn settled(&mut self) {
        self.stays = false;
    }

    /// The pages are others now.
    pub fn forget(&mut self) {
        *self = Self { typing: self.typing.take(), ..Self::default() };
    }

    /// The topmost mark at this place.
    pub fn at(&self, page: u32, at: Vec2, reach: f32) -> Option<&Item> {
        self.items.get(&page)?.iter().rev().find(|i| i.touched(&[arr(at)], reach))
    }

    /// Something was typed that isn't on the page yet.
    pub fn typed(&self) -> bool {
        self.typing.as_ref().is_some_and(|t| match &t.of {
            Some((_, was, mark)) => t.text.trim_end() != was.trim_end() || t.mark != *mark,
            None => !t.text.trim().is_empty(),
        })
    }

    pub fn typing(&self) -> bool {
        self.typing.is_some()
    }

    /// Ends the typing. What was typed goes on the page.
    pub fn finish(&mut self) -> Option<(Change, u64)> {
        let new = self.typed();
        let t = self.typing.take().filter(|_| new)?;
        let (page, text) = (t.page, t.text.trim_end().to_string());
        let change = match (t.of, t.mark) {
            (Some((target, ..)), _) if text.trim().is_empty() => Change::Remove { page, target },
            (Some((target, ..)), None) => Change::Rewrite { page, target, text },
            (of, Some(mut mark)) => {
                if let Mark::Text { text: words, .. } = &mut mark {
                    *words = text;
                }
                match of {
                    Some((target, ..)) => Change::Set { page, target, mark },
                    None => Change::Add { page, mark },
                }
            }
            (None, None) => return None,
        };
        self.stays = !matches!(change, Change::Remove { .. });
        Some((change, t.seen))
    }

    /// Nothing is selected or half drawn any more.
    pub fn let_go(&mut self) {
        self.chosen = None;
        self.drag = None;
    }

    fn retype(&mut self, page: u32, item: &Item, seen: u64) {
        let text = match &item.mark {
            Some(Mark::Text { text, .. }) => text.clone(),
            _ if item.what == What::Note => item.text.clone(),
            _ => return,
        };
        let mark = item.mark.clone().filter(|_| item.what == What::Text);
        self.typing = Some(Typing { page, seen, mark: mark.clone(), rect: item.rect, text: text.clone(), of: Some((item.target(), text, mark)), begun: false });
    }

    /// Does what a button of the bar says to what is selected or typed.
    pub fn act(&mut self, what: Do, seen: u64) -> Option<(Change, u64)> {
        let restyle = |m: &mut Mark| match (what, m) {
            (Do::Color(c), m) => *m.color() = PENS[c].1,
            (Do::Width(w), Mark::Pen { width, .. } | Mark::Shape { width, .. }) => *width = w,
            (Do::Size(s), Mark::Text { size, .. }) => *size = s,
            _ => {}
        };
        match what {
            Do::Color(_) | Do::Width(_) | Do::Size(_) => {
                if let Some(t) = &mut self.typing {
                    t.mark.iter_mut().for_each(restyle);
                    return None;
                }
                let c = self.chosen.as_mut().filter(|c| c.item.own)?;
                let mut mark = c.item.mark.clone()?;
                restyle(&mut mark);
                if c.item.mark.as_ref() == Some(&mark) {
                    return None;
                }
                c.item.mark = Some(mark.clone());
                self.stays = true;
                Some((Change::Set { page: c.page, target: c.item.target(), mark }, seen))
            }
            Do::Take(page, target) => {
                self.let_go();
                Some((Change::Remove { page, target }, seen))
            }
            Do::Remove => {
                let c = self.chosen.take()?;
                Some((Change::Remove { page: c.page, target: c.item.target() }, seen))
            }
            Do::Change(page, at) => {
                let item = self.at(page, at, 2.0).cloned()?;
                self.chosen = Some(Chosen { page, item });
                None
            }
            Do::Unselect | Do::Tool(_) | Do::Done => {
                self.let_go();
                None
            }
            Do::EndTyping | Do::Highlight(_) => None,
        }
    }

    /// What the mouse does with the chosen tool. Gives the changes that come of it, and where a note was asked for.
    pub fn mouse(&mut self, ui: &Ui, h: &Hand) -> (Changes, Option<(u32, Vec2)>) {
        let mut out = Vec::new();
        let (shift, origin) = ui.input(|i| (i.modifiers.shift, i.pointer.press_origin()));
        let reach = NEAR / h.k;
        let wiped = reach.max(1.0);
        if self.typing() && (h.resp.clicked() || h.resp.drag_started_by(PointerButton::Primary)) {
            out.extend(self.finish());
            // That click only finishes. What is typed next is somewhere else.
            return (out, None);
        }
        let here = h.pointer.and_then(|p| h.on(p));
        if let (true, Some((page, size, at))) = (h.resp.clicked(), here) {
            match h.tool {
                Tool::Select => {
                    let again = self.chosen.as_ref().filter(|c| c.page == page && grip(&c.item, at, reach).is_some());
                    let item = self.at(page, at, reach).or(again.map(|c| &c.item)).cloned();
                    if let Some(item) = item.as_ref().filter(|_| h.resp.double_clicked() && !h.waiting) {
                        self.retype(page, item, h.seen);
                    }
                    self.chosen = item.map(|item| Chosen { page, item });
                }
                Tool::Eraser => out.push((Change::Erase { sweep: vec![(page, vec![arr(at)])], reach: wiped }, h.seen)),
                Tool::Text => self.write(page, at, size.x - at.x, h),
                Tool::Note => return (out, Some((page, at))),
                _ => {}
            }
        }
        if h.resp.drag_started_by(PointerButton::Primary)
            && let Some((page, _, at)) = origin.or(h.pointer).and_then(|p| h.on(p))
        {
            self.drag = match h.tool {
                Tool::Select if h.waiting => None,
                Tool::Select => {
                    let held = self.chosen.as_ref().filter(|c| c.page == page).and_then(|c| grip(&c.item, at, reach));
                    let held = held.or_else(|| {
                        let item = self.at(page, at, reach).cloned();
                        let moves = item.as_ref().is_some_and(|i| i.moves);
                        self.chosen = item.map(|item| Chosen { page, item });
                        moves.then_some(Grip::All)
                    });
                    held.map(|grip| Drag::Grab { grip, from: at, to: at, straight: false })
                }
                Tool::Eraser => Some(Drag::Sweep { paths: vec![(page, vec![arr(at)])], seen: h.seen }),
                Tool::Shape(_) | Tool::Text => Some(Drag::New { page, tool: h.tool, from: at, to: at, seen: h.seen }),
                _ => None,
            };
        }
        if let (true, Some(pos)) = (h.resp.dragged_by(PointerButton::Primary) || h.resp.drag_stopped(), h.pointer) {
            match &mut self.drag {
                Some(Drag::New { page, tool, from, to, .. }) => {
                    if let Some((size, at)) = h.within(*page, pos) {
                        *to = match tool {
                            Tool::Shape(shape) if shift => kept(*shape, *from, at, size),
                            _ => at,
                        };
                    }
                }
                Some(Drag::Sweep { paths, .. }) => match h.on(pos) {
                    Some((page, _, at)) => match paths.last_mut().filter(|p| p.0 == page && !p.1.is_empty()) {
                        Some((_, path)) if path.last().is_some_and(|l| (vec(*l) - at).length() > 0.5) => path.push(arr(at)),
                        Some(_) => {}
                        None => paths.push((page, vec![arr(at)])),
                    },
                    // Off the pages. Coming back begins another path: nothing on the way between is touched.
                    None if paths.last().is_some_and(|p| !p.1.is_empty()) => paths.push((u32::MAX, Vec::new())),
                    None => {}
                },
                Some(Drag::Grab { to, straight, .. }) => {
                    if let Some((_, at)) = self.chosen.as_ref().and_then(|c| h.within(c.page, pos)) {
                        (*to, *straight) = (at, shift);
                    }
                }
                None => {}
            }
        }
        if h.resp.drag_stopped() {
            match self.drag.take() {
                Some(Drag::New { page, tool: Tool::Text, from, to, .. }) => {
                    let (left, wide) = (from.x.min(to.x), (from.x - to.x).abs());
                    let size = h.within(page, Pos2::ZERO).map_or(0.0, |p| p.0.x);
                    // Hardly pulled at all: as long a line as there is room for.
                    self.write(page, vec2(left, from.y.min(to.y)), if wide > 2.0 * h.style.size { wide } else { size - left }, h);
                }
                Some(Drag::New { page, tool, from, to, seen }) if (to - from).length() >= LEAST => {
                    out.extend(shape_of(tool, from, to, &h.style).map(|mark| (Change::Add { page, mark }, seen)));
                }
                Some(Drag::Sweep { mut paths, seen }) => {
                    paths.retain(|p| !p.1.is_empty());
                    // Only if there is something on the way, as far as is known.
                    let known = |p: &(u32, Vec<_>)| self.items.get(&p.0).is_none_or(|i| i.iter().any(|i| i.touched(&p.1, wiped)));
                    if paths.iter().any(known) {
                        out.push((Change::Erase { sweep: paths, reach: wiped }, seen));
                    }
                }
                Some(Drag::Grab { grip, from, to, straight }) => {
                    if let Some(c) = &mut self.chosen
                        && let Some((size, _)) = h.within(c.page, Pos2::ZERO)
                    {
                        let (by, mark) = pulled(&c.item, grip, from, to, size, straight);
                        let (page, target) = (c.page, c.item.target());
                        let change = match mark {
                            Some(mark) if c.item.own => (Some(&mark) != c.item.mark.as_ref()).then_some(Change::Set { page, target, mark }),
                            _ => (by != Vec2::ZERO).then_some(Change::Move { page, target, by: arr(by) }),
                        };
                        if let Some(change) = change {
                            self.stays = true;
                            out.push((change, h.seen));
                        }
                    }
                }
                _ => {}
            }
        }
        (out, None)
    }

    /// Begins a new text there.
    fn write(&mut self, page: u32, at: Vec2, wide: f32, h: &Hand) {
        let size = h.style.size;
        // The click is where the letters go, in the middle of their height.
        let at = [at.x, (at.y - size * 0.65 - PAD).max(0.0)];
        let mark = Mark::Text { at, wide: (wide - 2.0 * PAD).max(size), text: String::new(), size, color: h.style.rgb(), quarters: 0 };
        self.let_go();
        self.typing = Some(Typing { page, seen: h.seen, mark: Some(mark), rect: [at[0], at[1], at[0], at[1]], text: String::new(), of: None, begun: false });
    }

    pub fn cursor(&self, h: &Hand) -> CursorIcon {
        let Some((page, _, at)) = h.pointer.and_then(|p| h.on(p)) else { return CursorIcon::Default };
        let reach = NEAR / h.k;
        let held = match &self.drag {
            Some(Drag::Grab { grip, .. }) => Some(*grip),
            _ => self.chosen.as_ref().filter(|c| c.page == page).and_then(|c| grip(&c.item, at, reach)),
        };
        match (h.tool, held) {
            (Tool::Text, _) => CursorIcon::Text,
            (Tool::Select, Some(Grip::End(_))) => CursorIcon::Crosshair,
            (Tool::Select, Some(Grip::Sides(s))) => match s {
                [true, true, ..] | [_, _, true, true] => CursorIcon::ResizeNwSe,
                [true, _, _, true] | [_, true, true, _] => CursorIcon::ResizeNeSw,
                [l, _, r, _] => if l || r { CursorIcon::ResizeHorizontal } else { CursorIcon::ResizeVertical },
            },
            (Tool::Select, Some(Grip::All)) => CursorIcon::Move,
            (Tool::Select, None) => if self.at(page, at, reach).is_some() { CursorIcon::PointingHand } else { CursorIcon::Default },
            _ => CursorIcon::Crosshair,
        }
    }

    /// Draws what isn't on the pages yet, and what is selected.
    pub fn paint(&self, p: &Painter, h: &Hand, night: bool) {
        let place = |page: u32| h.pages.iter().find(|v| v.0 == page).map(|v| v.1);
        let line = |r: Rect, l: &[[f32; 2]], width: f32, color: Color32| {
            p.line(l.iter().map(|a| r.min + vec(*a) * h.k).collect(), Stroke::new((width * h.k).max(1.0), color));
        };
        let mark = |r: Rect, m: &Mark| match m {
            Mark::Pen { lines, color, width } => lines.iter().for_each(|l| line(r, l, *width, shown(*color, night))),
            Mark::Shape { color, width, .. } => m.lines().iter().for_each(|l| line(r, l, *width, shown(*color, night))),
            Mark::Text { .. } => {}
        };
        let frame = |r: Rect, [a, b, c, d]: [f32; 4]| Rect::from_min_max(r.min + vec2(a, b) * h.k, r.min + vec2(c, d) * h.k);
        match &self.drag {
            Some(Drag::New { page, tool, from, to, .. }) => {
                if let Some(r) = place(*page) {
                    match shape_of(*tool, *from, *to, &h.style) {
                        Some(m) => mark(r, &m),
                        None => { p.rect_stroke(Rect::from_two_pos(r.min + *from * h.k, r.min + *to * h.k), 0, Stroke::new(1.0, ACCENT), StrokeKind::Middle); }
                    }
                }
            }
            Some(Drag::Sweep { paths, .. }) => {
                // What will be gone.
                for (page, r) in h.pages {
                    let Some(items) = self.items.get(page) else { continue };
                    for i in items.iter().filter(|i| paths.iter().any(|p| p.0 == *page && i.touched(&p.1, (NEAR / h.k).max(1.0)))) {
                        p.rect(frame(*r, i.rect).expand(2.0), 2, DANGER.gamma_multiply(0.15), Stroke::new(1.5, DANGER), StrokeKind::Outside);
                    }
                }
            }
            _ => {}
        }
        if let (Tool::Eraser, Some(pos)) = (h.tool, h.pointer.filter(|p| h.resp.hovered() && h.on(*p).is_some())) {
            p.circle_stroke(pos, NEAR, Stroke::new(1.5, ACCENT));
        }
        if h.tool != Tool::Select || self.typing() {
            return;
        }
        let held = matches!(self.drag, Some(Drag::Grab { .. }));
        if let Some((page, _, at)) = h.pointer.filter(|_| h.resp.hovered() && !held).and_then(|p| h.on(p))
            && let (Some(i), Some(r)) = (self.at(page, at, NEAR / h.k), place(page))
        {
            p.rect_stroke(frame(r, i.rect), 2, Stroke::new(1.0, ACCENT_BRIGHT), StrokeKind::Outside);
        }
        let Some((c, r)) = self.chosen.as_ref().and_then(|c| Some((c, place(c.page)?))) else { return };
        let mut item = c.item.clone();
        if let Some(Drag::Grab { grip, from, to, straight }) = &self.drag {
            let (by, made) = pulled(&c.item, *grip, *from, *to, r.size() / h.k, *straight);
            if let Some(m) = made {
                mark(r, &m);
                if let Mark::Text { at, wide, .. } = &m {
                    item.rect = if *grip == Grip::All { item.rect } else { [at[0], item.rect[1], at[0] + wide + 2.0 * PAD, item.rect[3]] };
                }
                item.mark = Some(m);
            }
            item.rect = [item.rect[0] + by.x, item.rect[1] + by.y, item.rect[2] + by.x, item.rect[3] + by.y];
        }
        let knob = |at: Pos2| { p.rect(Rect::from_center_size(at, Vec2::splat(8.0)), 2, ON_ACCENT, Stroke::new(1.5, ACCENT), StrokeKind::Middle); };
        if let (Some(Mark::Shape { shape: Shape::Line | Shape::Arrow, from, to, .. }), true) = (&item.mark, item.own) {
            [from, to].into_iter().for_each(|e| knob(r.min + vec(*e) * h.k));
            return;
        }
        let f = frame(r, hull(&item));
        p.rect_stroke(f, 0, Stroke::new(1.5, ACCENT), StrokeKind::Middle);
        let some: &[(f32, f32)] = match &item.mark {
            Some(Mark::Text { quarters: 0, .. }) if item.own => &[(0.0, 0.5), (1.0, 0.5)],
            Some(Mark::Pen { .. } | Mark::Shape { .. }) if item.own => &[(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (0.0, 0.5), (1.0, 0.5), (0.0, 1.0), (0.5, 1.0), (1.0, 1.0)],
            _ => &[],
        };
        some.iter().for_each(|(x, y)| knob(f.min + f.size() * vec2(*x, *y)));
    }

    /// The field for what is being typed, on the page where it will be. `front`: nothing else asks for the keyboard.
    /// True once it is finished.
    pub fn field(&mut self, ui: &mut Ui, pages: &[(u32, Rect)], k: f32, night: bool, paper: Color32, front: bool) -> bool {
        let Some(t) = &mut self.typing else { return false };
        // Scrolled away: it waits, and has the keyboard no longer.
        let Some((_, r)) = pages.iter().find(|p| p.0 == t.page) else { return false };
        let id = Id::unique("on-the-page");
        let away = t.begun && ui.memory(|m| m.focused()).is_some_and(|f| f != id);
        if away && front && !menu::open(ui) {
            return true;
        }
        let place = |x: f32, y: f32| r.min + vec2(x, y) * k;
        let clip = ui.clip_rect();
        let field = |ui: &mut Ui, at: Rect, field: egui::TextEdit| {
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(at));
            ui.set_clip_rect(clip);
            ui.add(field)
        };
        let resp = match &t.mark {
            Some(Mark::Text { at, wide, size, color, .. }) => {
                if t.of.is_some() {
                    // The old one is still on the page.
                    let old = Rect::from_min_max(place(t.rect[0], t.rect[1]), place(t.rect[2], t.rect[3]));
                    ui.painter().rect_filled(old, 0, paper);
                }
                let min = place(at[0] + PAD, at[1] + PAD);
                let all = Rect::from_min_size(min, vec2(wide * k, (clip.max.y - min.y).max(2.0 * size * k)));
                let edit = egui::TextEdit::multiline(&mut t.text)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .font(FontId::proportional((size * k).clamp(2.0, 300.0)))
                    .text_color(shown(*color, night))
                    .desired_rows(1)
                    .desired_width(wide * k);
                let resp = field(ui, all, edit);
                ui.painter().rect_stroke(resp.rect.expand(3.0), 2, Stroke::new(1.0, ACCENT), StrokeKind::Outside);
                resp
            }
            _ => {
                let min = place(t.rect[2], t.rect[1]) + vec2(SPACE_2, 0.0);
                let min = pos2(min.x.min(clip.max.x - 280.0).max(clip.min.x), min.y.min(clip.max.y - 110.0).max(clip.min.y));
                let all = Rect::from_min_size(min, vec2(260.0, (clip.max.y - min.y).max(90.0)));
                let edit = egui::TextEdit::multiline(&mut t.text).id(id).font(theme::body()).desired_rows(4).desired_width(260.0);
                field(ui, all, edit)
            }
        };
        menu::edit(&resp, &t.text, false);
        if front && !menu::open(ui) {
            resp.request_focus();
            t.begun = true;
        }
        false
    }
}

/// A colour as it is seen on the page: with night reading, light and dark change places.
pub fn shown(rgb: [u8; 3], night: bool) -> Color32 {
    let mut px = [rgb[0], rgb[1], rgb[2], 255];
    if night {
        crate::render::to_night(&mut px);
    }
    Color32::from_rgb(px[0], px[1], px[2])
}

/// The keys while the bar is open. `typing`: the keyboard belongs to a text field. `text`: some text is selected.
/// `finding`: the Find bar is open, and Esc closes that first.
pub fn keys(ctx: &egui::Context, d: &Drawing, tool: Option<Tool>, typing: bool, text: bool, finding: bool) -> Vec<Do> {
    let mut out = Vec::new();
    if egui::Popup::is_any_open(ctx) {
        return out;
    }
    let esc = |i: &mut egui::InputState| i.consume_key(Modifiers::NONE, Key::Escape);
    if d.typing() {
        if ctx.input_mut(esc) {
            out.push(Do::EndTyping);
        }
        return out;
    }
    let Some(tool) = tool.filter(|_| !typing) else { return out };
    ctx.input_mut(|i| {
        if d.chosen.is_some() {
            if i.consume_key(Modifiers::NONE, Key::Delete) {
                out.push(Do::Remove);
            }
            if esc(i) {
                out.push(Do::Unselect);
            }
        }
        for (key, to) in TOOLS.iter().filter_map(|t| Some((t.key?.1, t.tool))) {
            // P closes the bar again, and H marks the text that is selected.
            if to != tool && !(to == Tool::Highlighter && text) && i.consume_key(Modifiers::NONE, key) {
                out.push(Do::Tool(to));
            }
        }
        if !finding && !text && esc(i) {
            out.push(Do::Done);
        }
    });
    out
}

struct Entry {
    tool: Tool,
    icon: Icon,
    name: &'static str,
    key: Option<(&'static str, Key)>,
}

/// The tools as the bar shows them.
const TOOLS: [Entry; 10] = [
    Entry { tool: Tool::Select, icon: Icon::Pointer, name: key("Select, move and change marks"), key: Some(("V", Key::V)) },
    Entry { tool: Tool::Pen, icon: Icon::Pen, name: key("Pen"), key: Some(("P", Key::P)) },
    Entry { tool: Tool::Highlighter, icon: Icon::Highlighter, name: key("Highlight text"), key: Some(("H", Key::H)) },
    Entry { tool: Tool::Eraser, icon: Icon::Eraser, name: key("Take marks away"), key: Some(("E", Key::E)) },
    Entry { tool: Tool::Shape(Shape::Line), icon: Icon::Line, name: key("Line||shape"), key: Some(("L", Key::L)) },
    Entry { tool: Tool::Shape(Shape::Arrow), icon: Icon::Arrow, name: key("Arrow||shape"), key: Some(("A", Key::A)) },
    Entry { tool: Tool::Shape(Shape::Rectangle), icon: Icon::Rectangle, name: key("Rectangle"), key: Some(("R", Key::R)) },
    Entry { tool: Tool::Shape(Shape::Ellipse), icon: Icon::Ellipse, name: key("Ellipse"), key: Some(("O", Key::O)) },
    Entry { tool: Tool::Text, icon: Icon::Text, name: key("Write on the page"), key: Some(("T", Key::T)) },
    Entry { tool: Tool::Note, icon: Icon::Note, name: key("Add note"), key: None },
];

/// The bar above the page.
pub fn bar(ui: &mut Ui, d: &Drawing, tool: Tool, style: Style, highlight: usize) -> Vec<Do> {
    let mut out = Vec::new();
    ui.add_space(SPACE_1);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(SPACE_1, SPACE_1);
        let gap = |ui: &mut Ui| {
            let (r, _) = ui.allocate_exact_size(vec2(SPACE_3, 32.0), Sense::hover());
            ui.painter().vline(r.center().x, r.y_range().shrink(6.0), Stroke::new(1.0, LINE));
        };
        for t in &TOOLS {
            let tip = t.key.map_or_else(|| tr(t.name).to_string(), |k| format!("{}  {}", tr(t.name), k.0));
            if theme::toggle_button(ui, t.icon, &tip, t.tool == tool).clicked() {
                out.push(Do::Tool(t.tool));
            }
        }
        // What is typed or selected says what there is to choose, or else the tool.
        let mark = d.typing.as_ref().map(|t| t.mark.as_ref()).unwrap_or_else(|| d.chosen.as_ref().filter(|c| c.item.own).and_then(|c| c.item.mark.as_ref()));
        let (color, width, size) = match mark {
            Some(Mark::Text { color, size, .. }) => (Some(*color), None, Some(*size)),
            Some(Mark::Pen { color, width, .. } | Mark::Shape { color, width, .. }) => (Some(*color), Some(*width), None),
            None => match tool {
                Tool::Pen | Tool::Shape(_) => (Some(style.rgb()), Some(style.width), None),
                Tool::Text => (Some(style.rgb()), None, Some(style.size)),
                _ => (None, None, None),
            },
        };
        if tool == Tool::Highlighter {
            gap(ui);
            for (i, (name, rgb)) in HIGHLIGHTS.iter().enumerate() {
                if swatch(ui, *rgb, tr(name), i == highlight).clicked() {
                    out.push(Do::Highlight(i));
                }
            }
        }
        if let Some(now) = color {
            gap(ui);
            for (i, (name, rgb)) in PENS.iter().enumerate() {
                if swatch(ui, *rgb, tr(name), now == *rgb).clicked() {
                    out.push(Do::Color(i));
                }
            }
        }
        if let Some(now) = width {
            gap(ui);
            for w in WIDTHS {
                let (r, resp) = choice(ui, now == w, &fill("{n} pt", &[("n", &w)]));
                ui.painter().hline(r.x_range().shrink(6.0), r.center().y, Stroke::new(w, INK));
                if resp.clicked() {
                    out.push(Do::Width(w));
                }
            }
        }
        if let Some(now) = size {
            gap(ui);
            for s in SIZES {
                let (r, resp) = choice(ui, now == s, &fill("{n} pt", &[("n", &s)]));
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, s, theme::label(), INK);
                if resp.clicked() {
                    out.push(Do::Size(s));
                }
            }
        }
        gap(ui);
        if d.chosen.is_some() && !d.typing() && theme::icon_button(ui, Icon::Trash, &format!("{}  {}", tr("Remove"), crate::words::keys("Del")), true, false).clicked() {
            out.push(Do::Remove);
        }
        if theme::icon_button(ui, Icon::Close, &format!("{}  Esc", tr("Done")), true, false).clicked() {
            out.push(Do::Done);
        }
    });
    ui.add(egui::Label::new(RichText::new(tool.hint()).font(theme::caption()).color(INK_MUTED)).wrap());
    ui.add_space(SPACE_1);
    out
}

fn choice(ui: &mut Ui, on: bool, tip: &str) -> (Rect, Response) {
    let (r, resp) = ui.allocate_exact_size(vec2(28.0, 32.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, tip));
    if on || resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(RADIUS_MD), if on { ACCENT_DEEP } else { BG_300 });
    }
    crate::voice::ring(ui, &resp, r, RADIUS_MD);
    (r, resp.on_hover_text(tip))
}

fn swatch(ui: &mut Ui, [r, g, b]: [u8; 3], name: &str, on: bool) -> Response {
    let (at, resp) = ui.allocate_exact_size(vec2(26.0, 32.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    let p = ui.painter();
    // The black one is seen on the dark bar by its edge.
    p.circle(at.center(), 7.0, Color32::from_rgb(r, g, b), Stroke::new(1.0, LINE_STRONG));
    if on || resp.hovered() {
        p.circle_stroke(at.center(), 10.5, Stroke::new(1.5, if on { ACCENT_BRIGHT } else { INK_MUTED }));
    }
    crate::voice::ring(ui, &resp, at, RADIUS_MD);
    resp.on_hover_text(name)
}
