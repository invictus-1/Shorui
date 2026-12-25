//! Cropping pages: the frame on the page, how it is moved, and the choice above it.

use egui::{Color32, CornerRadius, CursorIcon, Painter, Rect, RichText, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};

use crate::{
    render::LEAST,
    theme::{self, *},
    words::{self, count, fill, key, tr},
};

/// Which pages are meant.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Scope {
    This,
    Chosen,
    All,
}

/// Left, top, right and bottom of a frame: the ones a drag moves. All four: the frame as it is.
type Sides = [bool; 4];

pub struct Crop {
    pub scope: Scope,
    /// The page it is on, and its sides in page points from the top-left corner.
    pub frame: Option<(u32, [f32; 4])>,
    drag: Option<Drag>,
}

struct Drag {
    sides: Sides,
    from: Vec2,
    start: [f32; 4],
    /// The frame before, for when the new one is too small.
    before: Option<(u32, [f32; 4])>,
}

impl Crop {
    pub fn new(scope: Scope) -> Self {
        Self { scope, frame: None, drag: None }
    }

    /// The pages are others now, or lie another way.
    pub fn forget(&mut self) {
        self.frame = None;
        self.drag = None;
    }

    /// The sides of the frame at this point. None where a new one would begin.
    pub fn sides(&self, page: u32, at: Vec2, reach: f32) -> Option<Sides> {
        let (_, [l, t, r, b]) = self.frame.filter(|f| f.0 == page)?;
        if at.x < l - reach || at.x > r + reach || at.y < t - reach || at.y > b + reach {
            return None;
        }
        // Of two that are close, the closer one.
        let near = |a: f32, b: f32, p: f32| {
            let (a, b) = ((p - a).abs(), (p - b).abs());
            (a < reach && a <= b, b < reach && b < a)
        };
        let ((l, r), (t, b)) = (near(l, r, at.x), near(t, b, at.y));
        Some(if l || t || r || b { [l, t, r, b] } else { [true; 4] })
    }

    pub fn grab(&mut self, page: u32, at: Vec2, reach: f32) {
        let before = self.frame;
        let sides = self.sides(page, at, reach);
        if sides.is_none() {
            self.frame = Some((page, [at.x, at.y, at.x, at.y]));
        }
        let Some((_, start)) = self.frame else { return };
        self.drag = Some(Drag { sides: sides.unwrap_or([false, false, true, true]), from: at, start, before });
    }

    /// Moves what was grabbed, on a page of this size.
    pub fn drag(&mut self, at: Vec2, size: Vec2) {
        let (Some(d), Some((_, frame))) = (&self.drag, &mut self.frame) else { return };
        let (mut by, f) = (at - d.from, d.start);
        if d.sides == [true; 4] {
            by = vec2(by.x.min(size.x - f[2]).max(-f[0]), by.y.min(size.y - f[3]).max(-f[1]));
        }
        let side = |k: usize| if d.sides[k] { (f[k] + by[k % 2]).min(size[k % 2]).max(0.0) } else { f[k] };
        *frame = [side(0).min(side(2)), side(1).min(side(3)), side(0).max(side(2)), side(1).max(side(3))];
    }

    /// Lets go. A frame too small to crop to is none.
    pub fn drop(&mut self) {
        if let Some(d) = self.drag.take()
            && self.frame.is_some_and(|(_, [l, t, r, b])| r - l < LEAST || b - t < LEAST)
        {
            self.frame = d.before;
        }
    }

    pub fn cursor(&self, page: u32, at: Vec2, reach: f32) -> CursorIcon {
        match self.drag.as_ref().map(|d| d.sides).or_else(|| self.sides(page, at, reach)) {
            None => CursorIcon::Crosshair,
            Some([true, true, true, true]) => CursorIcon::Move,
            Some([true, true, ..] | [_, _, true, true]) => CursorIcon::ResizeNwSe,
            Some([true, _, _, true] | [_, true, true, _]) => CursorIcon::ResizeNeSw,
            Some([l, _, r, _]) => if l || r { CursorIcon::ResizeHorizontal } else { CursorIcon::ResizeVertical },
        }
    }

    /// Draws the frame on its page, which is at `page` and `k` times its size. What is outside is dimmed.
    pub fn paint(&self, p: &Painter, page: Rect, k: f32) {
        let Some((_, [l, t, r, b])) = self.frame else { return };
        let f = Rect::from_min_max(page.min + vec2(l, t) * k, page.min + vec2(r, b) * k);
        let dim = Color32::from_black_alpha(150);
        for (a, b) in [
            (page.min, pos2(page.max.x, f.min.y)),
            (pos2(page.min.x, f.max.y), page.max),
            (pos2(page.min.x, f.min.y), pos2(f.min.x, f.max.y)),
            (pos2(f.max.x, f.min.y), pos2(page.max.x, f.max.y)),
        ] {
            p.rect_filled(Rect::from_min_max(a, b), 0, dim);
        }
        p.rect_stroke(f, 0, Stroke::new(2.0, ACCENT), StrokeKind::Middle);
        for x in [f.min.x, f.center().x, f.max.x] {
            for y in [f.min.y, f.center().y, f.max.y] {
                if pos2(x, y) != f.center() {
                    let knob = Rect::from_center_size(pos2(x, y), Vec2::splat(9.0));
                    p.rect(knob, 2, ON_ACCENT, Stroke::new(1.5, ACCENT), StrokeKind::Middle);
                }
            }
        }
    }
}

pub enum Choice {
    Crop,
    Whole,
    Cancel,
}

/// The bar above the page: what cropping does, for which pages, and the buttons. `chosen`: how many pages are chosen
/// in the sidebar, if they can be meant. `hidden`: some of the pages meant have hidden edges.
pub fn bar(ui: &mut Ui, crop: &mut Crop, page: u32, chosen: Option<usize>, pages: u32, hidden: bool) -> Option<Choice> {
    let mut choice = None;
    ui.add_space(SPACE_1);
    let hint = if crop.frame.is_none() { tr("Drag a frame on the page.") } else { "" };
    let text = words::sentences(&[hint, tr("Cropping only hides the edges. They stay in the file.")]);
    ui.label(RichText::new(text).font(theme::body()).color(INK_MUTED));
    ui.horizontal_wrapped(|ui| {
        let mut scopes = vec![(Scope::This, fill("This page ({n})", &[("n", &(page + 1))]))];
        if let Some(n) = chosen {
            scopes.push((Scope::Chosen, count("{n} chosen pages", n, &[])));
        }
        if pages > 1 {
            scopes.push((Scope::All, count("All {n} pages", pages as usize, &[])));
        }
        for (scope, text) in scopes {
            let on = crop.scope == scope;
            let text = RichText::new(text).font(theme::label()).color(if on { INK } else { INK_MUTED });
            let button = egui::Button::new(text).corner_radius(CornerRadius::same(RADIUS_MD));
            let button = if on { button.fill(ACCENT_DEEP) } else { button.fill(Color32::TRANSPARENT) };
            let resp = ui.add(button.stroke(Stroke::NONE));
            crate::voice::chosen(&resp, on);
            if resp.clicked() {
                crop.scope = scope;
            }
        }
        ui.add_space(SPACE_4);
        let crop_it = egui::Button::new(RichText::new(tr("Crop||button")).font(theme::label()).color(ON_ACCENT)).fill(ACCENT);
        if ui.add_enabled(crop.frame.is_some(), crop_it).clicked() {
            choice = Some(Choice::Crop);
        }
        let plain = |text: &str| egui::Button::new(RichText::new(text).font(theme::label()));
        if ui.add(plain(tr("Cancel"))).clicked() {
            choice = Some(Choice::Cancel);
        }
        if hidden && ui.add(plain(tr(WHOLE))).clicked() {
            choice = Some(Choice::Whole);
        }
    });
    ui.add_space(SPACE_2);
    choice
}

pub const WHOLE: &str = key("Show the whole page again");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_drawn_and_moved() {
        let size = vec2(400.0, 600.0);
        let mut c = Crop::new(Scope::This);
        let mut pull = |from: Vec2, to: Vec2| {
            c.grab(0, from, 6.0);
            c.drag(from + (to - from) / 2.0, size);
            c.drag(to, size);
            c.drop();
            c.frame.map(|f| f.1)
        };
        // Drawn from any corner, and not past the page.
        assert_eq!(pull(vec2(300.0, 500.0), vec2(100.0, 200.0)), Some([100.0, 200.0, 300.0, 500.0]));
        // An edge, a corner, and an edge pulled past the other one.
        assert_eq!(pull(vec2(302.0, 350.0), vec2(352.0, 10.0)), Some([100.0, 200.0, 350.0, 500.0]));
        assert_eq!(pull(vec2(100.0, 200.0), vec2(-50.0, 50.0)), Some([0.0, 50.0, 350.0, 500.0]));
        assert_eq!(pull(vec2(100.0, 500.0), vec2(100.0, 10.0)), Some([0.0, 10.0, 350.0, 50.0]));
        // All of it, up to the edge of the page.
        assert_eq!(pull(vec2(100.0, 30.0), vec2(900.0, 900.0)), Some([50.0, 560.0, 400.0, 600.0]));
        // Too small to be a frame: the one before stays.
        assert_eq!(pull(vec2(100.0, 100.0), vec2(110.0, 300.0)), Some([50.0, 560.0, 400.0, 600.0]));
        assert_eq!(pull(vec2(100.0, 560.0), vec2(100.0, 590.0)), Some([50.0, 560.0, 400.0, 600.0]));
        // On another page a new one begins.
        c.grab(1, vec2(200.0, 580.0), 6.0);
        c.drag(vec2(300.0, 100.0), size);
        c.drop();
        assert_eq!(c.frame, Some((1, [200.0, 100.0, 300.0, 580.0])));
    }
}
