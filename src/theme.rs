//! Shorui design tokens (see the Shorui Design System) and the egui style built from them.

use crate::words::{self, Lang};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use egui::{
    Color32, CornerRadius, FallbackRequest, FontData, FontDefinitions, FontFamily, FontId, FontInsert, FontProvider,
    Painter, Pos2, Rect, Stroke, TextStyle, Vec2, pos2, vec2,
};

pub const BG_000: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
pub const BG_100: Color32 = Color32::from_rgb(0x0b, 0x0a, 0x0f);
pub const BG_200: Color32 = Color32::from_rgb(0x14, 0x12, 0x1b);
pub const BG_300: Color32 = Color32::from_rgb(0x1e, 0x1b, 0x29);
pub const LINE: Color32 = Color32::from_rgb(0x2c, 0x28, 0x39);
pub const LINE_STRONG: Color32 = Color32::from_rgb(0x74, 0x6d, 0x90);
pub const INK: Color32 = Color32::from_rgb(0xf2, 0xef, 0xfa);
pub const INK_MUTED: Color32 = Color32::from_rgb(0xa6, 0x9f, 0xbd);
pub const ACCENT: Color32 = Color32::from_rgb(0x7c, 0x3a, 0xed);
pub const ON_ACCENT: Color32 = Color32::WHITE;
pub const ACCENT_BRIGHT: Color32 = Color32::from_rgb(0xa7, 0x8b, 0xfa);
pub const ACCENT_DEEP: Color32 = Color32::from_rgb(0x2e, 0x10, 0x65);
pub const PAGE: Color32 = Color32::WHITE;
pub const DANGER: Color32 = Color32::from_rgb(0xff, 0x6b, 0x81);

pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;
pub const SPACE_6: f32 = 24.0;

pub const RADIUS_SM: u8 = 4;
pub const RADIUS_MD: u8 = 8;
pub const RADIUS_LG: u8 = 12;

const SEMIBOLD: &str = "semibold";

pub fn body() -> FontId {
    FontId::new(14.0, FontFamily::Proportional)
}
pub fn label() -> FontId {
    FontId::new(12.0, FontFamily::Name(SEMIBOLD.into()))
}
pub fn caption() -> FontId {
    FontId::new(11.0, FontFamily::Proportional)
}
pub fn readout() -> FontId {
    FontId::new(12.0, FontFamily::Monospace)
}
pub fn title() -> FontId {
    FontId::new(20.0, FontFamily::Name(SEMIBOLD.into()))
}
pub fn display() -> FontId {
    FontId::new(32.0, FontFamily::Name(SEMIBOLD.into()))
}

/// Fonts of Windows for scripts Segoe UI doesn't have: the ordinary cut and the bold one, each with its place in the
/// file. They are 9 to 19 MB large, so each is read when the first character needs it.
type Cut = (&'static str, u32);
const YAHEI: [Cut; 2] = [("msyh.ttc", 1), ("msyhbd.ttc", 1)];
const YU_GOTHIC: [Cut; 2] = [("YuGothM.ttc", 1), ("YuGothB.ttc", 2)];
const MS_GOTHIC: [Cut; 2] = [("msgothic.ttc", 0); 2];
const MALGUN: [Cut; 2] = [("malgun.ttf", 0), ("malgunbd.ttf", 0)];

/// Which of them to ask, in this order. The same Chinese character looks different in Chinese, Japanese and Korean,
/// so the one of Shorui's language comes first.
fn wanted(l: Lang, c: char) -> &'static [[Cut; 2]] {
    let hangul = matches!(c, '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' | '\u{a960}'..='\u{a97f}' | '\u{ac00}'..='\u{d7ff}');
    let kana = matches!(c, '\u{3040}'..='\u{30ff}');
    // A sign or a script that none of them is made for: only the first is tried.
    let theirs = matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{fe30}'..='\u{fe4f}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}');
    let order: &[[Cut; 2]] = match l {
        _ if hangul => &[MALGUN],
        Lang::Zh => &[YAHEI, YU_GOTHIC, MS_GOTHIC, MALGUN],
        // Kana names are Japanese in every other language.
        Lang::Ko if !kana => &[MALGUN, YU_GOTHIC, YAHEI, MS_GOTHIC],
        _ => &[YU_GOTHIC, MS_GOTHIC, YAHEI, MALGUN],
    };
    if theirs { order } else { &order[..1] }
}

/// Asked by egui once for each character that no font so far has. This is the `n`th choice for it: egui looks
/// itself whether the font has the character, and asks the next.
struct Script(usize);

impl FontProvider for Script {
    fn font_for(&self, asked: &FallbackRequest<'_>) -> Option<FontInsert> {
        let c = asked.cluster.chars().next()?;
        let bold = *asked.family == FontFamily::Name(SEMIBOLD.into());
        let cuts = wanted(words::lang(), c).get(self.0)?;
        // Not every Windows has them all, and the bold one may be missing alone.
        let (name, font) = [cuts[bold as usize], cuts[0]].into_iter().find_map(|cut| Some((cut.0, windows_font(cut)?)))?;
        Some(FontInsert::new(name, font, Vec::new()))
    }
}

/// Read once, and kept as long as Shorui runs.
fn windows_file(file: &'static str) -> Option<&'static [u8]> {
    static READ: Mutex<BTreeMap<&str, Option<&'static [u8]>>> = Mutex::new(BTreeMap::new());
    let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
    *read.entry(file).or_insert_with(|| std::fs::read(fonts_folder().join(file)).ok().map(|b| &*b.leak()))
}

fn windows_font((file, index): Cut) -> Option<FontData> {
    let mut font = FontData::from_static(windows_file(file)?);
    font.index = index;
    Some(font)
}

/// The ordinary fonts to look for a character in, in the order the window has them: the file, and the place in it.
/// For text that goes on a page.
pub fn fonts_for(c: char) -> impl Iterator<Item = (&'static [u8], u32)> {
    let theirs = if c.is_ascii() { &[][..] } else { wanted(words::lang(), c) };
    let all = std::iter::once(("segoeui.ttf", 0)).chain(theirs.iter().map(|cuts| cuts[0])).chain([("seguisym.ttf", 0), ("arial.ttf", 0)]);
    all.filter_map(|(file, index)| Some((windows_file(file)?, index)))
}

fn fonts_folder() -> std::path::PathBuf {
    std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into()).join("Fonts")
}

/// Installs the system fonts. Again when the language changes, as that decides which font a character comes from.
/// Nothing is downloaded or bundled.
pub fn fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut load = |name: &str, files: &[&'static str]| -> bool {
        let font = files.iter().find_map(|f| windows_font((f, 0)));
        font.map(|f| fonts.font_data.insert(name.to_owned(), Arc::new(f))).is_some()
    };
    let has_sans = load("sans", &["segoeui.ttf"]);
    let has_semi = load(SEMIBOLD, &["seguisb.ttf", "segoeuib.ttf"]);
    let has_mono = load("mono", &["CascadiaMono.ttf", "consola.ttf"]);

    let mut prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut mono = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let mut semi = prop.clone();
    if has_sans {
        prop.insert(0, "sans".to_owned());
    }
    if has_semi {
        semi.insert(0, SEMIBOLD.to_owned());
    } else if has_sans {
        semi.insert(0, "sans".to_owned());
    }
    if has_mono {
        mono.insert(0, "mono".to_owned());
    }
    fonts.families.insert(FontFamily::Proportional, prop);
    fonts.families.insert(FontFamily::Monospace, mono);
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), semi);
    ctx.set_fonts(fonts);
    ctx.set_font_providers((0..4).map(|n| Arc::new(Script(n)) as Arc<dyn FontProvider>).collect());
}

/// Installs the system fonts and the dark theme.
pub fn apply(ctx: &egui::Context) {
    fonts(ctx);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, title()),
            (TextStyle::Body, body()),
            (TextStyle::Button, label()),
            (TextStyle::Small, caption()),
            (TextStyle::Monospace, readout()),
        ]
        .into();
        style.spacing.item_spacing = vec2(SPACE_2, SPACE_2);
        style.spacing.button_padding = vec2(SPACE_3, 6.0);
        style.spacing.interact_size = vec2(32.0, 28.0);
        style.spacing.menu_margin = egui::Margin::same(SPACE_1 as i8);
        style.spacing.window_margin = egui::Margin::same(SPACE_6 as i8);
        // Motion: nothing eases. See the design system's Motion rules.
        style.animation_time = 0.0;

        let v = &mut style.visuals;
        v.dark_mode = true;
        v.override_text_color = Some(INK);
        v.panel_fill = BG_100;
        v.window_fill = BG_200;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::same(RADIUS_LG);
        v.menu_corner_radius = CornerRadius::same(RADIUS_LG);
        v.extreme_bg_color = BG_300;
        v.faint_bg_color = BG_200;
        v.hyperlink_color = ACCENT_BRIGHT;
        v.selection.bg_fill = ACCENT_DEEP;
        v.selection.stroke = Stroke::new(1.0, ACCENT_BRIGHT);
        let shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(153) };
        v.window_shadow = shadow;
        v.popup_shadow = shadow;

        let r = CornerRadius::same(RADIUS_MD);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = BG_200;
        w.noninteractive.weak_bg_fill = BG_200;
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        w.noninteractive.fg_stroke = Stroke::new(1.0, INK_MUTED);
        w.noninteractive.corner_radius = r;
        w.inactive.bg_fill = BG_300;
        w.inactive.weak_bg_fill = BG_300;
        w.inactive.bg_stroke = Stroke::new(1.0, LINE_STRONG);
        w.inactive.fg_stroke = Stroke::new(1.0, INK);
        w.inactive.corner_radius = r;
        w.inactive.expansion = 0.0;
        w.hovered.bg_fill = BG_300;
        w.hovered.weak_bg_fill = Color32::from_rgb(0x2a, 0x26, 0x3a);
        w.hovered.bg_stroke = Stroke::new(1.0, LINE_STRONG);
        w.hovered.fg_stroke = Stroke::new(1.0, INK);
        w.hovered.corner_radius = r;
        w.hovered.expansion = 0.0;
        w.active.bg_fill = ACCENT_DEEP;
        w.active.weak_bg_fill = ACCENT_DEEP;
        w.active.bg_stroke = Stroke::new(1.0, ACCENT_BRIGHT);
        w.active.fg_stroke = Stroke::new(1.0, INK);
        w.active.corner_radius = r;
        w.active.expansion = 0.0;
        w.open = w.hovered;
    });
}

/// The surface for dialogs: raised, hairline edge, large radius, the one shadow.
pub fn modal_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_200)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(egui::Margin::same(SPACE_6 as i8))
        .shadow(egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(153) })
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Sidebar,
    Open,
    Save,
    Minus,
    Plus,
    Close,
    FitWidth,
    FitPage,
    RotateCw,
    RotateCcw,
    Crop,
    Redact,
    Trash,
    Search,
    Up,
    Down,
    Highlighter,
    Gear,
    Undo,
    Redo,
    Print,
    Pen,
    Editing,
    TwoPage,
    Clock,
    Moon,
    Present,
    Star,
    StarFilled,
    Book,
    Convert,
    Pointer,
    Eraser,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Text,
    Note,
    Aloud,
    Play,
    Pause,
    /// The sentence before, and the next.
    Before,
    After,
}

/// Draws a 16px outline icon centred on `c` with a 1.5px stroke.
pub fn paint_icon(p: &Painter, c: Pos2, icon: Icon, color: Color32) {
    let s = Stroke::new(1.5, color);
    let at = |x: f32, y: f32| pos2(c.x + x, c.y + y);
    let seg = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([at(a.0, a.1), at(b.0, b.1)], s);
    };
    let poly = |pts: &[(f32, f32)]| {
        p.line(pts.iter().map(|&(x, y)| at(x, y)).collect(), s);
    };
    let outline = |min: (f32, f32), max: (f32, f32), r: u8| {
        p.rect_stroke(
            Rect::from_min_max(at(min.0, min.1), at(max.0, max.1)),
            CornerRadius::same(r),
            s,
            egui::StrokeKind::Middle,
        );
    };
    match icon {
        Icon::Sidebar => {
            outline((-7.0, -5.5), (7.0, 5.5), 2);
            seg((-2.5, -5.5), (-2.5, 5.5));
        }
        Icon::Open => {
            poly(&[(-7.0, 5.5), (-7.0, -5.5), (-2.5, -5.5), (-0.5, -3.0), (7.0, -3.0), (7.0, 5.5), (-7.0, 5.5)]);
        }
        Icon::Save => {
            seg((0.0, -6.5), (0.0, 2.5));
            poly(&[(-3.5, -1.0), (0.0, 2.5), (3.5, -1.0)]);
            poly(&[(-6.5, 3.0), (-6.5, 6.0), (6.5, 6.0), (6.5, 3.0)]);
        }
        Icon::Book => {
            poly(&[(0.0, -4.0), (-2.5, -5.5), (-7.0, -5.5), (-7.0, 4.5), (-2.5, 4.5), (0.0, 6.0), (2.5, 4.5), (7.0, 4.5), (7.0, -5.5), (2.5, -5.5), (0.0, -4.0)]);
            seg((0.0, -4.0), (0.0, 6.0));
        }
        // One arrow there, one back.
        Icon::Convert => {
            seg((-6.5, -3.0), (6.5, -3.0));
            poly(&[(3.5, -6.0), (6.5, -3.0), (3.5, 0.0)]);
            seg((-6.5, 4.0), (6.5, 4.0));
            poly(&[(-3.5, 1.0), (-6.5, 4.0), (-3.5, 7.0)]);
        }
        Icon::Pointer => poly(&[(-4.0, -6.5), (-4.0, 4.5), (-1.2, 2.0), (0.8, 6.5), (2.8, 5.6), (0.9, 1.3), (4.6, 1.0), (-4.0, -6.5)]),
        // A slanted block that rubs along a line.
        Icon::Eraser => {
            poly(&[(-6.5, 1.5), (1.0, -6.0), (6.0, -1.0), (-0.5, 5.5), (-2.5, 5.5), (-6.5, 1.5)]);
            seg((-2.7, -2.3), (2.3, 2.7));
            seg((-2.5, 5.5), (6.5, 5.5));
        }
        Icon::Line => seg((-6.0, 6.0), (6.0, -6.0)),
        Icon::Arrow => {
            seg((-6.0, 6.0), (6.0, -6.0));
            poly(&[(-0.5, -6.0), (6.0, -6.0), (6.0, 0.5)]);
        }
        Icon::Rectangle => outline((-7.0, -5.0), (7.0, 5.0), 0),
        Icon::Ellipse => {
            let points = (0..=28).map(|k| (k as f32 * std::f32::consts::TAU / 28.0).sin_cos()).map(|(y, x)| at(7.0 * x, 5.0 * y));
            p.line(points.collect(), s);
        }
        Icon::Text => {
            poly(&[(-5.0, -3.5), (-5.0, -6.0), (5.0, -6.0), (5.0, -3.5)]);
            seg((0.0, -6.0), (0.0, 6.0));
            seg((-2.0, 6.0), (2.0, 6.0));
        }
        // A sheet with a folded corner.
        Icon::Note => {
            poly(&[(-6.0, -6.0), (6.0, -6.0), (6.0, 2.0), (2.0, 6.0), (-6.0, 6.0), (-6.0, -6.0)]);
            poly(&[(6.0, 2.0), (2.0, 2.0), (2.0, 6.0)]);
        }
        Icon::Minus => seg((-5.0, 0.0), (5.0, 0.0)),
        Icon::Plus => {
            seg((-5.0, 0.0), (5.0, 0.0));
            seg((0.0, -5.0), (0.0, 5.0));
        }
        Icon::Close => {
            seg((-3.5, -3.5), (3.5, 3.5));
            seg((-3.5, 3.5), (3.5, -3.5));
        }
        Icon::FitWidth => {
            seg((-7.0, -6.0), (-7.0, 6.0));
            seg((7.0, -6.0), (7.0, 6.0));
            seg((-4.0, 0.0), (4.0, 0.0));
            poly(&[(-1.5, -2.5), (-4.0, 0.0), (-1.5, 2.5)]);
            poly(&[(1.5, -2.5), (4.0, 0.0), (1.5, 2.5)]);
        }
        Icon::FitPage => {
            outline((-5.0, -7.0), (5.0, 7.0), 1);
            seg((-2.0, -3.0), (2.0, -3.0));
            seg((-2.0, 0.0), (2.0, 0.0));
            seg((-2.0, 3.0), (0.5, 3.0));
        }
        Icon::RotateCw | Icon::RotateCcw => {
            let flip = if icon == Icon::RotateCw { 1.0 } else { -1.0 };
            // Three-quarter arc ending at the top, with an arrow head.
            let r = 5.5;
            let pts: Vec<Pos2> = (0..=18)
                .map(|i| {
                    let a = std::f32::consts::PI * (0.0 + 1.5 * i as f32 / 18.0);
                    at(flip * r * a.sin() * -1.0, r * a.cos() * -1.0 + 0.5)
                })
                .collect();
            let end = pts[0];
            p.line(pts, s);
            p.line(
                vec![
                    pos2(end.x + flip * 0.5, end.y - 3.5),
                    pos2(end.x + flip * 3.5, end.y),
                    pos2(end.x + flip * 0.5, end.y + 3.5),
                ],
                s,
            );
        }
        // Two corners that lie over each other.
        Icon::Crop => {
            poly(&[(-3.5, -7.0), (-3.5, 3.5), (7.0, 3.5)]);
            poly(&[(-7.0, -3.5), (3.5, -3.5), (3.5, 7.0)]);
        }
        // Lines of text, one of them covered.
        Icon::Redact => {
            seg((-6.5, -5.5), (6.5, -5.5));
            p.rect_filled(Rect::from_min_max(at(-7.0, -2.5), at(5.0, 2.5)), 1, color);
            seg((-6.5, 5.5), (3.0, 5.5));
        }
        Icon::Search => {
            p.circle_stroke(at(-1.5, -1.5), 4.5, s);
            seg((2.0, 2.0), (6.5, 6.5));
        }
        Icon::Up => poly(&[(-4.5, 2.5), (0.0, -2.5), (4.5, 2.5)]),
        Icon::Down => poly(&[(-4.5, -2.5), (0.0, 2.5), (4.5, -2.5)]),
        Icon::Undo | Icon::Redo => {
            let f = if icon == Icon::Undo { 1.0 } else { -1.0 };
            // An arrow that leaves to one side and hooks back underneath.
            poly(&[(f * -2.5, -6.0), (f * -6.0, -2.5), (f * -2.5, 1.0)]);
            let mut pts = vec![at(f * -6.0, -2.5), at(f * 1.5, -2.5)];
            for i in 0..=10 {
                let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 10.0;
                pts.push(at(f * (1.5 + 4.25 * a.cos()), 1.75 + 4.25 * a.sin()));
            }
            pts.push(at(f * -3.0, 6.0));
            p.line(pts, s);
        }
        Icon::Print => {
            poly(&[(-4.0, -3.0), (-4.0, -7.0), (4.0, -7.0), (4.0, -3.0)]);
            outline((-7.0, -3.0), (7.0, 3.5), 2);
            poly(&[(-4.0, 1.0), (-4.0, 7.0), (4.0, 7.0), (4.0, 1.0), (-4.0, 1.0)]);
        }
        Icon::Pen => {
            poly(&[(-6.5, 6.5), (-5.5, 2.5), (3.5, -6.5), (6.5, -3.5), (-2.5, 5.5), (-6.5, 6.5)]);
            seg((1.5, -4.5), (4.5, -1.5));
        }
        // A page with a small pen.
        Icon::Editing => {
            poly(&[(-1.5, 6.5), (-6.5, 6.5), (-6.5, -6.5), (3.0, -6.5), (3.0, -2.5)]);
            poly(&[(0.5, 6.5), (1.2, 3.8), (5.2, -0.2), (7.2, 1.8), (3.2, 5.8), (0.5, 6.5)]);
        }
        Icon::TwoPage => {
            outline((-7.5, -6.0), (-1.0, 6.0), 1);
            outline((1.0, -6.0), (7.5, 6.0), 1);
        }
        Icon::Clock => {
            p.circle_stroke(c, 6.5, s);
            seg((0.0, 0.0), (0.0, -3.8));
            seg((0.0, 0.0), (2.8, 1.6));
        }
        Icon::Moon => {
            // A crescent: most of a circle, with a second circle biting into it from the upper right.
            let (r0, c1, r1) = (6.5f32, (3.4f32, -2.8f32), 5.4f32);
            let d = (c1.0 * c1.0 + c1.1 * c1.1).sqrt();
            let a = (r0 * r0 - r1 * r1 + d * d) / (2.0 * d);
            let base = c1.1.atan2(c1.0);
            let th = (a / r0).clamp(-1.0, 1.0).acos();
            let ph = ((d - a) / r1).clamp(-1.0, 1.0).acos();
            let back = base + std::f32::consts::PI;
            let mut pts: Vec<(f32, f32)> = (0..=28)
                .map(|k| {
                    let t = base + th + (std::f32::consts::TAU - 2.0 * th) * k as f32 / 28.0;
                    (r0 * t.cos(), r0 * t.sin())
                })
                .collect();
            let mut inner: Vec<(f32, f32)> = (0..=16)
                .map(|k| {
                    let t = back - ph + 2.0 * ph * k as f32 / 16.0;
                    (c1.0 + r1 * t.cos(), c1.1 + r1 * t.sin())
                })
                .collect();
            let end = pts[pts.len() - 1];
            let dist = |p: (f32, f32)| (p.0 - end.0).powi(2) + (p.1 - end.1).powi(2);
            if dist(inner[0]) > dist(inner[inner.len() - 1]) {
                inner.reverse();
            }
            pts.extend(inner);
            poly(&pts);
        }
        Icon::Present => {
            outline((-7.5, -6.0), (7.5, 4.0), 2);
            seg((0.0, 4.0), (0.0, 7.0));
            seg((-3.5, 7.0), (3.5, 7.0));
            poly(&[(-1.5, -3.5), (2.5, -1.0), (-1.5, 1.5), (-1.5, -3.5)]);
        }
        Icon::Star | Icon::StarFilled => {
            let pts: Vec<Pos2> = (0..=10)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    let r = if i % 2 == 0 { 7.0 } else { 3.0 };
                    at(r * a.cos(), r * a.sin() + 0.5)
                })
                .collect();
            if icon == Icon::StarFilled {
                // Filled as a fan of triangles from the centre: the star itself isn't convex.
                for k in 0..5 {
                    let tri = vec![c, pts[k * 2], pts[k * 2 + 1]];
                    p.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
                    let tri = vec![c, pts[k * 2 + 1], pts[k * 2 + 2]];
                    p.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
                }
            }
            p.line(pts, s);
        }
        Icon::Gear => {
            p.circle_stroke(c, 2.4, s);
            p.circle_stroke(c, 5.2, s);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let (dx, dy) = (a.cos(), a.sin());
                seg((dx * 5.2, dy * 5.2), (dx * 7.4, dy * 7.4));
            }
        }
        Icon::Highlighter => {
            // A slanted marker with a stroke of ink under it.
            poly(&[(-1.5, 3.0), (-4.0, 0.5), (2.5, -6.0), (5.0, -3.5), (-1.5, 3.0)]);
            poly(&[(-4.0, 0.5), (-5.0, 4.0), (-1.5, 3.0)]);
            seg((-6.5, 6.5), (6.5, 6.5));
        }
        Icon::Aloud => {
            // A loudspeaker with two waves.
            poly(&[(-7.0, -2.5), (-4.0, -2.5), (0.0, -6.0), (0.0, 6.0), (-4.0, 2.5), (-7.0, 2.5), (-7.0, -2.5)]);
            poly(&[(2.8, -2.6), (3.8, 0.0), (2.8, 2.6)]);
            poly(&[(5.0, -5.0), (7.0, 0.0), (5.0, 5.0)]);
        }
        Icon::Play => poly(&[(-4.0, -6.0), (6.0, 0.0), (-4.0, 6.0), (-4.0, -6.0)]),
        Icon::Pause => {
            seg((-3.0, -5.5), (-3.0, 5.5));
            seg((3.0, -5.5), (3.0, 5.5));
        }
        Icon::Before => {
            poly(&[(5.0, -5.5), (-3.0, 0.0), (5.0, 5.5), (5.0, -5.5)]);
            seg((-5.5, -5.5), (-5.5, 5.5));
        }
        Icon::After => {
            poly(&[(-5.0, -5.5), (3.0, 0.0), (-5.0, 5.5), (-5.0, -5.5)]);
            seg((5.5, -5.5), (5.5, 5.5));
        }
        Icon::Trash => {
            seg((-6.5, -4.0), (6.5, -4.0));
            poly(&[(-2.5, -4.0), (-2.5, -6.5), (2.5, -6.5), (2.5, -4.0)]);
            poly(&[(-5.0, -4.0), (-4.0, 6.5), (4.0, 6.5), (5.0, -4.0)]);
            seg((-1.5, -1.0), (-1.5, 3.5));
            seg((1.5, -1.0), (1.5, 3.5));
        }
    }
}

/// One that is on or off, and says so to a screen reader too.
pub fn toggle_button(ui: &mut egui::Ui, icon: Icon, tip: &str, on: bool) -> egui::Response {
    let resp = icon_button(ui, icon, tip, true, on);
    crate::voice::chosen(&resp, on);
    resp
}

/// A 32px square icon button. Returns the response; hover shows `tip`.
pub fn icon_button(ui: &mut egui::Ui, icon: Icon, tip: &str, enabled: bool, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(32.0), egui::Sense::click());
    // The tip is its name, with its key after it.
    let (name, key) = tip.split_once("  ").unwrap_or((tip, ""));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    if !key.is_empty() {
        ui.ctx().accesskit_node_builder(resp.id, |n| n.set_keyboard_shortcut(key));
    }
    let hovered = enabled && resp.hovered();
    let p = ui.painter();
    if active {
        p.rect_filled(rect, CornerRadius::same(RADIUS_MD), ACCENT_DEEP);
    } else if hovered {
        p.rect_filled(rect, CornerRadius::same(RADIUS_MD), BG_300);
    }
    if resp.has_focus() {
        p.rect_stroke(rect, CornerRadius::same(RADIUS_MD), Stroke::new(2.0, ACCENT_BRIGHT), egui::StrokeKind::Outside);
    }
    let color = if !enabled {
        LINE_STRONG
    } else if hovered || active {
        INK
    } else {
        INK_MUTED
    };
    paint_icon(p, rect.center(), icon, color);
    let resp = resp.on_hover_text(tip);
    if enabled { resp } else { resp.on_hover_cursor(egui::CursorIcon::Default) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files read for a text, by the names egui has for them.
    fn read(l: Lang, font: FontId, text: &str) -> Vec<String> {
        words::set(l);
        let ctx = egui::Context::default();
        apply(&ctx);
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.label(egui::RichText::new(text).font(font.clone()));
        });
        out.drop_without_applying_deltas();
        ctx.fonts(|f| f.discovered_fonts().iter().map(|f| f.name.clone()).collect())
    }

    #[test]
    fn each_language_has_its_font() {
        assert!(read(Lang::En, body(), "Plain, Größe, Привет, ¿señor? … “x”").is_empty());
        assert!(read(Lang::De, title(), "Größe").is_empty());
        for (l, text, plain, bold) in [
            (Lang::Zh, "设置", "msyh.ttc", "msyhbd.ttc"),
            (Lang::Ja, "設定の", "YuGothM.ttc", "YuGothB.ttc"),
            (Lang::Ko, "설정", "malgun.ttf", "malgunbd.ttf"),
            (Lang::En, "読書", "YuGothM.ttc", "YuGothB.ttc"),
            (Lang::Zh, "설정", "malgun.ttf", "malgunbd.ttf"),
        ] {
            // A PC in another language may be without one of them.
            for (font, file) in [(body(), plain), (title(), bold)].into_iter().filter(|f| fonts_folder().join(f.1).exists()) {
                assert_eq!(read(l, font, text), [file], "{l:?} {text}");
            }
        }
        // What the first one doesn't have comes from the next.
        if [YU_GOTHIC[0].0, YAHEI[0].0].iter().all(|f| fonts_folder().join(f).exists()) {
            assert_eq!(read(Lang::En, body(), "书").last().unwrap(), YAHEI[0].0);
        }
    }
}
