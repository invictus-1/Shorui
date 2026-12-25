//! The outline in the sidebar: every heading with a small picture of the page it leads to. Only those in sight are
//! drawn, and only their pictures are asked for.

use super::*;

const ROW: f32 = 54.0;
/// The room for a picture. Pages wider or higher than it are made to fit.
const PICTURE: Vec2 = vec2(36.0, 46.0);

pub fn show(ui: &mut Ui, d: &mut DocView, width: f32, actions: &mut Vec<Action>) {
    let current = d.current;
    // The entry being read: the last one that starts at or before the current page.
    let reading = d.outline.iter().rposition(|o| o.page.is_some_and(|p| p <= current));
    // Without any page to go to there is nothing to show.
    let row_height = if d.outline.iter().any(|o| o.page.is_some()) { ROW } else { 26.0 };
    egui::ScrollArea::vertical().id_salt(("outline", d.id)).auto_shrink(false).show_rows(ui, row_height, d.outline.len(), |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        voice::list(ui, tr("Outline||tab: the contents of the PDF"), d.outline.len());
        for i in range {
            let item = &d.outline[i];
            let (rect, resp) = ui.allocate_exact_size(vec2(width, row_height), Sense::click());
            let row = rect.shrink2(vec2(SPACE_1, 1.0));
            if reading == Some(i) {
                ui.painter().rect_filled(row, CornerRadius::same(RADIUS_MD), ACCENT_DEEP);
            } else if resp.hovered() {
                ui.painter().rect_filled(row, CornerRadius::same(RADIUS_MD), BG_300);
            }
            // Deep ones stay inside, too.
            let mut x = row.min.x + SPACE_2 + f32::from(item.depth.min(8)) * 12.0;
            let color = if reading == Some(i) || resp.hovered() { INK } else { INK_MUTED };
            let page = item.page.filter(|p| *p < d.n());
            if let Some(page) = page {
                let s = d.sizes[page as usize];
                let k = (PICTURE.x / s[0]).min(PICTURE.y / s[1]);
                let at = Rect::from_center_size(pos2(x + PICTURE.x / 2.0, row.center().y), vec2(s[0], s[1]) * k);
                match d.thumbs.get(&page) {
                    Some(tex) => {
                        let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        ui.painter().image(tex.id(), at, all, Color32::WHITE);
                    }
                    None => {
                        ui.painter().rect_filled(at, 0, BG_300);
                    }
                }
                ui.painter().rect_stroke(at, 0, Stroke::new(1.0, LINE), StrokeKind::Outside);
                d.thumb_wanted.push(page);
                x += PICTURE.x + SPACE_2;
            }
            let room = (row.max.x - SPACE_1 - x).max(0.0);
            let title = elided(ui, &item.title, theme::body(), color, room);
            let high = title.size().y;
            match page {
                Some(page) => {
                    let number = elided(ui, &fill("Page {n}", &[("n", &(page + 1))]), theme::label(), INK_MUTED, room);
                    let top = row.center().y - (high + number.size().y) / 2.0;
                    ui.painter().galley(pos2(x, top), title, color);
                    ui.painter().galley(pos2(x, top + high), number, INK_MUTED);
                }
                None => {
                    ui.painter().galley(pos2(x, row.center().y - high / 2.0), title, color);
                }
            }
            // A heading may be what is being cut out.
            let place = page.map(|p| fill("Page {n}", &[("n", &(p + 1))]));
            let name = [Some(item.title.clone()).filter(|_| !d.cutting), place].into_iter().flatten().collect::<Vec<_>>().join(", ");
            voice::row(ui, &resp, i, reading == Some(i), &name);
            voice::ring(ui, &resp, row, RADIUS_MD);
            if resp.clicked() {
                actions.extend(item.page.map(Action::GoTo));
            }
            if !d.cutting {
                resp.on_hover_text(&item.title);
            }
        }
    });
}
