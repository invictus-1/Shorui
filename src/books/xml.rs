//! A forgiving reader for the XML in books. Plenty of real ones aren't quite valid, so nothing
//! here fails: what makes no sense is skipped.

#[derive(Default, Debug)]
pub struct El {
    /// Without its prefix, so `dc:title` is `title`.
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub kids: Vec<Node>,
}

#[derive(Debug)]
pub enum Node {
    El(El),
    Text(String),
}

/// Deeper than this, elements are laid flat. No book needs it, and it keeps a made-up file from
/// using up the stack.
const DEEPEST: usize = 100;
/// Elements, attributes and pieces of text. Each takes far more memory than its few letters.
const MOST: usize = 2_000_000;
const MOST_ATTRS: usize = 1000;

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

impl El {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.0 == name).map(|a| a.1.as_str())
    }

    pub fn els(&self) -> impl Iterator<Item = &El> {
        self.kids.iter().filter_map(|k| if let Node::El(e) = k { Some(e) } else { None })
    }

    /// The first child with this name.
    pub fn child(&self, name: &str) -> Option<&El> {
        self.els().find(|e| e.name == name)
    }

    /// Everything inside with this name, at any depth, in order.
    pub fn all<'a>(&'a self, name: &str) -> Vec<&'a El> {
        let mut out = Vec::new();
        self.collect(name, &mut out);
        out
    }

    fn collect<'a>(&'a self, name: &str, out: &mut Vec<&'a El>) {
        for e in self.els() {
            if e.name == name {
                out.push(e);
            }
            e.collect(name, out);
        }
    }

    pub fn find(&self, name: &str) -> Option<&El> {
        self.all(name).into_iter().next()
    }

    /// All the text inside, with runs of white space as one space.
    pub fn text(&self) -> String {
        let mut raw = String::new();
        self.gather(&mut raw);
        raw.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn gather(&self, out: &mut String) {
        for k in &self.kids {
            match k {
                Node::Text(t) => out.push_str(t),
                Node::El(e) => e.gather(out),
            }
        }
    }
}

pub fn parse(s: &str) -> El {
    let mut stack = vec![El::default()];
    let (mut rest, mut left) = (s, MOST);
    while !rest.is_empty() && left > 0 {
        left = left.saturating_sub(2);
        let Some(lt) = rest.find('<') else {
            text(&mut stack, rest);
            break;
        };
        if lt > 0 {
            text(&mut stack, &rest[..lt]);
            rest = &rest[lt..];
        }
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.find("-->").map_or("", |i| &r[i + 3..]);
        } else if let Some(r) = rest.strip_prefix("<![CDATA[") {
            let end = r.find("]]>").unwrap_or(r.len());
            if let Some(top) = stack.last_mut() {
                top.kids.push(Node::Text(r[..end].to_string()));
            }
            rest = r.get(end + 3..).unwrap_or("");
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            // A document type may carry its own list in brackets.
            let close = rest.find('>').unwrap_or(rest.len() - 1);
            let end = match rest[..close].find('[').filter(|_| rest.starts_with("<!")) {
                Some(b) => rest[b..].find("]>").map_or(rest.len() - 1, |i| b + i + 1),
                None => close,
            };
            rest = rest.get(end + 1..).unwrap_or("");
        } else if let Some(r) = rest.strip_prefix("</") {
            let end = r.find('>').unwrap_or(r.len());
            let name = local(r[..end].trim());
            if let Some(i) = stack.iter().rposition(|e| e.name == name).filter(|i| *i > 0) {
                while stack.len() > i {
                    close(&mut stack);
                }
            }
            rest = r.get(end + 1..).unwrap_or("");
        } else {
            let r = &rest[1..];
            let mut quote = None;
            let end = r
                .char_indices()
                .find(|&(_, c)| {
                    match quote {
                        Some(q) if c == q => quote = None,
                        None if c == '"' || c == '\'' => quote = Some(c),
                        _ => {}
                    }
                    quote.is_none() && c == '>'
                })
                .map_or(r.len(), |x| x.0);
            let tag = &r[..end];
            let empty = tag.ends_with('/');
            let el = open(tag.trim_end_matches('/'));
            left = left.saturating_sub(el.attrs.len());
            stack.push(el);
            if empty || stack.len() > DEEPEST {
                close(&mut stack);
            }
            rest = r.get(end + 1..).unwrap_or("");
        }
    }
    while stack.len() > 1 {
        close(&mut stack);
    }
    stack.pop().unwrap_or_default()
}

fn text(stack: &mut [El], t: &str) {
    if let Some(top) = stack.last_mut() {
        top.kids.push(Node::Text(unescape(t)));
    }
}

fn close(stack: &mut Vec<El>) {
    if let Some(e) = stack.pop() {
        if let Some(parent) = stack.last_mut() {
            parent.kids.push(Node::El(e));
        }
    }
}

fn open(tag: &str) -> El {
    let cut = tag.find(char::is_whitespace).unwrap_or(tag.len());
    let mut el = El { name: local(&tag[..cut]).to_string(), ..Default::default() };
    let mut rest = tag[cut..].trim_start();
    while let Some(eq) = rest.find('=').filter(|_| el.attrs.len() < MOST_ATTRS) {
        let name = rest[..eq].split_whitespace().last().unwrap_or("");
        let v = rest[eq + 1..].trim_start();
        let (value, after) = match v.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let end = v[1..].find(q).map_or(v.len(), |i| i + 1);
                (&v[1..end], v.get(end + 1..).unwrap_or(""))
            }
            _ => v.split_at(v.find(char::is_whitespace).unwrap_or(v.len())),
        };
        el.attrs.push((local(name).to_string(), unescape(value)));
        rest = after.trim_start();
    }
    el
}

pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let c = end.and_then(|e| {
            let name = &rest[1..e];
            let code = match name.strip_prefix('#') {
                Some(n) => match n.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => n.parse().ok(),
                },
                None => Some(match name {
                    "amp" => 38,
                    "lt" => 60,
                    "gt" => 62,
                    "quot" => 34,
                    "apos" => 39,
                    "nbsp" => 160,
                    "copy" => 169,
                    "mdash" => 8212,
                    "ndash" => 8211,
                    "lsquo" => 8216,
                    "rsquo" => 8217,
                    "ldquo" => 8220,
                    "rdquo" => 8221,
                    "hellip" => 8230,
                    "eacute" => 233,
                    _ => return None,
                }),
            };
            code.and_then(char::from_u32)
        });
        match (c, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Not allowed in XML at all.
            '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_what_it_can() {
        let x = parse("<?xml version='1.0'?><!DOCTYPE a [<!ENTITY x \"y>\">]><a><dc:b x=\"1 > 0\" y='&amp;é'/>t<c>u &lt;v&nope; <d>w</c></a>");
        let a = x.child("a").unwrap();
        assert_eq!((a.child("b").unwrap().attr("x"), a.child("b").unwrap().attr("y")), (Some("1 > 0"), Some("&é")));
        assert_eq!(a.child("c").unwrap().text(), "u <v&nope; w");
        for bad in ["<", "<a", "</", "<!--", "<![CDATA[", "<!", "<?", "<a b", "<a b=", "<a b='", "&", "&#xffffffff;", "<é&é;é", "</a><b></c>"] {
            parse(bad);
        }
        // Must not run out of stack.
        parse(&"<a>".repeat(500_000));
        // Must not take forever, or all the memory.
        for piece in ["<!>", "<?>", "<a/>", "<a b=c>", "<![>", "</a>", "a=b "] {
            parse(&piece.repeat(3_000_000));
            parse(&format!("<x {}>", piece.repeat(3_000_000)));
        }
    }
}
