//! What a screen reader is told. Much of Shorui is painted, and painted things are only a picture to it: here they get
//! a name, a kind and a state. Without a reader none of this does anything, and nothing looks different with one.
//!
//! The words of a page are told too, but never while something is being cut out of it: see `DocView::cutting`.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use egui::accesskit::{Action, Live, Node, NodeId, Role, TextDirection};
use egui::{Context, CornerRadius, Event, FullOutput, Id, Key, RawInput, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, WidgetInfo};

use crate::theme::{self, ACCENT_BRIGHT};

/// What this picture of the window has told so far.
#[derive(Clone, Default)]
struct Said {
    /// The question that lies over everything else.
    cover: Option<Id>,
    /// The page being read, and its lines.
    page: Option<(Id, Vec<Line>)>,
}

/// The first button that gets the keyboard in a question, and what was asked.
#[derive(Clone, Copy, Default)]
struct Safe {
    about: Option<Id>,
    seen: u64,
    given: bool,
}

/// One line of a page: its letters, and where each begins and ends on the screen.
#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub text: Vec<char>,
    pub at: Vec<(f32, f32)>,
    pub area: Rect,
}

impl Line {
    /// The next letter, at its place on the page. What has none, such as a space between words, is where the last one ends.
    pub fn add(&mut self, c: char, b: [f32; 4], from: egui::Pos2, k: f32) {
        if b[2] > b[0] && b[3] > b[1] {
            let area = Rect::from_min_max(from + egui::vec2(b[0], b[1]) * k, from + egui::vec2(b[2], b[3]) * k);
            self.area = self.area.union(area);
            self.at.push((area.min.x, area.max.x));
        } else {
            let end = self.at.last().map_or(from.x, |a| a.1);
            self.at.push((end, end));
        }
        self.text.push(c);
    }
}

fn said<T>(ctx: &Context, with: impl FnOnce(&mut Said) -> T) -> T {
    ctx.data_mut(|d| with(d.get_temp_mut_or_default(Id::NULL)))
}

/// Is there a screen reader, or anything else that asks what is in the window?
pub fn listening(ui: &Ui) -> bool {
    ui.ctx().has_accesskit_node(ui.unique_id())
}

/// Shows where the keyboard is. A click with the mouse never puts it there.
pub fn ring(ui: &Ui, resp: &Response, area: Rect, radius: u8) {
    if resp.has_focus() {
        ui.painter().rect_stroke(area, CornerRadius::same(radius), Stroke::new(2.0, ACCENT_BRIGHT), StrokeKind::Inside);
    }
}

/// Words that are painted.
pub fn words(ui: &Ui, area: Rect, text: &str) {
    tell(ui, area, text, Role::Label, None);
}

/// Painted words over a part of the window.
pub fn heading(ui: &Ui, area: Rect, text: &str) {
    tell(ui, area, text, Role::Heading, None);
}

/// Painted words that are read out as soon as they are there: something went wrong.
pub fn alarm(ui: &Ui, area: Rect, text: &str) {
    tell(ui, area, text, Role::Label, Some(Live::Assertive));
}

fn tell(ui: &Ui, area: Rect, text: &str, role: Role, live: Option<Live>) {
    if text.trim().is_empty() || !listening(ui) {
        return;
    }
    let r = ui.interact(area, ui.unique_id().with(("told", area.min.x as i32, area.min.y as i32)), Sense::hover());
    r.widget_info(|| WidgetInfo::labeled(role, true, text));
    if let Some(live) = live {
        loud(&r, live);
    }
}

/// What this says is read out when it changes.
pub fn loud(r: &Response, live: Live) {
    r.ctx.accesskit_node_builder(r.id, |n| n.set_live(live));
}

/// Words that come up for a moment, or that say what just happened. `urgent`: whatever else is being read out.
pub fn notice(ctx: &Context, name: &str, area: Rect, text: &str, urgent: bool) {
    ctx.accesskit_node_builder(Id::unique(("notice", name)), |n| {
        n.set_role(Role::Status);
        n.set_label(text);
        n.set_live(if urgent { Live::Assertive } else { Live::Polite });
        n.set_bounds(bounds(area));
    });
}

fn bounds(r: Rect) -> egui::accesskit::Rect {
    let [x0, y0, x1, y1] = [r.min.x, r.min.y, r.max.x, r.max.y].map(f64::from);
    egui::accesskit::Rect { x0, y0, x1, y1 }
}

/// The heading of a question or a window of its own. Until that is gone there is nothing else for a reader, and
/// nothing else it can press.
pub fn title(ui: &mut Ui, text: &str) {
    is_heading(&ui.label(RichText::new(text).font(theme::title())), text);
}

/// A label that is a heading.
pub fn is_heading(r: &Response, text: &str) {
    // An egui label keeps its words as a value, a heading has them as its name.
    r.ctx.accesskit_node_builder(r.id, |n| {
        n.set_role(Role::Heading);
        n.set_label(text);
        n.clear_value();
    });
}

/// The question or window this is in, by its name.
pub fn cover(ui: &Ui, name: &str) {
    if listening(ui) {
        said(ui.ctx(), |s| s.cover = Some(ui.unique_id()));
        ui.ctx().accesskit_node_builder(ui.unique_id(), |n| {
            n.set_role(Role::Dialog);
            n.set_label(name);
            n.set_modal();
        });
    }
}

/// The button of a question that changes and loses nothing. It gets the keyboard first, once for each question, if there
/// is a screen reader or a key was pressed. With the mouse nothing has it, as ever. `about`: what is asked.
pub fn safe(r: &Response, about: impl Hash + std::fmt::Debug) {
    let ctx = &r.ctx;
    let (about, now) = (Id::unique(about), ctx.cumulative_frame_nr());
    let first = ctx.data_mut(|d| {
        let s: &mut Safe = d.get_temp_mut_or_default(Id::NULL);
        if s.about != Some(about) || now > s.seen + 1 {
            *s = Safe { about: Some(about), ..Safe::default() };
        }
        s.seen = now;
        !s.given && r.enabled()
    });
    let keys = ctx.data(|d| d.get_temp::<Keys>(Id::NULL)).is_some();
    if first && (keys || ctx.has_accesskit_node(r.id)) {
        r.request_focus();
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Safe>(Id::NULL).given = true);
    }
}

/// There since a key was pressed, gone when the mouse is used.
#[derive(Clone, Copy)]
struct Keys;

/// Whether the window is used with the keyboard or a reader, not with the mouse.
pub fn keyed(ctx: &Context, id: Id) -> bool {
    ctx.data(|d| d.get_temp::<Keys>(Id::NULL)).is_some() || ctx.has_accesskit_node(id)
}

/// Says that the rows in this part are a list with so many of them, not only those in sight.
pub fn list(ui: &Ui, name: &str, many: usize) {
    ui.ctx().accesskit_node_builder(ui.unique_id(), |n| {
        n.set_role(Role::ListBox);
        n.set_label(name);
        n.set_size_of_set(many);
    });
}

/// One row of it: its place, whether it's chosen, and a ring while the keyboard is on it. Keeps it in sight then.
pub fn row(ui: &Ui, r: &Response, at: usize, chosen: bool, name: &str) {
    r.widget_info(|| WidgetInfo::labeled(Role::ListBoxOption, true, name));
    ui.ctx().accesskit_node_builder(r.id, |n| {
        n.set_position_in_set(at);
        n.set_selected(chosen);
    });
    if r.gained_focus() {
        r.scroll_to_me(None);
    }
}

/// One of several parts to look at, of which one is open.
pub fn tab(ui: &Ui, r: &Response, open: bool, name: &str) {
    r.widget_info(|| WidgetInfo::labeled(Role::Tab, true, name));
    ui.ctx().accesskit_node_builder(r.id, |n| n.set_selected(open));
}

/// A button that is on or off, or one of several of which one is.
pub fn chosen(r: &Response, on: bool) {
    r.ctx.accesskit_node_builder(r.id, |n| n.set_toggled(on.into()));
}

/// The key for menus was pressed, or Shift+F10 as on keyboards without it.
pub fn menu_pressed(ctx: &Context) -> bool {
    let is = |e: &Event| matches!(e, Event::Key { key, pressed: true, modifiers, .. } if *key == Key::Menu || *key == Key::F10 && modifiers.shift_only());
    ctx.input(|i| i.events.iter().any(is))
}

/// The same, with the keyboard on this.
pub fn menu_key(r: &Response) -> bool {
    r.has_focus() && menu_pressed(&r.ctx)
}

/// Enter or Space on something the mouse clicks through to the page, or a press by a reader.
pub fn entered(r: &Response) -> bool {
    r.ctx.accesskit_node_builder(r.id, |n| n.add_action(Action::Click));
    r.has_focus() && r.ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space)) || r.ctx.input(|i| i.has_accesskit_action_request(r.id, Action::Click))
}

/// The words of the page being read. `id`: of what stands for the page in the window.
pub fn page(ctx: &Context, id: Id, lines: Vec<Line>) {
    if ctx.has_accesskit_node(id) {
        said(ctx, |s| s.page = Some((id, lines)));
    }
}

/// Between the window and the reader: what is covered is neither told nor pressed.
#[derive(Default)]
pub struct Voice {
    /// All that was told last. `None` before a reader came.
    told: Option<HashSet<NodeId>>,
}

impl egui::Plugin for Voice {
    fn debug_name(&self) -> &'static str {
        "voice"
    }

    /// egui itself would press a button behind a question, which no mouse can.
    fn input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        let told = self.told.as_ref();
        input.events.retain(|e| match e {
            Event::AccessKitActionRequest(r) => told.is_some_and(|t| t.contains(&r.target_node)),
            _ => true,
        });
        for e in &input.events {
            match e {
                Event::Key { pressed: true, .. } => {
                    ctx.data_mut(|d| d.insert_temp(Id::NULL, Keys));
                }
                Event::PointerButton { .. } | Event::PointerMoved(_) => ctx.data_mut(|d| d.remove::<Keys>(Id::NULL)),
                _ => {}
            }
        }
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        said(ui.ctx(), |s| *s = Said::default());
    }

    fn output_hook(&mut self, ctx: &Context, output: &mut FullOutput) {
        let Some(update) = &mut output.platform_output.accesskit_update else { return };
        let Some(root) = update.tree.as_ref().map(|t| t.root) else { return };
        let said = said(ctx, std::mem::take);
        let mut nodes: HashMap<NodeId, Node> = std::mem::take(&mut update.nodes).into_iter().collect();
        let page = said.page.map(|(id, lines)| (id.accesskit_id(), lines)).filter(|p| nodes.contains_key(&p.0));
        let page = page.map(|(id, lines)| {
            let runs = runs(id, &lines);
            if let Some(n) = nodes.get_mut(&id) {
                n.set_children(runs.iter().map(|r| r.0).collect::<Vec<_>>());
            }
            nodes.extend(runs);
            id
        });
        let cover = said.cover.map(|c| c.accesskit_id()).filter(|c| nodes.contains_key(c));
        if let Some(cover) = cover {
            // Its own menus, and what comes up for a moment, are beside it.
            let beside = |id: &NodeId| nodes.get(id).is_some_and(|n| n.live().is_some() || menu(&nodes, *id));
            let mut kids: Vec<NodeId> = nodes.get(&root).map_or(&[][..], Node::children).to_vec();
            kids.retain(|k| *k != cover && beside(k));
            kids.insert(0, cover);
            if let Some(n) = nodes.get_mut(&root) {
                n.set_children(kids);
            }
        }
        // Words that the mouse can mark take clicks for that. To a reader they are no buttons.
        for n in nodes.values_mut().filter(|n| matches!(n.role(), Role::Label | Role::Heading)) {
            n.remove_action(Action::Click);
        }
        let (mut todo, mut told) = (vec![root], HashSet::new());
        while let Some(id) = todo.pop() {
            if told.insert(id)
                && let Some(n) = nodes.get(&id)
            {
                todo.extend(n.children());
            }
        }
        update.nodes = nodes.into_iter().filter(|(id, _)| told.contains(id)).collect();
        // If no button has the keyboard, it scrolls the page.
        if !told.contains(&update.focus) || update.focus == root {
            update.focus = cover.or(page.filter(|p| told.contains(p))).unwrap_or(root);
        }
        self.told = Some(told);
    }
}

fn menu(nodes: &HashMap<NodeId, Node>, id: NodeId) -> bool {
    let Some(n) = nodes.get(&id) else { return false };
    n.role() == Role::Menu || n.role() == Role::GenericContainer && n.children().iter().any(|k| menu(nodes, *k))
}

/// The lines of a page as a reader wants them: with the place of each letter, so that it can go by line, word and letter.
fn runs(page: NodeId, lines: &[Line]) -> Vec<(NodeId, Node)> {
    // The starts of words are counted in a byte.
    const MOST: usize = 250;
    let mut all = Vec::new();
    for l in lines {
        let parts = l.text.len().div_ceil(MOST);
        for (k, (text, at)) in l.text.chunks(MOST).zip(l.at.chunks(MOST)).enumerate() {
            let mut n = Node::new(Role::TextRun);
            n.set_text_direction(TextDirection::LeftToRight);
            let (x0, x1) = (at[0].0, at[at.len() - 1].1.max(at[0].0));
            n.set_bounds(bounds(Rect::from_x_y_ranges(x0..=x1, l.area.y_range())));
            let mut value: String = text.iter().collect();
            let mut lengths: Vec<u8> = text.iter().map(|c| c.len_utf8() as u8).collect();
            let mut places: Vec<f32> = at.iter().map(|a| a.0 - x0).collect();
            let mut widths: Vec<f32> = at.iter().map(|a| (a.1 - a.0).max(0.0)).collect();
            if k + 1 == parts {
                value.push('\n');
                lengths.push(1);
                places.push(x1 - x0);
                widths.push(0.0);
            }
            let starts = (0..text.len()).filter(|i| text[*i].is_alphanumeric() && (*i == 0 && k == 0 || *i > 0 && !text[*i - 1].is_alphanumeric()));
            n.set_word_starts(starts.map(|i| i as u8).collect::<Vec<_>>());
            n.set_value(value);
            n.set_character_lengths(lengths);
            n.set_character_positions(places);
            n.set_character_widths(widths);
            all.push((Id::unique(("line", page.0, all.len())).accesskit_id(), n));
        }
    }
    all
}
