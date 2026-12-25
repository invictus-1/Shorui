//! Marking what is to be redacted, and the bar above the page meanwhile.

use egui::{Color32, CornerRadius, CursorIcon, Painter, Rect, RichText, Stroke, StrokeKind, Ui, Vec2, vec2};

use crate::{
    theme::{self, *},
    words::{self, tr},
};

/// The least a mark is wide and high, in points: a click is none.
const LEAST: f32 = 3.0;

#[derive(Default)]
pub struct Redacting {
    /// Page and place, in points from the top-left corner.
    pub marks: Vec<(u32, [f32; 4])>,
    /// Text is marked by its lines, otherwise a frame is drawn.
    pub text: bool,
    /// Who made the file is to stay in it.
    pub keep_maker: bool,
    /// The frame being drawn: page, and where it was begun and is now.
    drag: Option<(u32, Vec2, Vec2)>,
}

fn frame(a: Vec2, b: Vec2) -> [f32; 4] {
    [a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y)]
}

impl Redacting {
    /// The pages are others now: no mark is where it was.
    pub fn forget(&mut self) {
        self.marks.clear();
        self.drag = None;
    }

    /// Marks lines of text. A little less than their full height, or the lines above and below would lose letters too.
    pub fn lines(&mut self, page: u32, lines: &[[f32; 4]]) {
        for r in lines {
            let (x, y) = if r[2] - r[0] >= r[3] - r[1] { (0.0, 0.08 * (r[3] - r[1])) } else { (0.08 * (r[2] - r[0]), 0.0) };
            self.marks.push((page, [r[0] + x, r[1] + y, r[2] - x, r[3] - y]));
        }
    }

    pub fn grab(&mut self, page: u32, at: Vec2) {
        self.drag = Some((page, at, at));
    }

    /// `size`: of the page, which a mark doesn't leave.
    pub fn pull(&mut self, page: u32, at: Vec2, size: Vec2) {
        if let Some(d) = self.drag.as_mut().filter(|d| d.0 == page) {
            d.2 = at.clamp(Vec2::ZERO, size);
        }
    }

    pub fn page(&self) -> Option<u32> {
        self.drag.map(|d| d.0)
    }

    pub fn drop(&mut self) {
        if let Some((page, a, b)) = self.drag.take() {
            let f = frame(a, b);
            if f[2] - f[0] >= LEAST && f[3] - f[1] >= LEAST {
                self.marks.push((page, f));
            }
        }
    }

    /// Takes the mark at this point away again.
    pub fn remove(&mut self, page: u32, at: Vec2) {
        if let Some(k) = self.at(page, at) {
            self.marks.remove(k);
        }
    }

    pub fn at(&self, page: u32, at: Vec2) -> Option<usize> {
        self.marks.iter().rposition(|(p, r)| *p == page && at.x >= r[0] && at.x <= r[2] && at.y >= r[1] && at.y <= r[3])
    }

    pub fn cursor(&self, page: u32, at: Vec2) -> CursorIcon {
        if self.drag.is_none() && self.at(page, at).is_some() { CursorIcon::PointingHand } else if self.text { CursorIcon::Text } else { CursorIcon::Crosshair }
    }

    /// Draws the marks of a page that is at `area` and `k` times its size. What is under them can still be read.
    pub fn paint(&self, p: &Painter, page: u32, area: Rect, k: f32) {
        let drag = self.drag.map(|(p, a, b)| (p, frame(a, b)));
        for (_, r) in self.marks.iter().chain(&drag).filter(|m| m.0 == page) {
            let r = Rect::from_min_max(area.min + vec2(r[0], r[1]) * k, area.min + vec2(r[2], r[3]) * k);
            p.rect_filled(r, 0, Color32::from_black_alpha(110));
            p.rect_stroke(r, 0, Stroke::new(1.5, DANGER), StrokeKind::Outside);
        }
    }
}

pub enum Choice {
    Redact,
    Clear,
    Cancel,
}

pub fn bar(ui: &mut Ui, r: &mut Redacting) -> Option<Choice> {
    let mut choice = None;
    ui.add_space(SPACE_1);
    let hint = if r.text { tr("Drag over the text that has to go.") } else { tr("Drag a frame over what has to go.") };
    let text = words::sentences(&[hint, tr("A click on a mark takes it away again. Nothing is removed before you choose Redact.")]);
    ui.label(RichText::new(text).font(theme::body()).color(INK_MUTED));
    ui.horizontal_wrapped(|ui| {
        for (on, name) in [(false, tr("Areas||what is marked")), (true, tr("Text||what is marked"))] {
            let chosen = r.text == on;
            let text = RichText::new(name).font(theme::label()).color(if chosen { INK } else { INK_MUTED });
            let button = egui::Button::new(text).corner_radius(CornerRadius::same(RADIUS_MD)).fill(if chosen { ACCENT_DEEP } else { Color32::TRANSPARENT });
            let resp = ui.add(button.stroke(Stroke::NONE));
            crate::voice::chosen(&resp, chosen);
            if resp.clicked() {
                r.text = on;
            }
        }
        ui.add_space(SPACE_4);
        let go = egui::Button::new(RichText::new(tr("Redact||button")).font(theme::label()).color(ON_ACCENT)).fill(ACCENT);
        if ui.add_enabled(!r.marks.is_empty(), go).clicked() {
            choice = Some(Choice::Redact);
        }
        let plain = |text: &str| egui::Button::new(RichText::new(text).font(theme::label()));
        if ui.add_enabled(!r.marks.is_empty(), plain(tr("Remove all marks"))).clicked() {
            choice = Some(Choice::Clear);
        }
        if ui.add(plain(tr("Cancel"))).clicked() {
            choice = Some(Choice::Cancel);
        }
    });
    ui.add_space(SPACE_2);
    choice
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_drawn_and_taken_away() {
        let size = vec2(400.0, 600.0);
        let mut r = Redacting::default();
        r.grab(0, vec2(300.0, 200.0));
        r.pull(0, vec2(100.0, 900.0), size);
        r.drop();
        assert_eq!(r.marks, [(0, [100.0, 200.0, 300.0, 600.0])]);
        // A click makes none, and on one it is gone. On another page it isn't meant.
        r.grab(0, vec2(10.0, 10.0));
        r.drop();
        r.remove(1, vec2(150.0, 300.0));
        assert_eq!(r.marks.len(), 1);
        r.remove(0, vec2(150.0, 300.0));
        assert!(r.marks.is_empty());
        r.lines(2, &[[10.0, 100.0, 90.0, 120.0], [10.0, 200.0, 20.0, 300.0]]);
        assert_eq!(r.marks, [(2, [10.0, 101.6, 90.0, 118.4]), (2, [10.8, 200.0, 19.2, 300.0])]);
    }
}
