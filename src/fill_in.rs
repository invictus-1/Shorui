//! The fields of a PDF form on the page: where one can click, what is being typed, and the way to the next one.

use std::{collections::{HashMap, HashSet}, sync::Arc};

use egui::{Color32, CornerRadius, CursorIcon, EventFilter, FocusDirection, FontId, Id, Key, Modifiers, Order, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};

use crate::{
    menu,
    render::{
        Edit,
        forms::{Field, FieldKind, Value},
    },
    theme::{self, *},
    words::tr,
};

/// The fields of one document, as far as they are known.
#[derive(Default)]
pub struct Forms {
    pages: HashMap<u32, Arc<Vec<Field>>>,
    asked: HashSet<u32>,
    /// The file has a signature, and the question about it was answered with yes.
    pub signed: bool,
    pub agreed: bool,
    /// A form that can only be shown.
    pub other: bool,
    pub now: Option<Filling>,
    /// Looking for the next field from this page on, forwards or back.
    seek: Option<(u32, bool)>,
}

/// The field being filled in.
pub struct Filling {
    pub page: u32,
    pub field: Field,
    /// The epoch its place is for.
    pub seen: u64,
    text: String,
    chosen: Vec<usize>,
    /// The entry the arrow keys are on.
    at: usize,
    /// How often it was shown, up to two: only after that does egui leave it the keys it asks for.
    shown: u8,
}

/// What came of a look at the field.
pub enum Did {
    /// Done with it: what it says now is kept, or not.
    End(bool),
    /// Done, and on to the next one, or back.
    Next(bool),
    /// A tick or a radio button.
    Press,
}

impl Forms {
    /// True if this page has to be asked about.
    pub fn ask(&mut self, page: u32) -> bool {
        !self.pages.contains_key(&page) && self.asked.insert(page)
    }

    /// What the worker found on a page. Says which field comes next, if one was looked for there.
    pub fn found(&mut self, page: u32, pages: u32, fields: Arc<Vec<Field>>) -> Option<(u32, Field)> {
        self.asked.remove(&page);
        self.pages.insert(page, fields);
        if self.pages.len() > 200 {
            self.pages.retain(|p, _| p.abs_diff(page) < 50);
        }
        self.look(pages)
    }

    /// A page has changed, or all of them.
    pub fn forget(&mut self, page: Option<u32>) {
        self.asked.clear();
        match page {
            Some(p) => drop(self.pages.remove(&p)),
            None => self.pages.clear(),
        }
    }

    /// The field at this point that can be filled in.
    pub fn at(&self, page: u32, at: Vec2) -> Option<&Field> {
        let on = |f: &&Field| !f.read_only && at.x >= f.area[0] && at.x <= f.area[2] && at.y >= f.area[1] && at.y <= f.area[3];
        self.pages.get(&page)?.iter().rev().find(on)
    }

    /// Those of a page that can be filled in.
    pub fn open(&self, page: u32) -> impl Iterator<Item = &Field> {
        self.pages.get(&page).into_iter().flat_map(|f| f.iter()).filter(|f| !f.read_only)
    }

    pub fn field(&self, page: u32, index: i32) -> Option<&Field> {
        self.pages.get(&page)?.iter().find(|f| f.index == index)
    }

    pub fn begin(&mut self, page: u32, field: Field, seen: u64) {
        let at = field.chosen.first().copied().unwrap_or(0);
        self.now = Some(Filling { page, text: field.value.clone(), chosen: field.chosen.clone(), at, field, seen, shown: 0 });
    }

    /// What a tick or a radio button says until the page is read again.
    pub fn pressed(&mut self, page: u32, field: &Field, on: bool) {
        let Some(all) = self.pages.get_mut(&page) else { return };
        for f in Arc::make_mut(all) {
            if f.index == field.index {
                f.on = on;
            } else if on && f.kind == FieldKind::Radio && field.kind == FieldKind::Radio && f.name == field.name {
                f.on = false;
            }
        }
    }

    /// Something typed or chosen that isn't in the document yet.
    pub fn changed(&self) -> bool {
        self.now.as_ref().is_some_and(|n| n.value().is_some())
    }

    /// Lets go of the field. What it says now, if that is something else than before.
    pub fn end(&mut self) -> Option<(Edit, u64)> {
        let n = self.now.take()?;
        let value = n.value()?;
        // Until the page is read again, this is what it says.
        if let Some(f) = self.pages.get_mut(&n.page).and_then(|p| Arc::make_mut(p).iter_mut().find(|f| f.index == n.field.index)) {
            f.value = n.text.clone();
            f.chosen = n.chosen.clone();
        }
        Some((Edit::Fill { page: n.page, index: n.field.index, name: n.field.name, value }, n.seen))
    }

    /// Looks for the field after this one, or before it. None if it isn't known yet: `wanted` says which page to ask for.
    pub fn next(&mut self, page: u32, index: i32, on: bool, pages: u32) -> Option<(u32, Field)> {
        self.seek = None;
        if let Some(list) = self.pages.get(&page) {
            let at = list.iter().position(|f| f.index == index);
            let mut rest: Box<dyn Iterator<Item = &Field>> = match (at, on) {
                (Some(k), true) => Box::new(list[k + 1..].iter()),
                (Some(k), false) => Box::new(list[..k].iter().rev()),
                (None, _) => Box::new(std::iter::empty()),
            };
            if let Some(f) = rest.find(|f| !f.read_only) {
                return Some((page, f.clone()));
            }
        }
        let next = if on { page.checked_add(1).filter(|p| *p < pages) } else { page.checked_sub(1) };
        self.seek = next.map(|p| (p, on));
        self.look(pages)
    }

    /// Goes on looking as far as pages are known.
    fn look(&mut self, pages: u32) -> Option<(u32, Field)> {
        while let Some((page, on)) = self.seek {
            let list = self.pages.get(&page)?;
            let found = if on { list.iter().find(|f| !f.read_only) } else { list.iter().rev().find(|f| !f.read_only) };
            if let Some(f) = found.cloned() {
                self.seek = None;
                return Some((page, f));
            }
            self.seek = if on { Some(page + 1).filter(|p| *p < pages) } else { page.checked_sub(1) }.map(|p| (p, on));
        }
        None
    }

    /// The page that has to be read before the search can go on.
    pub fn wanted(&self) -> Option<u32> {
        self.seek.map(|s| s.0).filter(|p| !self.pages.contains_key(p))
    }

    pub fn stop_looking(&mut self) {
        self.seek = None;
    }
}

impl Filling {
    /// What it says now, if that is something else than before.
    fn value(&self) -> Option<Value> {
        match self.field.kind {
            FieldKind::Text => (self.text != self.field.value).then(|| Value::Text(self.text.clone())),
            FieldKind::Drop if self.chosen != self.field.chosen => Some(Value::Chosen(self.chosen.clone())),
            FieldKind::Drop => (self.field.free && self.text != self.field.value).then(|| Value::Text(self.text.clone())),
            FieldKind::List => (self.chosen != self.field.chosen).then(|| Value::Chosen(self.chosen.clone())),
            FieldKind::Tick | FieldKind::Radio => None,
        }
    }

    /// Shows the field at this place, `k` times its size, and takes what is typed.
    pub fn show(&mut self, ui: &mut Ui, area: Rect, clip: Rect, k: f32, night: bool) -> Option<Did> {
        let id = Id::unique(("form-field", self.page, self.field.index));
        let (first, new) = (self.shown == 0, self.shown < 2);
        self.shown = (self.shown + 1).min(2);
        let list = matches!(self.field.kind, FieldKind::Drop | FieldKind::List);
        let typed = self.field.kind == FieldKind::Text || self.field.free;
        let mut did = None;
        // Tab is ours: it goes to the next field, not to the next button of the window.
        let filter = EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
        let has = new || ui.memory(|m| m.has_focus(id));
        // Esc takes the keyboard away before anything is shown, so then it isn't asked who has it.
        if has || !menu::open(ui) {
            if has {
                // A key pressed right after the field got the keyboard must not carry it away to a button.
                ui.memory_mut(|m| m.move_focus(FocusDirection::None));
            }
            // In the order they were pressed: a slow picture can hold more than one.
            ui.input_mut(|i| {
                i.events.retain(|e| {
                    let egui::Event::Key { key, pressed: true, modifiers, .. } = e else { return true };
                    did.is_some() || !self.key(*key, *modifiers, list, &mut did)
                });
            });
        }
        let (paper, ink) = if night { (Color32::from_rgb(22, 22, 22), Color32::from_rgb(226, 226, 226)) } else { (PAGE, Color32::BLACK) };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt(id));
        child.set_clip_rect(clip.intersect(area.expand(3.0)));
        let resp = if typed {
            child.painter().rect_filled(area, 0, paper);
            let rows = if self.field.lines { 12.0 } else { (area.height() / k * 0.7).min(24.0) };
            let size = (if self.field.size > 0.0 { self.field.size } else { rows } * k).clamp(4.0, 400.0);
            let edit = if self.field.lines { egui::TextEdit::multiline(&mut self.text) } else { egui::TextEdit::singleline(&mut self.text).align(egui::Align2::LEFT_CENTER) };
            let edit = edit
                .id(id)
                .password(self.field.password)
                .char_limit(self.field.limit.unwrap_or(usize::MAX))
                .font(FontId::proportional(size))
                .text_color(ink)
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::symmetric(2, 0))
                .lock_focus(true)
                .min_size(area.size())
                .desired_width(area.width());
            let resp = egui::ScrollArea::vertical().id_salt(id.with("scroll")).max_height(area.height()).show(&mut child, |ui| ui.add(edit)).inner;
            menu::edit(&resp, &self.text, self.field.password);
            if resp.changed() && self.field.kind == FieldKind::Drop {
                // What is typed counts, unless it is one of the entries.
                self.chosen = self.field.options.iter().position(|o| *o == self.text).into_iter().collect();
            }
            resp
        } else {
            child.interact(area, id, Sense::click())
        };
        if typed {
            resp.ctx.accesskit_node_builder(resp.id, |n| {
                n.set_label(if self.field.name.trim().is_empty() { tr("Field to fill in") } else { &self.field.name });
            });
        } else {
            let mut now = self.field.clone();
            now.value = self.chosen.iter().filter_map(|k| self.field.options.get(*k)).cloned().collect::<Vec<_>>().join(", ");
            resp.widget_info(|| told(&now));
        }
        if first {
            resp.request_focus();
            if typed {
                // All of it is chosen, so typing begins anew.
                let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
                let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(self.text.chars().count()));
                state.cursor.set_char_range(Some(all));
                state.store(ui.ctx(), id);
            }
        }
        if !typed && resp.has_focus() {
            ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        }
        child.set_clip_rect(clip);
        child.painter().rect_stroke(area, 2, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
        if matches!(self.field.kind, FieldKind::Tick | FieldKind::Radio) && (resp.clicked() || resp.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space))) {
            did = did.or(Some(Did::Press));
        }
        let mut on_list = false;
        if list && did.is_none() {
            on_list = self.options(ui, area, clip, id, &mut did);
        }
        // The keyboard went elsewhere: that ends it, but not a click on its own list or menu.
        if did.is_none() && !first && !resp.has_focus() && !menu::open(ui) {
            if on_list { resp.request_focus() } else { did = Some(Did::End(true)) }
        }
        did
    }

    /// Takes a key that means something here. False if it is for the text.
    fn key(&mut self, key: Key, with: Modifiers, list: bool, did: &mut Option<Did>) -> bool {
        match key {
            Key::Tab if with.shift_only() => *did = Some(Did::Next(false)),
            _ if with.any() => return false,
            Key::Tab => *did = Some(Did::Next(true)),
            Key::Escape => *did = Some(Did::End(false)),
            Key::Enter if !self.field.lines => *did = Some(Did::End(true)),
            Key::ArrowUp | Key::ArrowDown if list && !self.field.options.is_empty() => {
                let last = self.field.options.len() - 1;
                self.at = match key {
                    Key::ArrowUp => self.at.saturating_sub(1),
                    _ if self.chosen.is_empty() && self.at == 0 => 0,
                    _ => (self.at + 1).min(last),
                };
                if !self.field.several {
                    self.choose(self.at);
                }
            }
            Key::Space if list && self.field.several && !self.field.options.is_empty() => self.choose(self.at),
            _ => return false,
        }
        true
    }

    fn choose(&mut self, k: usize) {
        self.at = k;
        if self.field.several {
            match self.chosen.iter().position(|c| *c == k) {
                Some(p) => drop(self.chosen.remove(p)),
                None => self.chosen.push(k),
            }
            self.chosen.sort_unstable();
        } else {
            self.chosen = vec![k];
            self.text = self.field.options.get(k).cloned().unwrap_or_default();
        }
    }

    /// The entries of a list under its field. True while the pointer is on them.
    fn options(&mut self, ui: &Ui, area: Rect, clip: Rect, id: Id, did: &mut Option<Did>) -> bool {
        let most: f32 = 260.0;
        let below = clip.max.y - area.max.y > most.min(self.field.options.len() as f32 * 26.0 + 16.0) || clip.max.y - area.max.y > area.min.y - clip.min.y;
        let (pivot, at) = if below { (egui::Align2::LEFT_TOP, area.left_bottom() + vec2(0.0, 3.0)) } else { (egui::Align2::LEFT_BOTTOM, area.left_top() - vec2(0.0, 3.0)) };
        let mut pick = None;
        let shown = egui::Area::new(id.with("list")).order(Order::Foreground).pivot(pivot).fixed_pos(at).show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_width(area.width().clamp(140.0, 420.0));
                egui::ScrollArea::vertical().max_height(most).show(ui, |ui| {
                    for (k, o) in self.field.options.iter().enumerate() {
                        let on = self.chosen.contains(&k);
                        let text = RichText::new(o).font(theme::body()).color(if on { INK } else { INK_MUTED });
                        let button = egui::Button::new(text).truncate().fill(if on { ACCENT_DEEP } else { Color32::TRANSPARENT }).corner_radius(CornerRadius::same(RADIUS_MD));
                        let button = button.stroke(if self.field.several && k == self.at { Stroke::new(1.0, ACCENT_BRIGHT) } else { Stroke::NONE });
                        if ui.add(button.min_size(vec2(ui.available_width(), 24.0))).clicked() {
                            pick = Some(k);
                        }
                    }
                });
            });
        });
        if let Some(k) = pick {
            self.choose(k);
            if !self.field.several {
                *did = Some(Did::End(true));
            }
        }
        shown.response.contains_pointer() || pick.is_some()
    }
}

/// A field for a screen reader: its name, its kind and what it says. Never what is in one for a password.
pub fn told(f: &Field) -> egui::WidgetInfo {
    use egui::{Role, WidgetInfo};
    let name = if f.name.trim().is_empty() { tr("Field to fill in") } else { &f.name };
    let role = match f.kind {
        FieldKind::Tick => return WidgetInfo::selected(Role::CheckBox, true, f.on, name),
        FieldKind::Radio => return WidgetInfo::selected(Role::RadioButton, true, f.on, name),
        FieldKind::Drop => Role::ComboBox,
        FieldKind::List => Role::ListBox,
        FieldKind::Text if f.password => Role::PasswordInput,
        FieldKind::Text if f.lines => Role::MultilineTextInput,
        FieldKind::Text => Role::TextInput,
    };
    let mut info = WidgetInfo::labeled(role, true, name);
    info.current_text_value = Some(if f.password { String::new() } else { f.value.clone() });
    info
}

/// Shows where a field is.
pub fn tint(painter: &egui::Painter, area: Rect) {
    painter.rect_filled(area, 2, ACCENT.gamma_multiply(0.12));
}

/// Shows that a field can be clicked.
pub fn hint(ui: &Ui, painter: &egui::Painter, area: Rect, kind: FieldKind) {
    painter.rect_stroke(area, 2, Stroke::new(1.0, ACCENT_BRIGHT), StrokeKind::Outside);
    ui.ctx().set_cursor_icon(if kind == FieldKind::Text { CursorIcon::Text } else { CursorIcon::PointingHand });
}
