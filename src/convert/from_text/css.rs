//! As much of CSS as it takes to know what a page's text looks like. Word, Google Docs and
//! LibreOffice write web pages where bold is a class.

use std::collections::HashMap;

use super::parts::{hex, mono};
use crate::convert::doc::{Align, Style};

const MOST_RULES: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    Points(f32),
    Times(f32),
}

/// How white space counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Space {
    Normal,
    /// Lines stay, spaces don't.
    Lines,
    Pre,
}

/// What an element says about itself. None: nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub hide: Option<bool>,
    pub block: Option<bool>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub under: Option<bool>,
    pub strike: Option<bool>,
    pub code: Option<bool>,
    /// 1 raised, -1 lowered.
    pub shift: Option<i8>,
    pub color: Option<Option<u32>>,
    pub align: Option<Align>,
    pub space: Option<Space>,
    pub size: Option<Size>,
    pub upper: Option<bool>,
    pub vertical: Option<bool>,
    pub before: Option<bool>,
    pub after: Option<bool>,
    /// 'a', 'A', 'i', 'I', '1', '-' for none, '*' for dots.
    pub list: Option<char>,
    /// In points.
    pub width: Option<f32>,
}

impl Look {
    pub fn over(&mut self, o: &Look) {
        macro_rules! take { ($($f:ident)*) => { $(self.$f = o.$f.or(self.$f);)* } }
        take!(hide block bold italic under strike code shift color align space size upper vertical before after list width);
    }

    pub fn style(&self, s: &mut Style) {
        s.bold = self.bold.unwrap_or(s.bold);
        s.italic = self.italic.unwrap_or(s.italic);
        // Lines under and through stay, whatever is said further in.
        s.under |= self.under == Some(true);
        s.strike |= self.strike == Some(true);
        s.code = self.code.unwrap_or(s.code);
        s.color = self.color.unwrap_or(s.color);
        if let Some(n) = self.shift {
            (s.raised, s.lowered) = (n > 0, n < 0);
        }
    }
}

fn length(v: &str) -> Option<f32> {
    let cut = v.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(v.len());
    let n: f32 = v[..cut].parse().ok()?;
    Some(match v[cut..].trim() {
        "px" => n * 0.75,
        "pt" => n,
        "pc" => n * 12.0,
        "cm" => n * 72.0 / 2.54,
        "mm" => n * 72.0 / 25.4,
        "in" => n * 72.0,
        "" if n == 0.0 => 0.0,
        _ => return None,
    })
}

pub fn color(v: &str) -> Option<u32> {
    let v = v.trim();
    if let Some(h) = v.strip_prefix('#') {
        let short = h.len() == 3 && h.is_ascii();
        return if short { hex(&h.chars().flat_map(|c| [c, c]).collect::<String>()) } else { hex(h) };
    }
    if let Some(r) = v.strip_prefix("rgb") {
        let n: Vec<f32> = r.trim_start_matches('a').trim_matches(['(', ')']).split([',', ' ', '/']).filter(|s| !s.is_empty()).take(3).filter_map(|s| s.parse().ok()).collect();
        return (n.len() == 3).then(|| n.iter().fold(0, |c, n| c << 8 | n.clamp(0.0, 255.0) as u32));
    }
    let names = [("red", 0xff0000), ("blue", 0x0000ff), ("green", 0x008000), ("navy", 0x000080), ("maroon", 0x800000), ("purple", 0x800080), ("teal", 0x008080), ("olive", 0x808000), ("orange", 0xffa500), ("gray", 0x808080), ("grey", 0x808080), ("fuchsia", 0xff00ff), ("magenta", 0xff00ff), ("brown", 0xa52a2a), ("crimson", 0xdc143c), ("darkred", 0x8b0000), ("darkblue", 0x00008b), ("darkgreen", 0x006400), ("black", 0), ("white", 0xffffff)];
    names.iter().find(|n| n.0.eq_ignore_ascii_case(v)).map(|n| n.1)
}

/// "font-weight: bold; color: red"
pub fn look(css: &str) -> Look {
    let mut l = Look::default();
    for d in css.split(';') {
        let Some((key, v)) = d.split_once(':') else { continue };
        let key = key.trim().to_ascii_lowercase();
        let v = v.to_ascii_lowercase();
        let v = v.trim().trim_end_matches("!important").trim();
        let has = |w: &str| v.split([' ', ',']).any(|x| x == w);
        match key.as_str() {
            "display" => match v {
                "none" => l.hide = Some(true),
                "inline" | "inline-block" | "contents" | "inline-flex" => (l.hide, l.block) = (Some(false), Some(false)),
                "block" | "flex" | "grid" | "list-item" | "flow-root" => (l.hide, l.block) = (Some(false), Some(true)),
                _ => l.hide = Some(false),
            },
            "visibility" if v == "hidden" || v == "collapse" => l.hide = Some(true),
            "mso-hide" if v == "all" => l.hide = Some(true),
            "font-weight" => match v {
                "bold" | "bolder" => l.bold = Some(true),
                "normal" | "lighter" => l.bold = Some(false),
                _ => l.bold = v.parse::<f32>().ok().map(|n| n >= 600.0),
            },
            "font-style" => l.italic = Some(v.starts_with("italic") || v.starts_with("oblique")),
            "text-decoration" | "text-decoration-line" => {
                l.under = Some(has("underline"));
                l.strike = Some(has("line-through"));
            }
            "vertical-align" => {
                l.shift = match v {
                    "super" => Some(1),
                    "sub" => Some(-1),
                    "baseline" => Some(0),
                    _ => l.shift,
                }
            }
            "color" => l.color = if v == "inherit" { None } else { Some(color(v)) },
            "font-family" => l.code = Some(v.split(',').next().is_some_and(mono)),
            "text-align" => {
                l.align = match v {
                    "left" | "start" => Some(Align::Start),
                    "center" | "-webkit-center" => Some(Align::Center),
                    "right" | "end" => Some(Align::End),
                    "justify" => Some(Align::Justify),
                    _ => None,
                }
            }
            "white-space" => {
                l.space = match v {
                    "pre" | "pre-wrap" | "break-spaces" => Some(Space::Pre),
                    "pre-line" => Some(Space::Lines),
                    _ => Some(Space::Normal),
                }
            }
            "font-size" => {
                let n = |s: &str| v.strip_suffix(s).and_then(|n| n.parse::<f32>().ok());
                l.size = match v {
                    "xx-small" => Some(Size::Points(7.0)),
                    "x-small" => Some(Size::Points(7.5)),
                    "small" => Some(Size::Points(10.0)),
                    "medium" => Some(Size::Points(12.0)),
                    "large" => Some(Size::Points(13.5)),
                    "x-large" => Some(Size::Points(18.0)),
                    "xx-large" => Some(Size::Points(24.0)),
                    _ => n("rem").map(|n| Size::Points(n * 12.0)).or(n("em").map(Size::Times)).or(n("%").map(|n| Size::Times(n / 100.0))).or(length(v).map(Size::Points)),
                }
            }
            "text-transform" => l.upper = Some(v == "uppercase"),
            "writing-mode" | "-webkit-writing-mode" | "-epub-writing-mode" | "-ms-writing-mode" => l.vertical = Some(v.starts_with("vertical") || v.starts_with("tb")),
            "page-break-before" | "break-before" => l.before = Some(matches!(v, "always" | "page" | "left" | "right" | "recto" | "verso")),
            "page-break-after" | "break-after" => l.after = Some(matches!(v, "always" | "page" | "left" | "right" | "recto" | "verso")),
            "list-style" | "list-style-type" => {
                l.list = v.split(' ').find_map(|w| match w {
                    "none" => Some('-'),
                    "lower-alpha" | "lower-latin" => Some('a'),
                    "upper-alpha" | "upper-latin" => Some('A'),
                    "lower-roman" => Some('i'),
                    "upper-roman" => Some('I'),
                    "decimal" | "decimal-leading-zero" => Some('1'),
                    "disc" | "circle" | "square" => Some('*'),
                    _ => None,
                })
            }
            "width" => l.width = length(v),
            _ => {}
        }
    }
    l
}

/// Rules by what they are for: "p", ".name", "p.name", "#id". Others are too clever to matter here.
#[derive(Default)]
pub struct Sheet(HashMap<String, Look>);

impl Sheet {
    pub fn add(&mut self, css: &str) {
        let mut clean = String::with_capacity(css.len());
        let mut rest = css;
        while let Some((a, r)) = rest.split_once("/*") {
            clean += a;
            rest = r.split_once("*/").map_or("", |r| r.1);
        }
        clean += rest;
        let mut rest = clean.as_str();
        while let Some((head, r)) = rest.split_once('{') {
            let head = head.trim().trim_start_matches("<!--").trim_start_matches(['}', ' ', '\n', '\r', '\t', ';']);
            if head.starts_with('@') && !head.starts_with("@font") && !head.starts_with("@page") {
                let low = head.to_ascii_lowercase();
                if low.starts_with("@media") && (low.contains("screen") || low.contains("all")) && !low.contains("width") && !low.contains("prefers") || low.starts_with("@supports") || low.starts_with("@layer") {
                    rest = r;
                    continue;
                }
                let mut deep = 1;
                let end = r.char_indices().find(|(_, c)| {
                    deep += (*c == '{') as i32 - (*c == '}') as i32;
                    deep == 0
                });
                rest = end.map_or("", |e| &r[e.0 + 1..]);
                continue;
            }
            let (body, r) = r.split_once('}').unwrap_or((r, ""));
            rest = r;
            if head.starts_with('@') {
                continue;
            }
            let l = look(body);
            if l == Look::default() {
                continue;
            }
            for s in head.rsplit(';').next().unwrap_or("").split(',') {
                let s = s.trim();
                let dots = s.matches('.').count() + s.matches('#').count();
                if s.is_empty() || s.len() > 100 || dots > 1 || s.contains([' ', '>', '+', '~', ':', '[', '*', '\n']) || self.0.len() > MOST_RULES {
                    continue;
                }
                // Names of elements are the same in capitals, classes aren't.
                let cut = s.find(['.', '#']).unwrap_or(s.len());
                self.0.entry(s[..cut].to_ascii_lowercase() + &s[cut..]).or_default().over(&l);
            }
        }
    }

    pub fn get(&self, name: &str, class: &str, id: &str) -> Look {
        let mut l = self.0.get(name).copied().unwrap_or_default();
        if self.0.is_empty() {
            return l;
        }
        for c in class.split_ascii_whitespace().take(20) {
            for key in [format!(".{c}"), format!("{name}.{c}")] {
                if let Some(o) = self.0.get(&key) {
                    l.over(o);
                }
            }
        }
        if !id.is_empty() {
            if let Some(o) = self.0.get(&format!("#{id}")) {
                l.over(o);
            }
        }
        l
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        let mut s = Sheet::default();
        s.add("<!-- /* x { } */ P.a, .b { font-weight:700; color: #F00 } @media print { .b { display:none } } @page { margin: 0 } .c{display:none}.d{text-decoration: underline line-through} div p {color:blue} @media screen { .e { text-align:center } }");
        let p = s.get("p", "a", "");
        assert_eq!((p.bold, p.color), (Some(true), Some(Some(0xff0000))));
        assert_eq!((s.get("i", "b", "").hide, s.get("i", "c", "").hide, s.get("i", "e", "").align), (None, Some(true), Some(Align::Center)));
        assert_eq!(s.get("p", "", ""), Look::default());
        assert_eq!((color("rgb(1, 2, 3)"), color("rgba(255 0 0 / 1)"), color("no")), (Some(0x010203), Some(0xff0000), None));
        assert_eq!((look("width: 4cm").width, look("font-size:150%").size), (Some(72.0 * 4.0 / 2.54), Some(Size::Times(1.5))));
        for bad in ["{", "}", "@", "@media {", "a{", "/*", "a{b:", "é{é:é", "@x{{{"] {
            s.add(bad);
        }
    }
}
