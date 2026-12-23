//! Web pages as they really are, made into a tree much like a browser would: tags that are never
//! closed, or closed in the wrong order, quotes left out, and everything in one line.

use crate::words::tr;
use std::{collections::HashMap, sync::LazyLock};

use super::parts::LARGE;
use crate::books::xml::{El, Node};

/// Deeper than this, elements are laid flat.
const DEEPEST: usize = 150;
const MOST: usize = 4_000_000;
const MOST_ATTRS: usize = 100;

/// Names and numbers. Those in the first line count without their ";", too.
static NAMES: LazyLock<(HashMap<&str, u32>, HashMap<&str, u32>)> = LazyLock::new(|| {
    let read = |l: Option<&'static str>| {
        let w: Vec<&str> = l.unwrap_or("").split(' ').collect();
        w.chunks_exact(2).map(|p| (p[0], p[1].trim().parse().unwrap_or(32))).collect()
    };
    let mut lines = include_str!("entities.txt").lines();
    (read(lines.next()), read(lines.next()))
});

pub fn unescape(s: &str, attr: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let mut used = 0;
        if let Some(n) = rest.strip_prefix('#') {
            let (digits, base, skip) = match n.strip_prefix(['x', 'X']) {
                Some(h) => (h, 16, 2),
                None => (n, 10, 1),
            };
            let len = digits.bytes().take_while(|b| (*b as char).is_digit(base)).count();
            if len > 0 {
                let code = u32::from_str_radix(&digits[..len], base).unwrap_or(0xfffd);
                // Numbers from Windows' old alphabet, which everyone used.
                out.push(match code {
                    0x80..=0x9f => encoding_rs::WINDOWS_1252.decode_without_bom_handling(&[code as u8]).0.chars().next().unwrap_or(' '),
                    c => char::from_u32(c).filter(|c| *c != '\0').unwrap_or('\u{fffd}'),
                });
                used = skip + len;
            }
        } else {
            let len = rest.bytes().take(32).take_while(u8::is_ascii_alphanumeric).count();
            let (word, closed) = (&rest[..len], rest[len..].starts_with(';'));
            let whole = NAMES.0.get(word).or_else(|| NAMES.1.get(word)).filter(|_| closed);
            let found = match whole {
                Some(c) => Some((*c, len)),
                None if attr => NAMES.0.get(word).filter(|_| !rest[len..].starts_with('=')).map(|c| (*c, len)),
                None => (2..=len.min(6)).rev().find_map(|l| NAMES.0.get(&word[..l]).map(|c| (*c, l))),
            };
            if let Some((c, l)) = found {
                out.push(char::from_u32(c).unwrap_or(' '));
                used = l;
            }
        }
        if used == 0 {
            out.push('&');
        }
        rest = &rest[used..];
        if used > 0 {
            rest = rest.strip_prefix(';').unwrap_or(rest);
        }
    }
    out.push_str(rest);
    out
}

pub fn inline(name: &str) -> bool {
    matches!(
        name,
        "a" | "abbr" | "acronym" | "b" | "bdi" | "bdo" | "big" | "cite" | "code" | "del" | "dfn" | "em" | "font" | "i" | "ins" | "kbd" | "label" | "mark" | "nobr" | "q" | "s" | "samp" | "small" | "span" | "strike" | "strong" | "sub" | "sup" | "time" | "tt" | "u" | "var"
    )
}

/// What ends an open paragraph.
fn block(name: &str) -> bool {
    matches!(
        name,
        "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog" | "dir" | "div" | "dl" | "dd" | "dt" | "fieldset" | "figcaption" | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hgroup" | "hr" | "li" | "listing" | "main" | "menu" | "nav" | "ol" | "p" | "pre" | "section" | "summary" | "table" | "ul" | "xmp"
    )
}

struct Maker {
    stack: Vec<El>,
    left: usize,
}

impl Maker {
    fn pop(&mut self) {
        if self.stack.len() > 1 {
            let e = self.stack.pop().unwrap_or_default();
            if let Some(p) = self.stack.last_mut() {
                p.kids.push(Node::El(e));
            }
        }
    }

    /// The innermost open one of these, as long as nothing in `walls` is around it.
    fn find(&self, names: &[&str], walls: &[&str]) -> Option<usize> {
        for (i, e) in self.stack.iter().enumerate().skip(1).rev() {
            if names.contains(&e.name.as_str()) {
                return Some(i);
            }
            if walls.contains(&e.name.as_str()) {
                break;
            }
        }
        None
    }

    fn close(&mut self, names: &[&str], walls: &[&str]) {
        if let Some(i) = self.find(names, walls) {
            while self.stack.len() > i {
                self.pop();
            }
        }
    }

    fn add(&mut self, n: Node) {
        self.left = self.left.saturating_sub(1);
        if let Some(top) = self.stack.last_mut() {
            top.kids.push(n);
        }
    }

    fn start(&mut self, e: El, empty: bool) {
        self.left = self.left.saturating_sub(1 + e.attrs.len());
        let n = e.name.as_str();
        match n {
            "html" | "head" | "body" => {
                // These don't nest. What they say goes to the top.
                if let Some(top) = self.stack.first_mut().filter(|t| t.attrs.len() < 4 * MOST_ATTRS) {
                    top.attrs.extend(e.attrs);
                }
                return;
            }
            "tr" => self.close(&["tr", "caption", "colgroup"], &["table"]),
            "td" | "th" => self.close(&["td", "th"], &["tr", "table"]),
            "thead" | "tbody" | "tfoot" => self.close(&["thead", "tbody", "tfoot", "caption", "colgroup"], &["table"]),
            "option" | "optgroup" => self.close(&["option"], &["select"]),
            "rt" | "rp" | "rb" => self.close(&["rt", "rp", "rb"], &["ruby"]),
            "a" => {
                // A link in a link ends the first, unless blocks lie between them.
                if self.find(&["a"], &[]).is_some_and(|i| self.stack[i..].iter().all(|e| inline(&e.name))) {
                    self.close(&["a"], &[]);
                }
            }
            _ if block(n) => {
                self.close(&["p"], &["td", "th", "table", "caption", "button", "object"]);
                match n {
                    "li" => self.close(&["li"], &["ul", "ol", "menu", "dir", "td", "th", "table", "div", "blockquote"]),
                    "dd" | "dt" => self.close(&["dd", "dt"], &["dl", "td", "th", "table", "div", "blockquote"]),
                    _ => {}
                }
                let is_head = |n: &str| n.len() == 2 && n.starts_with('h') && n != "hr";
                if is_head(n) && self.stack.last().is_some_and(|e| is_head(&e.name)) {
                    self.pop();
                }
            }
            _ => {}
        }
        let alone = empty || matches!(n, "area" | "base" | "basefont" | "bgsound" | "br" | "col" | "embed" | "frame" | "hr" | "img" | "input" | "keygen" | "link" | "meta" | "param" | "source" | "track" | "wbr");
        self.stack.push(e);
        if alone || self.stack.len() > DEEPEST {
            self.pop();
        }
    }

    fn end(&mut self, name: &str) {
        match name {
            "html" | "head" | "body" => {}
            "br" => self.add(Node::El(El { name: "br".into(), ..Default::default() })),
            "table" => self.close(&["table"], &[]),
            "tr" | "td" | "th" | "thead" | "tbody" | "tfoot" | "caption" => self.close(&[name], &["table"]),
            _ => {
                let Some(i) = self.find(&[name], &["td", "th", "caption", "table"]) else { return };
                if inline(name) && self.stack[i..].iter().any(|e| !inline(&e.name)) {
                    // <b>one<p>two</b>three: the b ends here, the p goes on.
                    self.add(Node::El(El { name: "/".into(), attrs: vec![("name".into(), name.into())], ..Default::default() }));
                } else {
                    while self.stack.len() > i {
                        self.pop();
                    }
                }
            }
        }
    }
}

/// Where `</name` is, in any case.
fn end_of(s: &str, name: &str) -> Option<usize> {
    let (b, mut i) = (s.as_bytes(), 0);
    while let Some(at) = s[i..].find("</") {
        i += at + 2;
        if b.get(i..i + name.len()).is_some_and(|w| w.eq_ignore_ascii_case(name.as_bytes())) && !b.get(i + name.len()).is_some_and(u8::is_ascii_alphanumeric) {
            return Some(i - 2);
        }
    }
    None
}

/// The tag at the start of `r` (after its "<"), and how long it is. Whether it closed itself.
fn tag(r: &str) -> (El, usize, bool) {
    let b = r.as_bytes();
    let stop = |i: usize| b.get(i).is_none_or(|c| c.is_ascii_whitespace() || matches!(c, b'>' | b'/'));
    let mut i = (0..).find(|i| stop(*i)).unwrap_or(0);
    let name = r[..i].to_ascii_lowercase();
    let mut e = El { name: name.strip_prefix("html:").or_else(|| name.strip_prefix("xhtml:")).unwrap_or(&name).into(), ..Default::default() };
    let mut empty = false;
    while i < b.len() {
        match b[i] {
            b'>' => return (e, i + 1, empty),
            b'/' => {
                empty = true;
                i += 1;
                continue;
            }
            c if c.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            _ => {}
        }
        empty = false;
        let from = i;
        i += 1;
        while !stop(i) && b[i] != b'=' {
            i += 1;
        }
        let key = r[from..i].to_ascii_lowercase();
        let mut k = i;
        while b.get(k).is_some_and(u8::is_ascii_whitespace) {
            k += 1;
        }
        let mut value = "";
        if b.get(k) == Some(&b'=') {
            k += 1;
            while b.get(k).is_some_and(u8::is_ascii_whitespace) {
                k += 1;
            }
            match b.get(k) {
                Some(q @ (b'"' | b'\'')) => {
                    let end = r[k + 1..].find(*q as char).map_or(b.len(), |n| k + 1 + n);
                    value = &r[k + 1..end];
                    i = (end + 1).min(b.len());
                }
                _ => {
                    i = k;
                    while b.get(i).is_some_and(|c| !c.is_ascii_whitespace() && *c != b'>') {
                        i += 1;
                    }
                    value = &r[k..i];
                }
            }
        }
        if e.attrs.len() < MOST_ATTRS && !e.attrs.iter().any(|a| a.0 == key) {
            let key = if key == "xml:lang" { "lang".into() } else { key };
            e.attrs.push((key, unescape(value, true)));
        }
    }
    (e, b.len(), empty)
}

pub fn parse(s: &str) -> Result<El, String> {
    let mut m = Maker { stack: vec![El::default()], left: MOST };
    let mut rest = s;
    while !rest.is_empty() {
        if m.left == 0 {
            return Err(tr(LARGE).into());
        }
        let Some(lt) = rest.find('<') else {
            m.add(Node::Text(unescape(rest, false)));
            break;
        };
        if lt > 0 {
            m.add(Node::Text(unescape(&rest[..lt], false)));
            rest = &rest[lt..];
        }
        let r = &rest[1..];
        let first = r.bytes().next().unwrap_or(b' ');
        if let Some(c) = r.strip_prefix("!--") {
            rest = match c.strip_prefix('>') {
                Some(c) => c,
                None => c.find("-->").map_or("", |i| &c[i + 3..]),
            };
        } else if let Some(c) = r.strip_prefix("![CDATA[") {
            let end = c.find("]]>").unwrap_or(c.len());
            m.add(Node::Text(c[..end].into()));
            rest = c.get(end + 3..).unwrap_or("");
        } else if matches!(first, b'!' | b'?') || first == b'/' && !r[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            rest = r.find('>').map_or("", |i| &r[i + 1..]);
        } else if first == b'/' {
            let (e, n, _) = tag(&r[1..]);
            m.end(&e.name);
            rest = &r[1 + n..];
        } else if first.is_ascii_alphabetic() {
            let (mut e, n, empty) = tag(r);
            let body = &r[n..];
            match e.name.as_str() {
                // No tags inside these.
                "script" | "style" | "xmp" | "iframe" | "noembed" | "noscript" | "textarea" | "title" if !(empty && e.name == "script") => {
                    let end = end_of(body, &e.name).unwrap_or(body.len());
                    let text = match e.name.as_str() {
                        "title" => unescape(&body[..end], false),
                        "style" | "xmp" => body[..end].into(),
                        _ => String::new(),
                    };
                    rest = &body[end..];
                    e.kids.push(Node::Text(text));
                    m.add(Node::El(e));
                }
                // Kept as it is written, since its names need their capitals.
                "svg" => {
                    let end = if empty { 0 } else { end_of(body, "svg").map_or(body.len(), |i| i + body[i..].find('>').map_or(body.len() - i, |k| k + 1)) };
                    let raw = &rest[..1 + n + end];
                    e.attrs.push(("raw".into(), raw.into()));
                    m.add(Node::El(e));
                    rest = &body[end..];
                }
                _ => {
                    // Only XML's own tags may close themselves. <div/> doesn't, to a browser.
                    let alone = empty && !block(&e.name) && !inline(&e.name) || empty && e.name == "a";
                    m.start(e, alone);
                    rest = body;
                }
            }
        } else {
            m.add(Node::Text("<".into()));
            rest = r;
        }
    }
    while m.stack.len() > 1 {
        m.pop();
    }
    Ok(m.stack.pop().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(e: &El) -> String {
        e.kids
            .iter()
            .map(|k| match k {
                Node::Text(t) => t.clone(),
                Node::El(e) => format!("<{}>{}</>", e.name, show(e)),
            })
            .collect()
    }

    #[test]
    fn like_a_browser() {
        let t = |s: &str| show(&parse(s).unwrap());
        assert_eq!(t("<P>a<p>b<ul><li>c<li>d<ul><li>e</ul></ul>f"), "<p>a</><p>b</><ul><li>c</><li>d<ul><li>e</></></></>f");
        assert_eq!(t("<table><tr><td>a<td>b<tr><th>c</table>d"), "<table><tr><td>a</><td>b</></><tr><th>c</></></>d");
        assert_eq!(t("<b>a<p>b</b>c</p>d"), "<b>a<p>b</></>c</>d</>");
        assert_eq!(t("a<script>if (a<b) '</div>'</SCRIPT >b<br/>c</p>1 < 2 <3"), "a<script></>b<br></>c1 < 2 <3");
        assert_eq!(t("<div/>x</div>y"), "<div>x</>y");
        let x = parse("<html lang=de><body class=\"a\"><a href='x?a=1&copy=2&amp;b' title=\"1 > 0\" x>z").unwrap();
        assert_eq!((x.attr("lang"), x.child("a").unwrap().attr("href"), x.child("a").unwrap().attr("title")), (Some("de"), Some("x?a=1&copy=2&b"), Some("1 > 0")));
    }

    #[test]
    fn entities() {
        assert_eq!(unescape("&eacute;&Alpha;&#8364;&#x41;&#150;&nope;&copy 2 &ampx& &notin;&#;&hellip", false), "éΑ€A–&nope;© 2 &x& ∉&#;&hellip");
    }

    #[test]
    fn bad_ones() {
        for bad in ["<", "<a", "</", "<!--", "<!", "<a b", "<a b=", "<a b='", "&", "&#", "<é", "</é>", "<svg", "<svg><", "<title>", "<a /", "<script/", "\0<\0>"] {
            parse(bad).unwrap();
        }
        for piece in ["<b>", "<p><b>", "</b>", "<table><td>", "<div>", "<a href=x>", "<!>", "<svg>", "<title>", "&", "<a ", "<li>"] {
            let _ = parse(&piece.repeat(1_000_000));
        }
    }
}
