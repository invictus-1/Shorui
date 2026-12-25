//! The letters of a text box as outlines. Drawn that way, every PDF reader shows them alike, in every script, and
//! no font has to go into the file: one with Japanese letters is 10 MB and more.

use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{DrawSettings, OutlinePen},
};
use std::fmt::Write;

use crate::render::cjk;

/// What a letter's outline is measured in: this many to its size.
pub const UNITS: f32 = 1000.0;

/// A text broken into lines.
pub struct Laid {
    /// Width and height in points.
    pub size: [f32; 2],
    /// The outlines as a PDF page draws them, in thousandths of the letter size, from the top-left corner, up is more.
    pub path: String,
}

struct Pen<'a> {
    out: &'a mut String,
    x: f32,
    y: f32,
    at: [f32; 2],
}

impl Pen<'_> {
    fn put(&mut self, points: &[[f32; 2]], how: &str) {
        for [x, y] in points {
            let _ = write!(self.out, "{} {} ", (x + self.x).round() as i32, (y + self.y).round() as i32);
        }
        self.out.push_str(how);
        self.out.push('\n');
        self.at = points[points.len() - 1];
    }
}

impl OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.put(&[[x, y]], "m");
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.put(&[[x, y]], "l");
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        // PDF has only the other kind of curve.
        let near = |[ax, ay]: [f32; 2]| [ax + (cx - ax) * 2.0 / 3.0, ay + (cy - ay) * 2.0 / 3.0];
        let (a, b) = (near(self.at), near([x, y]));
        self.put(&[a, b, [x, y]], "c");
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.put(&[[ax, ay], [bx, by], [x, y]], "c");
    }

    fn close(&mut self) {
        self.out.push_str("h\n");
    }
}

/// These don't begin a line.
fn clings(c: char) -> bool {
    "、。，．：；？！）〕］｝〉》」』】々ーぁぃぅぇぉっゃゅょァィゥェォッャュョ".contains(c)
}

/// Where the lines of one paragraph begin and end, as places in it. `wide`: how much fits in one.
fn lines(text: &[(char, f32)], wide: f32) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let (mut start, mut used, mut may) = (0, 0.0, None);
    for (i, &(c, w)) in text.iter().enumerate() {
        let before = i.checked_sub(1).map(|b| text[b].0);
        if i > start && c != ' ' && before.is_some_and(|b| b == ' ' || cjk(b) || cjk(c)) && !clings(c) {
            may = Some(i);
        }
        used += w;
        if used > wide && i > start && c != ' ' {
            let end = may.filter(|m| *m > start).unwrap_or(i);
            out.push((start, end));
            start = end;
            may = None;
            used = text[start..=i].iter().map(|t| t.1).sum();
        }
    }
    out.push((start, text.len()));
    out
}

/// Lays a text out in letters of this size, in lines not wider than `wide`. None without any font.
pub fn lay(text: &str, size: f32, wide: f32) -> Option<Laid> {
    let whole = (Size::new(UNITS), LocationRef::default());
    // Each letter's own order of fonts, as the window has it. The first one also gives what no font has.
    let open = |(bytes, index)| FontRef::from_index(bytes, index).ok();
    let first = crate::theme::fonts_for(' ').find_map(open)?;
    let metrics = first.metrics(whole.0, whole.1);
    let high = metrics.ascent - metrics.descent + metrics.leading;
    let find = |c: char| {
        crate::theme::fonts_for(c)
            .filter_map(open)
            .find_map(|f| f.charmap().map(c).filter(|g| g.to_u32() != 0).map(|g| (f, g)))
            .unwrap_or_else(|| (first.clone(), skrifa::GlyphId::new(0)))
    };
    let (mut path, mut widest, mut y) = (String::new(), 0.0f32, -metrics.ascent);
    let text = text.replace("\r\n", "\n").replace(['\r', '\u{2028}'], "\n").replace('\t', "    ");
    for paragraph in text.split('\n') {
        let glyphs: Vec<_> = paragraph.chars().filter(|c| !c.is_control()).map(|c| (c, find(c))).collect();
        let sizes: Vec<(char, f32)> =
            glyphs.iter().map(|(c, (f, g))| (*c, f.glyph_metrics(whole.0, whole.1).advance_width(*g).unwrap_or(0.0))).collect();
        for (a, b) in lines(&sizes, wide * UNITS / size) {
            let mut x = 0.0;
            for k in a..b {
                let (font, glyph) = &glyphs[k].1;
                if let Some(o) = font.outline_glyphs().get(*glyph) {
                    let mut pen = Pen { out: &mut path, x, y, at: [0.0; 2] };
                    let _ = o.draw(DrawSettings::unhinted(whole.0, whole.1), &mut pen);
                }
                x += sizes[k].1;
                if glyphs[k].0 != ' ' {
                    widest = widest.max(x);
                }
            }
            y -= high;
        }
    }
    let k = size / UNITS;
    Some(Laid { size: [widest * k, (-metrics.ascent - y) * k], path })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn lines_break_where_they_may() {
        let of = |s: &str, wide: f32| {
            let t: Vec<(char, f32)> = s.chars().map(|c| (c, 1.0)).collect();
            lines(&t, wide).into_iter().map(|(a, b)| t[a..b].iter().map(|t| t.0).collect::<String>()).collect::<Vec<_>>()
        };
        assert_eq!(of("one two three", 7.0), ["one two ", "three"]);
        // A word that is too long is broken anywhere, and nothing goes missing.
        assert_eq!(of("a wonderful", 5.0), ["a ", "wonde", "rful"]);
        // Japanese breaks between any two letters, but no line begins with a full stop.
        assert_eq!(of("書類を読む。", 5.0), ["書類を読", "む。"]);
        assert_eq!(of("", 5.0), [""]);
        // Narrower than a letter: one in each line.
        assert_eq!(of("ab", 0.5), ["a", "b"]);
    }

    #[test]
    fn every_script_has_letters() {
        let empty = lay("", 12.0, 200.0).unwrap();
        assert!(empty.path.is_empty() && empty.size[0] == 0.0 && empty.size[1] > 12.0);
        let missing = lay("\u{f8f0}", 12.0, 200.0).unwrap().path;
        for text in ["Plain", "Größe ¿señor?", "Привет", "日本語の書類", "简体中文", "한국어"] {
            let one = lay(text, 12.0, 400.0).unwrap();
            assert!(one.size[0] > 12.0 && one.size[1] == empty.size[1], "{text} {:?}", one.size);
            for c in text.chars().filter(|c| *c != ' ') {
                let path = lay(&c.to_string(), 12.0, 400.0).unwrap().path;
                assert!(!path.is_empty() && path != missing, "{c}");
            }
            // Twice as large is twice as wide, and in half the width it needs more lines.
            assert!((lay(text, 24.0, 800.0).unwrap().size[0] - 2.0 * one.size[0]).abs() < 0.1);
            assert!(lay(text, 12.0, one.size[0] * 0.6).unwrap().size[1] > 1.9 * one.size[1]);
        }
    }
}
