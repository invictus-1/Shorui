//! Markdown to the web page it stands for, which `html.rs` then reads. That way HTML in it works, too.

use std::collections::{HashMap, HashSet};

use super::parts::wide;
use crate::books::xml::escape;

/// Quotes and lists in each other.
const DEEPEST: usize = 20;

#[derive(Default)]
struct Md {
    links: HashMap<String, String>,
    notes: HashMap<String, Vec<String>>,
    /// Footnotes in the order they are used.
    used: Vec<String>,
    ids: HashMap<String, usize>,
}

pub fn to_html(text: &str) -> String {
    let mut md = Md::default();
    let mut lines: Vec<String> = text.lines().map(detab).collect();
    let mut out = String::new();
    front(&mut lines, &mut out);
    let lines = md.definitions(lines);
    md.blocks(&lines, &mut out, 0);
    let mut i = 0;
    if !md.used.is_empty() {
        out += "<div class=footnotes><ol>";
        while i < md.used.len() {
            let note = md.notes.get(&md.used[i]).cloned().unwrap_or_default();
            out += &format!("<li id=\"md-note-{i}\">");
            md.blocks(&note, &mut out, 1);
            out += "</li>\n";
            i += 1;
        }
        out += "</ol></div>";
    }
    out
}

/// Tabs at the start of a line count up to the next four.
fn detab(l: &str) -> String {
    if !l.contains('\t') {
        return l.into();
    }
    let mut out = String::new();
    let mut it = l.chars();
    for c in it.by_ref() {
        match c {
            '\t' => out.push_str(&"    "[out.len() % 4..]),
            ' ' => out.push(' '),
            c => {
                out.push(c);
                break;
            }
        }
    }
    let mut rest = it.as_str();
    // "-\ttext"
    if let Some(r) = rest.strip_prefix('\t') {
        out.push_str(&"    "[out.len() % 4..]);
        rest = r;
    }
    out + rest
}

/// Title, author and language between two lines of "---" at the very top.
fn front(lines: &mut Vec<String>, out: &mut String) {
    if lines.first().map(|l| l.trim_end()) != Some("---") {
        return;
    }
    let Some(end) = lines.iter().take(200).skip(1).position(|l| matches!(l.trim_end(), "---" | "...")) else { return };
    let fields = &lines[1..=end];
    if !fields.iter().all(|l| l.trim().is_empty() || l.contains(':') || l.starts_with([' ', '-', '#'])) || !fields.iter().any(|l| l.contains(':')) {
        return;
    }
    for l in fields {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = escape(v.trim().trim_matches(['"', '\'', '[', ']']));
        match k.to_lowercase().as_str() {
            "title" => *out += &format!("<title>{v}</title>"),
            "author" | "authors" => *out += &format!("<meta name=author content=\"{v}\">"),
            "lang" | "language" => *out += &format!("<html lang=\"{v}\">"),
            _ => {}
        }
    }
    lines.drain(..end + 2);
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start_matches(' ').len()
}

fn blank(l: &str) -> bool {
    l.trim().is_empty()
}

fn fence(l: &str) -> Option<(char, usize)> {
    let t = l.trim_start_matches(' ');
    let c = t.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = t.chars().take_while(|x| *x == c).count();
    (indent(l) < 4 && n >= 3 && !(c == '`' && t[n..].contains('`'))).then_some((c, n))
}

fn is_rule(l: &str) -> bool {
    let mut it = l.chars().filter(|c| !c.is_whitespace());
    let Some(c) = it.next().filter(|c| matches!(c, '-' | '*' | '_')) else { return false };
    indent(l) < 4 && it.clone().all(|x| x == c) && it.count() >= 2
}

fn heading(l: &str) -> Option<(usize, &str)> {
    let t = l.trim();
    let n = t.bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&n) || indent(l) > 3 || !(t.len() == n || t[n..].starts_with([' ', '\t', '\u{3000}'])) {
        return None;
    }
    let t = t[n..].trim();
    let cut = t.trim_end_matches('#');
    Some((n, if cut.is_empty() || cut.ends_with(' ') { cut.trim_end() } else { t }))
}

/// Sign, number, and where the text of the item starts.
fn item(l: &str) -> Option<(char, u32, usize)> {
    let from = indent(l);
    let t = &l[from..];
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    let sign = t[digits..].chars().next()?;
    let ok = if digits == 0 { matches!(sign, '-' | '+' | '*') } else { digits < 10 && matches!(sign, '.' | ')') };
    let rest = t.get(digits + 1..).filter(|r| ok && (r.is_empty() || r.starts_with(' ')))?;
    let gap = match indent(rest) {
        n @ 1..=4 if !blank(rest) => n,
        _ => 1,
    };
    (!is_rule(l)).then(|| (sign, t[..digits].parse().unwrap_or(0), from + digits + 1 + gap))
}

fn html_block(l: &str) -> bool {
    let t = l.trim_start();
    let Some(r) = t.strip_prefix('<') else { return false };
    if r.starts_with("!--") || r.starts_with('?') || r.starts_with("!D") {
        return true;
    }
    let r = r.strip_prefix('/').unwrap_or(r);
    let name: String = r.chars().take_while(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    matches!(
        name.as_str(),
        "address" | "article" | "aside" | "blockquote" | "body" | "caption" | "center" | "dd" | "details" | "div" | "dl" | "dt" | "fieldset" | "figcaption" | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "head" | "header" | "hr" | "html" | "iframe" | "legend" | "li" | "link" | "main" | "menu" | "nav" | "ol" | "p" | "pre" | "script" | "section" | "style" | "summary" | "table" | "tbody" | "td" | "textarea" | "tfoot" | "th" | "thead" | "title" | "tr" | "ul"
    )
}

fn cells(l: &str) -> Vec<String> {
    let t = l.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let (mut out, mut cur, mut esc, mut code) = (Vec::new(), String::new(), false, false);
    for c in t.chars() {
        match c {
            '|' if esc => {
                cur.pop();
                cur.push('|');
            }
            '|' if !code || !t.contains("`|") => out.push(std::mem::take(&mut cur).trim().to_string()),
            c => cur.push(c),
        }
        code ^= c == '`';
        esc = c == '\\' && !esc;
    }
    if !blank(&cur) {
        out.push(cur.trim().into());
    }
    out
}

/// The line below a table's head: | --- | :-: |
fn aligns(l: &str) -> Option<Vec<&'static str>> {
    if !l.contains('-') || !l.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) || indent(l) > 3 {
        return None;
    }
    cells(l)
        .iter()
        .map(|c| {
            let dashes = c.trim_matches(':');
            (!dashes.is_empty() && dashes.bytes().all(|b| b == b'-')).then_some(match (c.starts_with(':'), c.ends_with(':')) {
                (true, true) => " align=center",
                (false, true) => " align=right",
                _ => "",
            })
        })
        .collect()
}

fn key(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

impl Md {
    /// Takes out "[name]: address" and "[^1]: note", wherever they stand.
    fn definitions(&mut self, lines: Vec<String>) -> Vec<String> {
        let (mut out, mut open) = (Vec::with_capacity(lines.len()), None);
        let mut it = lines.into_iter().peekable();
        while let Some(l) = it.next() {
            match (open, fence(&l)) {
                (None, f @ Some(_)) => open = f,
                (Some((c, n)), Some((d, m))) if c == d && m >= n => open = None,
                _ => {}
            }
            let t = l.trim_start();
            let def = t.strip_prefix('[').filter(|_| open.is_none() && indent(&l) < 4).and_then(|r| r.split_once("]:"));
            let Some((name, rest)) = def.filter(|d| !d.0.is_empty() && !d.0.contains([']', '['])) else {
                out.push(l);
                continue;
            };
            if let Some(n) = name.strip_prefix('^') {
                let mut body = vec![rest.trim().to_string()];
                while let Some(l) = it.peek() {
                    let more = indent(l) >= 2 || !blank(l) && body.last().is_some_and(|b| !b.is_empty()) && !l.starts_with(['[', '#', '>', '-', '*', '`', '|']);
                    if !(blank(l) || more) {
                        break;
                    }
                    let cut = indent(l).min(4);
                    body.push(it.next().unwrap_or_default()[cut..].into());
                }
                self.notes.entry(key(n)).or_insert(body);
                out.push(String::new());
            } else {
                let (to, _) = dest(rest.trim(), usize::MAX).unwrap_or((String::new(), 0));
                if to.is_empty() || name.contains('`') {
                    out.push(l);
                    continue;
                }
                self.links.entry(key(name)).or_insert(to);
            }
        }
        out
    }

    /// Whether a line ends the paragraph before it.
    fn starts(l: &str) -> bool {
        indent(l) < 4 && (heading(l).is_some() || fence(l).is_some() || is_rule(l) || l.trim_start().starts_with('>') || html_block(l) || item(l).is_some_and(|i| (i.1 == 1 || matches!(i.0, '-' | '+' | '*')) && l.len() > i.2))
    }

    fn blocks(&mut self, lines: &[String], out: &mut String, deep: usize) {
        let mut i = 0;
        while i < lines.len() {
            let l = &lines[i];
            if blank(l) {
                i += 1;
            } else if indent(l) >= 4 {
                let from = i;
                while i < lines.len() && (blank(&lines[i]) || indent(&lines[i]) >= 4) {
                    i += 1;
                }
                let code: Vec<&str> = lines[from..i].iter().map(|l| l.get(4..).unwrap_or("")).collect();
                *out += &format!("<pre>\n{}</pre>\n", escape(code.join("\n").trim_end()));
            } else if let Some((c, n)) = fence(l) {
                let from = i + 1;
                i = from;
                while i < lines.len() && !fence(&lines[i]).is_some_and(|f| f.0 == c && f.1 >= n && lines[i].trim().chars().all(|x| x == c)) {
                    i += 1;
                }
                let code: Vec<&str> = lines[from..i].iter().map(|x| &x[indent(x).min(indent(l))..]).collect();
                *out += &format!("<pre>\n{}</pre>\n", escape(&code.join("\n")));
                i += 1;
            } else if let Some((n, t)) = heading(l) {
                self.heading(n, t, out);
                i += 1;
            } else if is_rule(l) {
                *out += "<hr>\n";
                i += 1;
            } else if l.trim_start().starts_with('>') {
                let mut inner = Vec::new();
                while i < lines.len() && !blank(&lines[i]) {
                    match lines[i].trim_start().strip_prefix('>').filter(|_| indent(&lines[i]) < 4) {
                        Some(r) => inner.push(r.strip_prefix(' ').unwrap_or(r).to_string()),
                        // A paragraph may go on without the sign.
                        None if Self::starts(&lines[i]) || inner.last().is_none_or(|l| blank(l) || fence(l).is_some()) => break,
                        None => inner.push(lines[i].clone()),
                    }
                    i += 1;
                }
                // GitHub's boxes: > [!NOTE]
                if let Some(k) = inner.first().and_then(|l| l.trim().strip_prefix("[!")?.strip_suffix(']')).map(str::to_lowercase) {
                    let mut c = k.chars();
                    inner[0] = format!("**{}{}**\n", c.next().unwrap_or(' ').to_uppercase(), c.as_str());
                    inner.insert(1, String::new());
                }
                *out += "<blockquote>";
                self.inner(&inner, out, deep);
                *out += "</blockquote>\n";
            } else if let Some((sign, n, _)) = item(l) {
                let ordered = !matches!(sign, '-' | '+' | '*');
                *out += &if ordered { format!("<ol start={n}>") } else { "<ul>".into() };
                let base = indent(l);
                while let Some((_, _, w)) = lines.get(i).and_then(|l| item(l)).filter(|x| x.0 == sign) {
                    let mut inner = vec![lines[i].get(w..).unwrap_or("").to_string()];
                    i += 1;
                    while i < lines.len() {
                        let l = &lines[i];
                        let d = indent(l);
                        if blank(l) {
                            // Two steps on, it must be clear that the item goes on.
                            let next = lines[i..].iter().find(|l| !blank(l));
                            if next.is_none_or(|n| indent(n) < w.min(base + 2) && !(indent(n) >= w)) {
                                break;
                            }
                            inner.push(String::new());
                        } else if d >= w {
                            inner.push(l[w..].into());
                        } else if d >= base + 2 && (item(l).is_some() || inner.last().is_some_and(|l| blank(l))) {
                            inner.push(l[d..].into());
                        } else if item(l).is_none() && !Self::starts(l) && !inner.last().is_some_and(|l| blank(l)) {
                            inner.push(l.trim_start().into());
                        } else {
                            break;
                        }
                        i += 1;
                    }
                    for (task, sign) in [("[ ] ", "☐ "), ("[x] ", "☑ "), ("[X] ", "☑ ")] {
                        if let Some(r) = inner[0].trim_start().strip_prefix(task) {
                            inner[0] = format!("{sign}{r}");
                        }
                    }
                    *out += "<li>";
                    self.inner(&inner, out, deep);
                    *out += "</li>\n";
                    // Empty lines between two items.
                    let next = lines[i..].iter().position(|l| !blank(l)).map_or(lines.len(), |n| i + n);
                    if lines.get(next).is_some_and(|l| indent(l) < base + 2 && item(l).is_some_and(|x| x.0 == sign)) {
                        i = next;
                    }
                }
                *out += if ordered { "</ol>\n" } else { "</ul>\n" };
            } else if html_block(l) {
                let t = l.trim_start().to_lowercase();
                let end = ["pre", "script", "style", "textarea"].iter().find(|n| t.starts_with(&format!("<{n}"))).map(|n| format!("</{n}>")).or(t.starts_with("<!--").then(|| "-->".into()));
                while i < lines.len() {
                    let l = &lines[i];
                    if end.is_none() && blank(l) {
                        break;
                    }
                    *out += l;
                    out.push('\n');
                    i += 1;
                    if end.as_ref().is_some_and(|e| l.to_lowercase().contains(e.as_str())) {
                        break;
                    }
                }
            } else if let Some(a) = lines.get(i + 1).and_then(|n| aligns(n)).filter(|a| l.contains('|') && cells(l).len() == a.len()) {
                *out += "<table>";
                let mut kind = "th";
                while i < lines.len() && !blank(&lines[i]) && (kind == "th" || !Self::starts(&lines[i])) {
                    let row = cells(&lines[i]);
                    *out += if kind == "th" { "<thead><tr>" } else { "<tr>" };
                    for (n, align) in a.iter().enumerate() {
                        let t = self.inline(row.get(n).map_or("", |c| c));
                        *out += &format!("<{kind}{align}>{t}</{kind}>");
                    }
                    *out += if kind == "th" { "</tr></thead>\n" } else { "</tr>\n" };
                    i += if kind == "th" { 2 } else { 1 };
                    kind = "td";
                }
                *out += "</table>\n";
            } else {
                let from = i;
                i += 1;
                let mut level = 0;
                while i < lines.len() && !blank(&lines[i]) {
                    let t = lines[i].trim();
                    if indent(&lines[i]) < 4 && (t.bytes().all(|b| b == b'=') || t.bytes().all(|b| b == b'-') && t.len() > 1) {
                        level = if t.starts_with('=') { 1 } else { 2 };
                        break;
                    }
                    if Self::starts(&lines[i]) {
                        break;
                    }
                    i += 1;
                }
                let text = lines[from..i].iter().map(|l| l.trim_start_matches(' ')).collect::<Vec<_>>().join("\n");
                if level > 0 {
                    self.heading(level, &text, out);
                    i += 1;
                } else if !matches!(text.trim().to_lowercase().as_str(), "[toc]" | "[[toc]]" | "[[_toc_]]" | "\\newpage" | "\\pagebreak") {
                    *out += &format!("<p>{}</p>\n", self.inline(text.trim_end()));
                } else if text.contains('\\') {
                    *out += "<br style=\"page-break-before:always\">";
                }
            }
        }
    }

    fn inner(&mut self, lines: &[String], out: &mut String, deep: usize) {
        if deep < DEEPEST {
            self.blocks(lines, out, deep + 1);
        } else {
            *out += &escape(&lines.join("\n"));
        }
    }

    fn heading(&mut self, n: usize, t: &str, out: &mut String) {
        let (t, own) = match t.strip_suffix('}').and_then(|r| r.rsplit_once("{#")) {
            Some((t, id)) => (t.trim_end(), id),
            None => (t, ""),
        };
        let shown = self.inline(t);
        // As GitHub names them, for links within the file.
        let mut id = own.to_string();
        if id.is_empty() {
            let mut tag = false;
            id = crate::books::xml::unescape(&shown.chars().filter(|c| {
                let keep = !tag && *c != '<';
                tag = (tag || *c == '<') && *c != '>';
                keep
            }).collect::<String>());
            id = id.trim().to_lowercase().chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_')).map(|c| if c == ' ' { '-' } else { c }).collect();
        }
        let seen = self.ids.entry(id.clone()).or_default();
        *seen += 1;
        if *seen > 1 {
            id = format!("{id}-{}", *seen - 1);
        }
        *out += &format!("<h{n} id=\"{}\">{shown}</h{n}>\n", escape(&id));
    }

    fn inline(&mut self, s: &str) -> String {
        let mut line = Line { md: self, s, nodes: Vec::new(), delims: Vec::new(), brackets: Vec::new(), autos: Vec::new() };
        line.read();
        line.emphasis(0);
        for d in &line.delims {
            line.nodes[d.node] = format!("{}{}{}", d.closes, d.sign.to_string().repeat(d.n), d.opens);
        }
        line.nodes.concat()
    }
}

/// An address at the start of `s`, and how long it was written.
fn dest(s: &str, most: usize) -> Option<(String, usize)> {
    if let Some(r) = s.strip_prefix('<') {
        let end = r.find(['>', '\n']).filter(|e| r[*e..].starts_with('>'))?;
        return Some((r[..end].into(), end + 2));
    }
    let (mut deep, mut esc) = (0, false);
    let most = if s.starts_with("data:") { usize::MAX } else { most };
    for (i, c) in s.char_indices() {
        if i > most {
            return None;
        }
        match c {
            _ if esc => {
                esc = false;
                continue;
            }
            '\\' => esc = true,
            '(' => deep += 1,
            ')' if deep == 0 => return Some((unslash(&s[..i]), i)),
            ')' => deep -= 1,
            c if c.is_whitespace() => return Some((unslash(&s[..i]), i)),
            _ => {}
        }
    }
    Some((unslash(s), s.len()))
}

fn unslash(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' || !it.peek().is_some_and(char::is_ascii_punctuation) {
            out.push(c);
        } else {
            out.extend(it.next());
        }
    }
    out
}

struct Delim {
    node: usize,
    sign: char,
    n: usize,
    open: bool,
    close: bool,
    opens: String,
    closes: String,
}

struct Bracket {
    node: usize,
    delim: usize,
    /// Where its text starts.
    at: usize,
    image: bool,
    /// Links don't go in links.
    live: bool,
}

struct Line<'a> {
    md: &'a mut Md,
    s: &'a str,
    nodes: Vec<String>,
    delims: Vec<Delim>,
    brackets: Vec<Bracket>,
    /// Bare addresses that were made links, and what they were.
    autos: Vec<(usize, String)>,
}

impl Line<'_> {
    fn put(&mut self, c: &str) {
        self.nodes.push(c.into());
    }

    fn read(&mut self) {
        let s = self.s;
        let mut text = String::new();
        let mut i = 0;
        // Searches that came to nothing, so they aren't done again for every sign.
        let (mut no_code, mut no_tag) = (HashSet::new(), false);
        while let Some(c) = s[i..].chars().next() {
            let r = &s[i..];
            let before = s[..i].chars().next_back();
            let plain = match c {
                '\\' => {
                    let n = r[1..].chars().next();
                    match n {
                        Some('\n') => {
                            text += "<br>";
                            i += 2;
                        }
                        Some(n) if n.is_ascii_punctuation() => {
                            text += &escape(&n.to_string());
                            i += 2;
                        }
                        _ => {
                            text.push('\\');
                            i += 1;
                        }
                    }
                    false
                }
                '\n' => {
                    if text.ends_with("  ") {
                        text.truncate(text.trim_end().len());
                        text += "<br>";
                    } else {
                        text.push('\n');
                    }
                    i += 1;
                    false
                }
                '`' => {
                    let n = r.bytes().take_while(|b| *b == b'`').count();
                    let end = if no_code.contains(&n) { None } else { ticks(&r[n..], n) };
                    match end {
                        Some(e) => {
                            let code = r[n..n + e].replace('\n', " ");
                            let cut = code.len() > 2 && code.starts_with(' ') && code.ends_with(' ') && !blank(&code);
                            text += &format!("<code>{}</code>", escape(if cut { &code[1..code.len() - 1] } else { &code }));
                            i += n + e + n;
                        }
                        None => {
                            no_code.insert(n);
                            text += &r[..n];
                            i += n;
                        }
                    }
                    false
                }
                '<' if !no_tag => match r[1..].find(['<', '>']).map(|e| e + 1) {
                    None => {
                        no_tag = true;
                        true
                    }
                    Some(e) => {
                        let inner = &r[1..e];
                        if inner.starts_with("!--") {
                            i += r.find("-->").map_or(r.len(), |e| e + 3);
                            false
                        } else if !r[e..].starts_with('>') {
                            true
                        } else if inner.len() < 2000 && !inner.contains([' ', '\n']) && (inner.contains("://") || inner.starts_with("mailto:") || inner.contains('@') && !inner.contains('/')) {
                            let to = if inner.contains(':') { inner.into() } else { format!("mailto:{inner}") };
                            self.nodes.push(std::mem::take(&mut text));
                            self.autos.push((self.nodes.len(), escape(inner)));
                            self.nodes.push(format!("<a href=\"{}\">{}</a>", escape(&to), escape(inner)));
                            i += e + 1;
                            false
                        } else if is_tag(inner) {
                            // HTML, passed on as it is.
                            text += &r[..=e];
                            i += e + 1;
                            false
                        } else {
                            true
                        }
                    }
                },
                '*' | '_' | '~' if self.delims.len() < 20_000 => {
                    let n = r.bytes().take_while(|b| *b == c as u8).count();
                    let after = r[n..].chars().next();
                    let space = |c: Option<char>| c.is_none_or(char::is_whitespace);
                    let punct = |c: Option<char>| c.is_some_and(|c| c.is_ascii_punctuation() || !c.is_alphanumeric() && !c.is_whitespace());
                    // Japanese has no spaces to tell by.
                    let cjk = |c: Option<char>| c.is_some_and(wide);
                    let left = !space(after) && (!punct(after) || space(before) || punct(before) || cjk(before));
                    let right = !space(before) && (!punct(before) || space(after) || punct(after) || cjk(after));
                    let (open, close) = if c == '_' { (left && (!right || punct(before)), right && (!left || punct(after))) } else { (left, right) };
                    if c == '~' && n > 2 {
                        text += &r[..n];
                    } else {
                        self.nodes.push(std::mem::take(&mut text));
                        self.delims.push(Delim { node: self.nodes.len(), sign: c, n, open, close, opens: String::new(), closes: String::new() });
                        self.put("");
                    }
                    i += n;
                    false
                }
                '!' if r.starts_with("![") => {
                    self.nodes.push(std::mem::take(&mut text));
                    self.brackets.push(Bracket { node: self.nodes.len(), delim: self.delims.len(), at: i + 2, image: true, live: true });
                    self.put("![");
                    i += 2;
                    false
                }
                '[' => {
                    if let Some(end) = r[..r.floor_char_boundary(200)].find(']').filter(|_| r.starts_with("[^")) {
                        let k = key(&r[2..end]);
                        if self.md.notes.contains_key(&k) {
                            let n = self.md.used.iter().position(|u| *u == k).unwrap_or_else(|| {
                                self.md.used.push(k);
                                self.md.used.len() - 1
                            });
                            text += &format!("<a href=\"#md-note-{n}\" role=doc-noteref>{}</a>", n + 1);
                            i += end + 1;
                            continue;
                        }
                    }
                    self.nodes.push(std::mem::take(&mut text));
                    self.brackets.push(Bracket { node: self.nodes.len(), delim: self.delims.len(), at: i + 1, image: false, live: true });
                    self.put("[");
                    i += 1;
                    false
                }
                ']' => {
                    self.nodes.push(std::mem::take(&mut text));
                    i += 1;
                    if let Some(b) = self.brackets.pop() {
                        match self.target(i, b.at).filter(|_| b.live) {
                            Some((to, len)) => {
                                self.link(b, &to, i - 1);
                                i += len;
                            }
                            None => self.put("]"),
                        }
                    } else {
                        self.put("]");
                    }
                    false
                }
                'h' | 'w' if before.is_none_or(|c| !c.is_alphanumeric()) && (r.starts_with("http://") || r.starts_with("https://") || r.starts_with("www.")) => {
                    let mut e = r.find(|c: char| c.is_whitespace() || matches!(c, '<' | '"' | '`' | ']') || wide(c)).unwrap_or(r.len());
                    loop {
                        let u = &r[..e];
                        let cut = u.ends_with(['?', '!', '.', ',', ':', ';', '*', '_', '~', '\'']) || u.ends_with(')') && u.matches(')').count() > u.matches('(').count();
                        if !cut || e == 0 {
                            break;
                        }
                        e -= 1;
                        if u.len() - e > 100 {
                            break;
                        }
                    }
                    if e > 8 {
                        let u = escape(&r[..e]);
                        self.nodes.push(std::mem::take(&mut text));
                        self.autos.push((self.nodes.len(), u.clone()));
                        self.nodes.push(format!("<a href=\"{u}\">{u}</a>"));
                        i += e;
                    }
                    e <= 8
                }
                _ => true,
            };
            if plain {
                match c {
                    '<' => text += "&lt;",
                    '>' => text += "&gt;",
                    '&' => {
                        let n = r[1..].bytes().take(32).take_while(|b| b.is_ascii_alphanumeric() || *b == b'#').count();
                        text += if n > 1 && r[1 + n..].starts_with(';') { "&" } else { "&amp;" };
                    }
                    c => text.push(c),
                }
                i += c.len_utf8();
            }
        }
        self.nodes.push(text);
    }

    /// What follows a "]": (address), [name] or nothing. `from` is where its own text starts.
    fn target(&self, i: usize, from: usize) -> Option<(String, usize)> {
        let r = &self.s[i..];
        let find = |k: &str| self.md.links.get(&key(k)).cloned();
        if let Some(t) = r.strip_prefix('(') {
            let lead = t.len() - t.trim_start().len();
            if let Some((to, n)) = dest(&t[lead..], 4000) {
                let after = &t[lead + n..];
                let mut end = after.trim_start();
                if let Some(q) = end.chars().next().filter(|q| matches!(q, '"' | '\'' | '(')) {
                    let close = if q == '(' { ')' } else { q };
                    end = end[1..end.floor_char_boundary(4000)].find(close).map_or("", |e| end[e + 2..].trim_start());
                }
                if end.starts_with(')') {
                    return Some((to, r.len() - end.len() + 1));
                }
            }
        }
        let own = self.s.get(from..i - 1).filter(|t| t.len() < 1000)?;
        if let Some(t) = r.strip_prefix('[') {
            if let Some(e) = t[..t.floor_char_boundary(1000)].find(']') {
                return find(if e == 0 { own } else { &t[..e] }).map(|l| (l, e + 2));
            }
        }
        find(own).map(|l| (l, 0))
    }

    fn link(&mut self, b: Bracket, to: &str, end: usize) {
        if b.image {
            self.nodes.truncate(b.node);
            self.delims.truncate(b.delim);
            self.autos.retain(|a| a.0 < b.node);
            let alt: String = self.s[b.at..end].chars().filter(|c| !matches!(c, '*' | '`' | '[' | ']')).collect();
            return self.nodes.push(format!("<img src=\"{}\" alt=\"{}\">", escape(to), escape(&alt)));
        }
        self.emphasis(b.delim);
        for d in self.delims.drain(b.delim..) {
            self.nodes[d.node] = format!("{}{}{}", d.closes, d.sign.to_string().repeat(d.n), d.opens);
        }
        while let Some((n, t)) = self.autos.pop_if(|a| a.0 > b.node) {
            self.nodes[n] = t;
        }
        self.nodes[b.node] = format!("<a href=\"{}\">", escape(to));
        self.put("</a>");
        self.brackets.iter_mut().filter(|b| !b.image).for_each(|b| b.live = false);
    }

    /// Pairs up the stars and lines, the way CommonMark says.
    fn emphasis(&mut self, from: usize) {
        let mut floor: HashMap<(char, bool, usize), usize> = HashMap::new();
        let mut c = from;
        while c < self.delims.len() {
            if !self.delims[c].close || self.delims[c].n == 0 {
                c += 1;
                continue;
            }
            let d = &self.delims[c];
            let k = (d.sign, d.open, d.n % 3);
            let low = floor.get(&k).copied().unwrap_or(from);
            let found = (low..c).rev().find(|o| {
                let o = &self.delims[*o];
                let odd = (o.close || d.open) && (o.n + d.n) % 3 == 0 && !(o.n % 3 == 0 && d.n % 3 == 0);
                o.sign == d.sign && o.open && o.n > 0 && if d.sign == '~' { o.n == d.n } else { !odd }
            });
            let Some(o) = found else {
                floor.insert(k, c);
                c += 1;
                continue;
            };
            let n = self.delims[o].n.min(self.delims[c].n).min(2);
            let tag = match (self.delims[c].sign, n) {
                ('~', _) => "s",
                (_, 2) => "strong",
                _ => "em",
            };
            // What lies between can't pair up with anything outside any more.
            self.delims[o + 1..c].iter_mut().for_each(|d| (d.open, d.close) = (false, false));
            let a = &mut self.delims[o];
            a.n -= n;
            a.opens.insert_str(0, &format!("<{tag}>"));
            let z = &mut self.delims[c];
            z.n -= n;
            z.closes += &format!("</{tag}>");
        }
    }
}

fn is_tag(s: &str) -> bool {
    let name = s.trim_start_matches('/');
    let cut = name.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(name.len());
    let rest = &name[cut..];
    cut > 0 && name.starts_with(|c: char| c.is_ascii_alphabetic()) && (rest.is_empty() || rest.starts_with([' ', '\n', '/'])) && (rest.contains('=') || rest.chars().all(|c| c.is_ascii_alphanumeric() || " \n/-_".contains(c)))
}

/// The next run of exactly so many `.
fn ticks(s: &str, n: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while let Some(at) = s[i..].find('`') {
        i += at;
        let run = b[i..].iter().take_while(|c| **c == b'`').count();
        if run == n {
            return Some(i);
        }
        i += run;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> String {
        to_html(s).replace('\n', "")
    }

    #[test]
    fn lines() {
        assert_eq!(t("a *b* **c** ***d*** _e_ f_g_h ~~i~~ `j<` \\*k\\* l  \nm"), "<p>a <em>b</em> <strong>c</strong> <em><strong>d</strong></em> <em>e</em> f_g_h <s>i</s> <code>j&lt;</code> *k* l<br>m</p>");
        assert_eq!(t("**日本語。**です 2 * 3 * 4 **a"), "<p><strong>日本語。</strong>です 2 * 3 * 4 **a</p>");
        assert_eq!(t("[a *b*](http://x/(y) \"t\") [c][d] [d] [e] ![i](data:x) <http://z> https://w.x/y.\n\n[d]: /dd 'x'"), "<p><a href=\"http://x/(y)\">a <em>b</em></a> <a href=\"/dd\">c</a> <a href=\"/dd\">d</a> [e] <img src=\"data:x\" alt=\"i\"> <a href=\"http://z\">http://z</a> <a href=\"https://w.x/y\">https://w.x/y</a>.</p>");
        assert_eq!(t("[https://a.b/c](https://d.e) 1 < 2 & &amp; <b>x</b>"), "<p><a href=\"https://d.e\">https://a.b/c</a> 1 &lt; 2 &amp; &amp; <b>x</b></p>");
    }

    #[test]
    fn blocks() {
        assert_eq!(t("# A b!\n\nB\n===\n\n```rust\nx < y\n```\n\n    code\n\n---\n> q\nlazy\n\n***"), "<h1 id=\"a-b\">A b!</h1><h1 id=\"b\">B</h1><pre>x &lt; y</pre><pre>code</pre><hr><blockquote><p>qlazy</p></blockquote><hr>");
        assert_eq!(t("- a\n- b\n  - c\n\n  more\n- [x] d\n\n3. e\n4. f\n  - g\n\nh"), "<ul><li><p>a</p></li><li><p>b</p><ul><li><p>c</p></li></ul><p>more</p></li><li><p>☑ d</p></li></ul><ol start=3><li><p>e</p></li><li><p>f</p><ul><li><p>g</p></li></ul></li></ol><p>h</p>");
        assert_eq!(t("|a|b|\n|--|-:|\n|1|x\\|y|\n\nc"), "<table><thead><tr><th>a</th><th align=right>b</th></tr></thead><tr><td>1</td><td align=right>x|y</td></tr></table><p>c</p>");
        assert_eq!(t("a[^1]\n\n[^1]: note\n    more\n\nb"), "<p>a<a href=\"#md-note-0\" role=doc-noteref>1</a></p><p>b</p><div class=footnotes><ol><li id=\"md-note-0\"><p>notemore</p></li></ol></div>");
        assert_eq!(t("---\ntitle: \"T\"\n---\nx"), "<title>T</title><p>x</p>");
        assert_eq!(t("<div>\n*a*\n</div>\n\nb"), "<div>*a*</div><p>b</p>");
    }

    #[test]
    fn bad_ones() {
        for bad in ["", "[", "]", "[](", "![", "`", "<", "\\", "|", "-", ">", "#", "[^", "[a]:", "1.", "---", "---\na:b", "*", "[^a]: x[^a]\n\n[^a]", "```", "é`é", "<é>", "\t\t", "-\t", "[a][", "[a](<"] {
            to_html(bad);
            to_html(&format!("- > {bad}\n  {bad}{bad}"));
        }
        for piece in ["*", "*a", "**a *b", "[", "[a](", "![a][", "`", "`a", "<a ", "_a_", "> ", "- ", "~~a", "http://a", "[]", "|", "1. ", "\\", "<a@b>", "[a](b) ", "a*_"] {
            to_html(&piece.repeat(30_000));
            to_html(&(piece.to_string() + "\n").repeat(5_000));
        }
    }
}
