//! The right-click menus: one look for all of them.

use egui::{
    Align2, Color32, CornerRadius, Popup, PopupCloseBehavior, Rect, SetOpenCommand, Response, Sense, Stroke, Ui, Vec2, ViewportCommand,
    containers::menu::{MenuState, SubMenu},
    pos2,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
    vec2,
};

use crate::{
    theme::{self, *},
    voice,
    words::{self, Lang, tr},
};

const ROW: f32 = 28.0;
/// Room left of the text, for the ticks in menus that have some.
const PAD: f32 = 10.0;
const TICKS: f32 = 30.0;
const HOVER: Color32 = Color32::from_rgb(0x34, 0x2e, 0x4a);

/// The first row of a menu that a key has opened gets the keyboard.
#[derive(Clone, Copy)]
struct First;

/// Shows a menu when `resp` is right-clicked, at the pointer. Another right-click moves it there. The key for menus
/// opens it too, where the keyboard is.
pub fn show(resp: &Response, width: f32, ticks: bool, add: impl FnOnce(&mut Menu)) {
    show_by(resp, voice::menu_key(resp), width, ticks, add);
}

pub fn show_by(resp: &Response, key: bool, width: f32, ticks: bool, add: impl FnOnce(&mut Menu)) {
    let again = resp.secondary_clicked() || key;
    let close = if again { PopupCloseBehavior::IgnoreClicks } else { PopupCloseBehavior::CloseOnClickOutside };
    let mut popup = Popup::context_menu(resp).close_behavior(close);
    let kept = popup.get_id().with("by key");
    if key {
        let at = if resp.rect.height() > 200.0 { resp.rect.center() } else { resp.rect.left_bottom() };
        resp.ctx.data_mut(|d| {
            d.insert_temp(kept, at);
            d.insert_temp(egui::Id::NULL, First);
        });
        popup = popup.open_memory(SetOpenCommand::Bool(true));
    } else if again {
        resp.ctx.data_mut(|d| d.remove::<egui::Pos2>(kept));
    }
    if let Some(at) = resp.ctx.data(|d| d.get_temp(kept)) {
        popup = popup.at_position(at);
    }
    if again {
        MenuState::from_id(&resp.ctx, popup.get_id(), |s| s.open_item = None);
    }
    popup.show(|ui| fill(ui, width, ticks, add));
}

/// The rows of one menu. In a window too low for it, it scrolls.
fn fill(ui: &mut Ui, width: f32, ticks: bool, add: impl FnOnce(&mut Menu)) {
    let room = ui.ctx().content_rect().height() - 2.0 * SPACE_4;
    // The widths were chosen for English. In another language a menu gets the room its words need, up to a limit
    // for names of files. That is known after its first pass, which nobody sees then.
    let kept = ui.scope_id().with(("wide", words::lang().tag()));
    let width = ui.data(|d| d.get_temp(kept)).unwrap_or(width);
    ui.set_width(width);
    ui.set_max_height(room);
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let mut need = 0.0;
    egui::ScrollArea::vertical().max_height(room).show(ui, |ui| add(&mut Menu { ui, width, ticks, need: &mut need }));
    if words::lang() != Lang::En && need > width && ui.data(|d| d.get_temp::<f32>(kept)).is_none() {
        ui.data_mut(|d| d.insert_temp(kept, need.min(width * 1.7).ceil()));
        ui.ctx().request_discard("a menu needs more room for its words");
    }
}

pub struct Menu<'a> {
    ui: &'a mut Ui,
    width: f32,
    ticks: bool,
    /// How wide the longest row would like to be.
    need: &'a mut f32,
}

impl Menu<'_> {
    fn row(&mut self, text: &str, key: &str, enabled: bool, color: Color32) -> (Rect, Response) {
        self.row_with(text, key, enabled, color, 0.0)
    }

    /// `more`: room for something at the end.
    fn row_with(&mut self, text: &str, key: &str, enabled: bool, color: Color32, more: f32) -> (Rect, Response) {
        let sense = if enabled { Sense::click() } else { Sense::hover() };
        let (rect, resp) = self.ui.allocate_exact_size(vec2(self.width, ROW), sense);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, enabled, text));
        if !key.is_empty() {
            self.ui.ctx().accesskit_node_builder(resp.id, |n| n.set_keyboard_shortcut(words::keys(key)));
        }
        if enabled && self.ui.data(|d| d.get_temp::<First>(egui::Id::NULL)).is_some() {
            self.ui.data_mut(|d| d.remove::<First>(egui::Id::NULL));
            resp.request_focus();
        }
        let open = MenuState::from_ui(self.ui, |s, _| s.open_item == Some(SubMenu::id_from_widget_id(resp.id)));
        let p = self.ui.painter();
        if enabled && (resp.hovered() || resp.has_focus() || open) {
            p.rect_filled(rect, CornerRadius::same(RADIUS_MD), HOVER);
        }
        let fade = |c: Color32| if enabled { c } else { c.gamma_multiply(0.45) };
        let left = rect.min.x + if self.ticks { TICKS } else { PAD };
        let key = p.text(rect.right_center() - vec2(PAD, 0.0), Align2::RIGHT_CENTER, words::keys(key), theme::caption(), fade(INK_MUTED));
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), theme::body(), fade(color));
        let whole = p.layout_job(job.clone()).size().x;
        *self.need = self.need.max(left - rect.min.x + whole + SPACE_2 + key.width() + PAD + more + 1.0);
        job.wrap = egui::text::TextWrapping::truncate_at_width(key.min.x - left - SPACE_2);
        let text = p.layout_job(job);
        p.galley(pos2(left, rect.center().y - text.size().y / 2.0), text, color);
        (rect, resp)
    }

    fn picked(&self, resp: &Response) -> bool {
        if resp.clicked() {
            self.ui.close();
        }
        resp.clicked()
    }

    /// An entry with its shortcut. True when it is chosen.
    pub fn item(&mut self, text: &str, key: &str) -> bool {
        self.item_if(true, text, key)
    }

    /// One that can't always be chosen.
    pub fn item_if(&mut self, enabled: bool, text: &str, key: &str) -> bool {
        let (_, resp) = self.row(text, key, enabled, INK);
        self.picked(&resp)
    }

    /// One that takes something away.
    pub fn danger_if(&mut self, enabled: bool, text: &str, key: &str) -> bool {
        let (_, resp) = self.row(text, key, enabled, DANGER);
        self.picked(&resp)
    }

    /// Something that is on or off.
    pub fn tick(&mut self, on: bool, text: &str, key: &str) -> bool {
        let (rect, resp) = self.row(text, key, true, INK);
        self.ui.ctx().accesskit_node_builder(resp.id, |n| {
            n.set_role(egui::Role::MenuItemCheckBox);
            n.set_toggled(on.into());
        });
        if on {
            let c = pos2(rect.min.x + TICKS / 2.0 + 1.0, rect.center().y);
            let points = vec![c + vec2(-4.5, 0.0), c + vec2(-1.5, 3.5), c + vec2(4.5, -3.5)];
            self.ui.painter().line(points, Stroke::new(1.5, ACCENT_BRIGHT));
        }
        self.picked(&resp)
    }

    /// An entry with colours to choose from at its end. The entry itself means colour `usual`.
    pub fn colours(&mut self, text: &str, key: &str, colours: &[(&'static str, [u8; 3])], usual: usize) -> Option<usize> {
        let (rect, resp) = self.row_with(text, key, true, INK, SPACE_6 + 22.0 * colours.len() as f32);
        let mut chosen = self.picked(&resp).then_some(usual);
        let right = rect.max.x - PAD - SPACE_6;
        for (i, (name, [r, g, b])) in colours.iter().enumerate() {
            let x = right - 22.0 * (colours.len() - i) as f32;
            let spot = Rect::from_min_size(pos2(x, rect.min.y), vec2(22.0, ROW));
            let one = self.ui.interact(spot, resp.id.with(i), Sense::click());
            one.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, true, format!("{text}: {}", tr(name))));
            let p = self.ui.painter();
            p.circle_filled(spot.center(), 6.0, Color32::from_rgb(*r, *g, *b));
            if one.hovered() || one.has_focus() {
                p.circle_stroke(spot.center(), 9.0, Stroke::new(1.5, INK));
            } else if i == usual {
                p.circle_stroke(spot.center(), 9.0, Stroke::new(1.5, ACCENT_BRIGHT));
            }
            if self.picked(&one) {
                chosen = Some(i);
            }
        }
        chosen
    }

    pub fn line(&mut self) {
        let (rect, _) = self.ui.allocate_exact_size(vec2(self.width, 9.0), Sense::hover());
        self.ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, LINE_STRONG.gamma_multiply(0.6)));
    }

    /// A menu that opens beside this one.
    pub fn sub(&mut self, text: &str, width: f32, ticks: bool, add: impl FnOnce(&mut Menu)) {
        let (rect, resp) = self.row_with(text, "", true, INK, 10.0);
        let c = pos2(rect.max.x - PAD - 2.0, rect.center().y);
        let points = vec![c + vec2(-2.0, -4.0), c + vec2(2.0, 0.0), c + vec2(-2.0, 4.0)];
        self.ui.painter().line(points, Stroke::new(1.5, INK_MUTED));
        SubMenu::new().show(self.ui, &resp, |ui| fill(ui, width, ticks, add));
    }
}

/// Cut, Copy, Paste and Select all for a text field. `secret`: what is in it stays in it.
pub fn edit(field: &Response, text: &str, secret: bool) {
    let ctx = &field.ctx;
    let mut state = TextEditState::load(ctx, field.id).unwrap_or_default();
    // The field takes the right button for the left one and drops the selection, and drops it again
    // when the menu is clicked. It gets it back both times.
    let kept = field.id.with("selection");
    let held = ctx.data(|d| d.get_temp::<Option<CCursorRange>>(kept)).flatten();
    let right = ctx.input(|i| i.pointer.secondary_down() || i.pointer.button_released(egui::PointerButton::Secondary));
    if Popup::is_id_open(ctx, Popup::default_response_id(field)) || right && held.is_some_and(|r| !r.is_empty()) {
        state.cursor.set_char_range(held);
        state.clone().store(ctx, field.id);
    } else {
        ctx.data_mut(|d| d.insert_temp(kept, state.cursor.char_range()));
    }
    let some = state.cursor.char_range().is_some_and(|r| !r.is_empty());
    let run = |command: ViewportCommand| {
        field.request_focus();
        ctx.send_viewport_cmd(command);
    };
    show(field, 170.0, false, |m| {
        if m.item_if(some && !secret, tr("Cut"), "Ctrl+X") {
            run(ViewportCommand::RequestCut);
        }
        if m.item_if(some && !secret, tr("Copy"), "Ctrl+C") {
            run(ViewportCommand::RequestCopy);
        }
        if m.item(tr("Paste"), "Ctrl+V") {
            run(ViewportCommand::RequestPaste);
        }
        m.line();
        if m.item_if(!text.is_empty(), tr("Select all"), "Ctrl+A") {
            let all = CCursorRange::two(CCursor::default(), CCursor::new(text.chars().count()));
            state.cursor.set_char_range(Some(all));
            state.store(ctx, field.id);
            field.request_focus();
        }
    });
}

/// Whether a menu is open anywhere.
pub fn open(ui: &Ui) -> bool {
    Popup::is_any_open(ui.ctx())
}

/// Selected text as something to look for: on one line, without the hyphens put in at line
/// ends. None if there is nothing in it, or too much.
pub fn wording(chars: &[char]) -> Option<String> {
    let mut out = String::new();
    let mut joined = false;
    for &c in chars {
        match c {
            // What pdfium gives for a hyphen that only splits a word.
            '\u{fffe}' | '\u{ffff}' | '\u{2}' | '\u{ad}' => joined = true,
            c if c.is_whitespace() => {
                if !joined && !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c => {
                joined = false;
                out.push(c);
            }
        }
    }
    let out = out.trim_end();
    (!out.is_empty() && out.chars().count() <= 120).then(|| out.to_string())
}

/// Only ordinary web and mail links are opened.
pub fn opens(link: &str) -> bool {
    let lower = link.to_lowercase();
    ["https://", "http://", "mailto:"].iter().any(|k| lower.starts_with(k))
}

/// What "Copy" puts on the clipboard for a link: the address, for mail without what comes around it.
pub fn address(link: &str) -> &str {
    match link.get(..7) {
        Some(k) if k.eq_ignore_ascii_case("mailto:") => link[7..].split('?').next().unwrap_or(""),
        _ => link,
    }
}

/// The tabs to close for "Close others" and "Close tabs to the right".
pub fn others(tabs: usize, keep: usize, right: bool) -> Vec<usize> {
    (if right { keep + 1 } else { 0 }..tabs).filter(|i| *i != keep).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A menu is as wide as its words need, from the first time it shows.
    #[test]
    fn a_menu_has_room_for_longer_words() {
        for (l, wide) in [(Lang::En, 170.0), (Lang::Long, 200.0)] {
            words::set(l);
            let ctx = egui::Context::default();
            theme::apply(&ctx);
            let mut used = Rect::NOTHING;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.scope(|ui| {
                    fill(ui, 170.0, true, |m| {
                        m.item(tr("Paste"), "Ctrl+Shift+V");
                        m.item(tr("Show page thumbnails"), "Ctrl+B");
                    });
                    used = ui.min_rect();
                });
            });
            out.textures_delta.clear();
            assert!((l == Lang::En && used.width() == wide) || (l == Lang::Long && used.width() > wide && used.width() <= 289.0), "{l:?} {used:?}");
        }
    }

    #[test]
    fn selection_becomes_a_search() {
        let of = |s: &str| wording(&s.chars().collect::<Vec<_>>());
        assert_eq!(of("  two\r\nlines  here \r\n").as_deref(), Some("two lines here"));
        assert_eq!(of("hy\u{fffe}\r\nphen ated").as_deref(), Some("hyphen ated"));
        assert_eq!(of("\u{66f8}\u{985e}").as_deref(), Some("\u{66f8}\u{985e}"));
        assert_eq!(of(" \r\n"), None);
        assert_eq!(of(&"a".repeat(121)), None);
    }

    #[test]
    fn links() {
        assert!(opens("HTTPS://example.org") && opens("mailto:a@example.org"));
        assert!(!opens("file:///C:/x.exe") && !opens("javascript:1") && !opens("calc.exe"));
        assert_eq!(address("MailTo:a@example.org?subject=Hi"), "a@example.org");
        assert_eq!(address("https://example.org/?a=1"), "https://example.org/?a=1");
        assert_eq!(address("\u{66f8}\u{985e}\u{66f8}"), "\u{66f8}\u{985e}\u{66f8}");
    }

    #[test]
    fn tabs_to_close() {
        assert_eq!(others(4, 1, false), [0, 2, 3]);
        assert_eq!(others(4, 1, true), [2, 3]);
        assert!(others(1, 0, false).is_empty() && others(3, 2, true).is_empty());
    }
}
