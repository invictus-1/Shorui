//! Excel: a heading and a table per sheet, with numbers and dates the way Excel shows them.

use crate::words::tr;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{Rel, Seen, chart, each, exact, fresh, linked, piece, points, rels, text};
use crate::{
    books::{xml::El, zip::Zip},
    convert::{
        doc::*,
        from_text::parts::{self, DAMAGED, LARGE, MOST_CELLS, MOST_COLUMNS},
    },
};

/// Cells by their place, until it's known which rows and columns are in use.
#[derive(Default)]
pub(super) struct Grid {
    cells: BTreeMap<(u32, u32), (Vec<Block>, bool)>,
    /// First row and column, last row and column.
    pub merges: Vec<(u32, u32, u32, u32)>,
    pub hidden_columns: HashSet<u32>,
    /// Those with something in them.
    pub hidden_rows: HashSet<u32>,
}

impl Grid {
    pub fn put(&mut self, row: u32, column: u32, blocks: Vec<Block>, number: bool) {
        self.cells.insert((row, column), (blocks, number));
    }

    /// Puts in what a cell shows, with its looks and where it links to.
    pub fn show(&mut self, at: (u32, u32), shown: &str, number: bool, f: Option<&Format>, link: Option<&String>, cells: &mut usize) -> Result<(), String> {
        if shown.trim().is_empty() {
            return Ok(());
        }
        *cells += 1 + shown.len() / 200;
        if *cells > MOST_CELLS {
            return Err(tr(LARGE).into());
        }
        let align = f.and_then(|f| f.align).unwrap_or(if number { Align::End } else { Align::Start });
        let mut cell = parts::cell(shown.trim_end(), f.map(|f| f.style).unwrap_or_default(), align);
        if let (Some(to), Some(Block::Para(t, _))) = (link, cell.blocks.first_mut()) {
            *t = vec![Inline::Link(to.clone(), std::mem::take(t))];
        }
        self.put(at.0, at.1, cell.blocks, number);
        Ok(())
    }

    /// The table, without empty edges. Several empty rows become one, empty columns go. `hidden` counts
    /// what isn't shown.
    pub fn done(mut self, hidden: &mut [usize; 3]) -> Option<Block> {
        hidden[0] += self.hidden_rows.len();
        hidden[1] += self.cells.keys().map(|k| k.1).filter(|c| self.hidden_columns.contains(c)).collect::<HashSet<_>>().len();
        // What is covered isn't shown.
        let mut spans: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
        for (r, c, r2, c2) in self.merges.iter().take(200_000).copied() {
            if self.cells.contains_key(&(r, c)) && r2 >= r && c2 >= c {
                spans.insert((r, c), (r2, c2));
            }
        }
        // A sheet that is one big merged cell has few cells in it, so this goes by those.
        let mut tops: BTreeMap<u32, Vec<(u32, u32, u32, u32)>> = BTreeMap::new();
        spans.iter().for_each(|((r, c), (r2, c2))| tops.entry(*r).or_default().push((*r, *c, *r2, *c2)));
        let mut open: Vec<(u32, u32, u32, u32)> = Vec::new();
        let (mut row, mut covered) = (None, Vec::new());
        for (r, c) in self.cells.keys() {
            if row != Some(*r) {
                open.extend(tops.range(row.map_or(0, |r| r + 1)..=*r).flat_map(|t| t.1.iter().copied()));
                open.retain(|m| m.2 >= *r);
                row = Some(*r);
            }
            if open.iter().any(|m| (m.0, m.1) != (*r, *c) && (m.1..=m.3).contains(c)) {
                covered.push((*r, *c));
            }
        }
        covered.iter().for_each(|k| drop(self.cells.remove(k)));
        self.cells.retain(|k, _| !self.hidden_columns.contains(&k.1));

        let used: BTreeSet<u32> = self.cells.keys().map(|k| k.0).collect();
        let columns: Vec<u32> = self.cells.keys().map(|k| k.1).collect::<BTreeSet<u32>>().into_iter().take(MOST_COLUMNS).collect();
        let mut rows: Vec<(u32, bool)> = Vec::new();
        for r in used {
            if rows.last().is_some_and(|l| l.0 + 1 < r) {
                rows.push((r - 1, true));
            }
            rows.push((r, false));
        }
        if columns.is_empty() {
            return None;
        }
        let first: Vec<bool> = columns.iter().filter_map(|c| self.cells.get(&(rows[0].0, *c))).map(|c| !c.1).collect();
        let head = (rows.len() > 1 && !rows[1].1 && first.len() * 3 > columns.len() * 2 && first.iter().all(|t| *t) && columns.len() > 1) as usize;
        let mut t = Table { head, rows: Vec::with_capacity(rows.len()) };
        // How many more rows each column is covered.
        let mut over = vec![0u32; columns.len()];
        for (r, _) in &rows {
            let (mut row, mut x) = (Vec::new(), 0);
            while x < columns.len() {
                if over[x] > 0 {
                    over[x] -= 1;
                    x += 1;
                    continue;
                }
                let at = (*r, columns[x]);
                let (r2, c2) = spans.get(&at).copied().unwrap_or(at);
                let across = columns[x..].iter().zip(&over[x..]).take_while(|(c, o)| **c <= c2 && **o == 0).count().max(1);
                let down = rows[rows.partition_point(|q| q.0 < *r)..].partition_point(|q| q.0 <= r2).clamp(1, 60_000);
                over[x..x + across].fill(down as u32 - 1);
                let blocks = self.cells.remove(&at).map(|c| c.0).unwrap_or_default();
                row.push(Cell { blocks, across: across as u16, down: down as u16 });
                x += across;
            }
            t.rows.push(row);
        }
        Some(Block::Table(t))
    }
}

#[derive(Clone, Default)]
pub(super) struct Format {
    pub code: String,
    pub style: Style,
    pub align: Option<Align>,
}

pub fn read(zip: &Zip, main: &str) -> Result<Doc, String> {
    let x = zip.read_xml(main).ok_or(tr(DAMAGED))?;
    let links = rels(zip, main);
    let part = |kind: &str| links.values().find(|r| r.kind == kind).map(|r| r.target.clone());
    let late = x.find("workbookPr").and_then(|p| p.attr("date1904")).is_some_and(|d| d == "1" || d == "true");
    let mut shared: Vec<String> = Vec::new();
    if let Some(p) = part("sharedStrings").filter(|p| zip.size(p) > 0) {
        each(&text(zip, &p)?, "sst", &mut |_, s| {
            shared.push(string(&piece(s)));
            Ok(true)
        })?;
    }
    let formats = part("styles").and_then(|p| zip.read_xml(&p)).map(|s| formats(&s)).unwrap_or_default();
    let mut doc = Doc::default();
    let (mut cells, mut seen) = (0, Seen::new());
    for s in x.all("sheet").into_iter().take(5000) {
        if s.attr("state").is_some_and(|s| s != "visible") {
            doc.hidden[2] += 1;
            continue;
        }
        let Some(r) = s.attrs.iter().filter(|a| a.0 == "id").find_map(|a| links.get(&a.1)).filter(|r| r.kind == "worksheet") else { continue };
        let at = doc.blocks.len();
        let table = sheet(&text(zip, &r.target)?, &rels(zip, &r.target), &shared, &formats, late, &mut cells, &mut doc.hidden)?;
        doc.blocks.extend(table);
        drawings(zip, &r.target, &mut doc, &mut seen);
        // Excel used to give everyone two empty ones.
        if doc.blocks.len() > at {
            doc.blocks.insert(at, Block::Heading(1, vec![Inline::Text(s.attr("name").unwrap_or("").into(), Style::default())]));
        }
    }
    Ok(doc)
}

/// Pictures and charts that lie on a sheet.
fn drawings(zip: &Zip, sheet: &str, doc: &mut Doc, seen: &mut Seen) {
    for d in rels(zip, sheet).into_values().filter(|r| r.kind == "drawing") {
        let Some(x) = zip.read_xml(&d.target) else { continue };
        let links: HashMap<String, Rel> = rels(zip, &d.target);
        for p in x.all("pic") {
            let Some(picture) = p.find("blip").and_then(|b| linked(zip, &links, b.attr("embed")?, doc, seen)) else { continue };
            let alt = p.find("cNvPr").and_then(|c| c.attr("descr")).unwrap_or("").into();
            let width = points(p.find("ext").and_then(|e| e.attr("cx")));
            doc.blocks.push(Block::Picture(Shown { picture, alt, width }));
        }
        for c in x.all("chart") {
            if let Some(r) = c.attr("id").and_then(|i| links.get(i)).filter(|r| !r.outside && fresh(&r.target, seen)) {
                doc.blocks.append(&mut chart(zip, &r.target));
            }
        }
    }
}

/// Text in one piece or several, without the furigana that Excel keeps beside it.
fn string(e: &El) -> String {
    let mut out = String::new();
    for k in e.els() {
        match k.name.as_str() {
            "t" => exact(k, &mut out),
            "r" => k.els().filter(|t| t.name == "t").for_each(|t| exact(t, &mut out)),
            _ => {}
        }
    }
    if out.contains("_x") {
        // _x000D_ stands for a sign that XML doesn't allow.
        let mut s = String::new();
        let mut rest = out.as_str();
        while let Some(i) = rest.find("_x") {
            s += &rest[..i];
            let code = rest.get(i + 2..i + 7).filter(|c| c.ends_with('_')).and_then(|c| u32::from_str_radix(&c[..4], 16).ok());
            match code {
                Some(c) => {
                    s.extend(char::from_u32(c).filter(|c| *c != '\r'));
                    rest = &rest[i + 7..];
                }
                None => {
                    s += "_x";
                    rest = &rest[i + 2..];
                }
            }
        }
        out = s + rest;
    }
    out.replace("\r\n", "\n")
}

fn formats(x: &El) -> Vec<Format> {
    let own: HashMap<&str, &str> = x.all("numFmt").iter().filter_map(|n| Some((n.attr("numFmtId")?, n.attr("formatCode")?))).collect();
    let fonts: Vec<Style> = x.find("fonts").map(|f| f.els().map(|f| Style { bold: f.child("b").is_some_and(super::on), italic: f.child("i").is_some_and(super::on), strike: f.child("strike").is_some_and(super::on), ..Default::default() }).collect()).unwrap_or_default();
    let Some(xfs) = x.find("cellXfs") else { return Vec::new() };
    xfs.els()
        .map(|f| {
            let id = f.attr("numFmtId").unwrap_or("0");
            let code = own.get(id).map(|c| c.to_string()).unwrap_or_else(|| built_in(id.parse().unwrap_or(0)).into());
            let style = f.attr("fontId").and_then(|i| fonts.get(i.parse::<usize>().ok()?)).copied().unwrap_or_default();
            let align = f.child("alignment").and_then(|a| a.attr("horizontal")).and_then(|h| match h {
                "center" | "centerContinuous" => Some(Align::Center),
                "right" => Some(Align::End),
                "left" => Some(Align::Start),
                _ => None,
            });
            Format { code, style, align }
        })
        .collect()
}

/// Formats that every file knows without naming them. Where they go by the country, it's the year
/// first, which nobody reads wrong.
pub(super) fn built_in(id: u32) -> &'static str {
    match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 | 6 => "$#,##0;-$#,##0",
        7 | 8 => "$#,##0.00;-$#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "yyyy-mm-dd",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "yyyy-mm-dd hh:mm",
        27 | 36 | 50 | 57 => "[$-411]ge.m.d",
        28 | 29 | 51 | 54 | 58 => "[$-411]ggge\"年\"m\"月\"d\"日\"",
        30 => "m/d/yy",
        31 => "yyyy\"年\"m\"月\"d\"日\"",
        32 => "h\"時\"mm\"分\"",
        33 => "h\"時\"mm\"分\"ss\"秒\"",
        34 | 52 | 55 => "yyyy\"年\"m\"月\"",
        35 | 53 | 56 => "m\"月\"d\"日\"",
        37 | 38 => "#,##0;(#,##0)",
        39 | 40 => "#,##0.00;(#,##0.00)",
        41 | 42 => "#,##0;-#,##0;\"-\"",
        43 | 44 => "#,##0.00;-#,##0.00;\"-\"",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => "General",
    }
}

/// "B12" as row and column, counted from 0.
fn place(s: &str) -> Option<(u32, u32)> {
    let s = s.trim_start_matches('$');
    let cut = s.find(|c: char| !c.is_ascii_alphabetic())?;
    let column = s[..cut].bytes().try_fold(0u32, |n, b| n.checked_mul(26)?.checked_add((b.to_ascii_uppercase() - b'A') as u32 + 1))?;
    let row: u32 = s[cut..].trim_start_matches('$').parse().ok()?;
    Some((row.checked_sub(1)?, column.checked_sub(1)?)).filter(|p| p.0 < 2_000_000 && p.1 < 20_000)
}

fn area(s: &str) -> Option<(u32, u32, u32, u32)> {
    let (a, b) = s.split_once(':').unwrap_or((s, s));
    let ((r, c), (r2, c2)) = (place(a)?, place(b)?);
    Some((r, c, r2, c2))
}

fn sheet(xml: &str, links: &HashMap<String, Rel>, shared: &[String], formats: &[Format], late: bool, cells: &mut usize, hidden: &mut [usize; 3]) -> Result<Option<Block>, String> {
    let mut g = Grid::default();
    let mut web: HashMap<(u32, u32), String> = HashMap::new();
    // Hidden rows, merged cells and links come before or after the cells.
    each(xml, "worksheet", &mut |name, s| {
        match name {
            "cols" => {
                for c in piece(s).els().filter(|c| c.attr("hidden").is_some_and(|h| h == "1" || h == "true")) {
                    let n = |k: &str| c.attr(k).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
                    g.hidden_columns.extend(n("min").saturating_sub(1)..n("max").min(20_000));
                }
            }
            "mergeCells" => g.merges.extend(piece(s).els().filter_map(|m| area(m.attr("ref")?))),
            "hyperlinks" => {
                for h in piece(s).els().take(200_000) {
                    if let (Some(a), Some(r)) = (h.attr("ref").and_then(area), h.attr("id").and_then(|i| links.get(i)).filter(|r| r.outside)) {
                        web.insert((a.0, a.1), r.target.clone());
                    }
                }
            }
            _ => {}
        }
        Ok(true)
    })?;
    let mut next = 0;
    each(xml, "sheetData", &mut |_, s| {
        let r = piece(s);
        let row = r.attr("r").and_then(|n| n.parse::<u32>().ok()).and_then(|n| n.checked_sub(1)).unwrap_or(next);
        next = row.saturating_add(1);
        if r.attr("hidden").is_some_and(|h| h == "1" || h == "true") {
            if r.els().any(|c| c.child("v").or(c.child("is")).is_some()) {
                g.hidden_rows.insert(row);
            }
            return Ok(true);
        }
        let mut column = 0;
        for c in r.els().filter(|c| c.name == "c") {
            let at = c.attr("r").and_then(place).map_or(column, |p| p.1);
            column = at + 1;
            let raw = c.child("v").map(|v| {
                let mut s = String::new();
                exact(v, &mut s);
                s
            });
            let f = c.attr("s").and_then(|s| formats.get(s.parse::<usize>().ok()?));
            let code = f.map_or("General", |f| &f.code);
            let (shown, number) = match (c.attr("t").unwrap_or("n"), raw) {
                ("s", Some(v)) => (v.trim().parse::<usize>().ok().and_then(|i| shared.get(i)).cloned().unwrap_or_default(), false),
                ("inlineStr", _) => (c.child("is").map(string).unwrap_or_default(), false),
                ("b", Some(v)) => (if v.trim() == "1" { "TRUE" } else { "FALSE" }.into(), false),
                ("d", Some(v)) => (v.trim().trim_end_matches("T00:00:00").replace('T', " "), true),
                ("str" | "e", Some(v)) => (v, false),
                (_, Some(v)) => match v.trim().parse::<f64>() {
                    Ok(n) => (format(n, code, late), true),
                    Err(_) => (v, false),
                },
                (_, None) => continue,
            };
            g.show((row, at), &shown, number, f, web.get(&(row, at)), cells)?;
        }
        Ok(true)
    })?;
    Ok(g.done(hidden))
}

// ---- numbers -------------------------------------------------------------------------------------

/// A number without a format, as Excel shows it: up to eleven signs.
pub(super) fn general(n: f64) -> String {
    if n == 0.0 || !n.is_finite() {
        return if n == 0.0 { "0".into() } else { n.to_string() };
    }
    let size = n.abs();
    if !(1e-9..1e11).contains(&size) {
        let s = format!("{n:.5E}");
        let (a, e) = s.split_once('E').unwrap_or((&s, "0"));
        let a = if a.contains('.') { a.trim_end_matches('0').trim_end_matches('.') } else { a };
        let e: i32 = e.parse().unwrap_or(0);
        return format!("{a}E{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    let whole = (size.log10().floor() as i32 + 1).max(1);
    let s = format!("{n:.*}", (10 - whole).clamp(0, 9) as usize);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}

/// A piece of a format: signs as they are, or a code.
#[derive(Debug, PartialEq, Clone)]
enum Bit {
    Text(String),
    /// "yyyy", "mm", "[h]", "AM/PM", and with it signs for digits.
    Code(String),
}

/// Takes a format apart. Gives the condition in brackets, too.
fn bits(code: &str) -> (Vec<Bit>, Option<(String, f64)>) {
    let (mut out, mut when) = (Vec::new(), None);
    let text = |out: &mut Vec<Bit>, s: &str| match out.last_mut() {
        Some(Bit::Text(t)) => t.push_str(s),
        _ => out.push(Bit::Text(s.into())),
    };
    let mut it = code.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' => text(&mut out, &it.by_ref().take_while(|c| *c != '"').collect::<String>()),
            '\\' | '!' => text(&mut out, &it.next().map(String::from).unwrap_or_default()),
            '_' => {
                it.next();
                text(&mut out, " ");
            }
            '*' => drop(it.next()),
            '[' => {
                let s: String = it.by_ref().take_while(|c| *c != ']').collect();
                let low = s.to_lowercase();
                if let Some(m) = s.strip_prefix('$') {
                    text(&mut out, m.split('-').next().unwrap_or(""));
                } else if !low.is_empty() && low.chars().all(|c| c == 'h') || !low.is_empty() && low.chars().all(|c| c == 'm') || !low.is_empty() && low.chars().all(|c| c == 's') {
                    out.push(Bit::Code(format!("[{low}]")));
                } else if s.starts_with(['<', '>', '=']) {
                    let cut = s.find(|c: char| c.is_ascii_digit() || c == '-' || c == '.').unwrap_or(s.len());
                    when = s[cut..].parse().ok().map(|n| (s[..cut].to_string(), n));
                }
            }
            'A' | 'a' if it.clone().take(4).collect::<String>().eq_ignore_ascii_case("m/pm") => {
                it.nth(3);
                out.push(Bit::Code("AM/PM".into()));
            }
            'A' | 'a' if it.clone().take(2).collect::<String>().eq_ignore_ascii_case("/p") => {
                it.nth(1);
                out.push(Bit::Code("A/P".into()));
            }
            'E' | 'e' if it.peek().is_some_and(|c| matches!(c, '+' | '-')) => {
                let sign = it.next().unwrap_or('+');
                out.push(Bit::Code(format!("E{sign}")));
            }
            '0' | '#' | '?' | '.' | ',' | '%' | '/' | '@' => out.push(Bit::Code(c.into())),
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' | 'g' | 'e' | 'a' | 'b' | 'r' => {
                let mut s = c.to_lowercase().to_string();
                while let Some(n) = it.next_if(|n| n.eq_ignore_ascii_case(&c)) {
                    s.extend(n.to_lowercase());
                }
                out.push(Bit::Code(s));
            }
            c => text(&mut out, &c.to_string()),
        }
    }
    (out, when)
}

fn sections(code: &str) -> Vec<String> {
    let (mut out, mut quoted, mut esc) = (vec![String::new()], false, false);
    for c in code.chars() {
        if c == ';' && !quoted && !esc {
            out.push(String::new());
            continue;
        }
        quoted ^= c == '"' && !esc;
        esc = c == '\\' && !esc;
        out.last_mut().expect("never empty").push(c);
    }
    out
}

pub(super) fn format(n: f64, code: &str, late: bool) -> String {
    let parts = sections(code);
    if code.eq_ignore_ascii_case("general") || code.is_empty() || code == "@" || !n.is_finite() {
        return general(n);
    }
    let all: Vec<(Vec<Bit>, Option<(String, f64)>)> = parts.iter().take(3).map(|p| bits(p)).collect();
    let fits = |c: &(String, f64)| match c.0.as_str() {
        "<" => n < c.1,
        "<=" => n <= c.1,
        ">" => n > c.1,
        ">=" => n >= c.1,
        "<>" => n != c.1,
        _ => n == c.1,
    };
    let (mut i, mut size) = (0, n);
    if all.iter().any(|a| a.1.is_some()) {
        i = all.iter().position(|a| a.1.as_ref().is_none_or(fits)).unwrap_or(all.len() - 1);
        // Two parts, and the second is for numbers below zero: the minus is in there.
        if i > 0 && n < 0.0 && all[0].1.as_ref().is_some_and(|c| c.0.starts_with('>') && c.1 >= 0.0) {
            size = n.abs();
        }
    } else if n < 0.0 && all.len() > 1 {
        (i, size) = (1, -n);
    } else if n == 0.0 && all.len() > 2 {
        i = 2;
    }
    let b = &all[i].0;
    if parts[i].to_lowercase().contains("general") {
        let g = general(size);
        let (a, z) = parts[i].split_at(parts[i].to_lowercase().find("general").unwrap_or(0));
        let words = |s: &str| bits(s).0.iter().map(|b| if let Bit::Text(t) = b { t.as_str() } else { "" }).collect::<String>();
        return format!("{}{g}{}", words(a), words(z.get(7..).unwrap_or(""))).trim().into();
    }
    let is = |f: &dyn Fn(&str) -> bool| b.iter().any(|b| matches!(b, Bit::Code(c) if f(c)));
    if is(&|c| c.starts_with(['y', 'm', 'd', 'h', 's', 'g', '[']) || matches!(c, "e" | "ee" | "aaa" | "aaaa" | "AM/PM")) {
        return date(size, b, late).unwrap_or_else(|| general(n));
    }
    if !is(&|c| matches!(c, "0" | "#" | "?" | "@")) {
        return b.iter().map(|(Bit::Text(t) | Bit::Code(t))| t.as_str()).collect::<String>().trim().into();
    }
    number(size, b)
}

fn number(n: f64, b: &[Bit]) -> String {
    let code = |b: &Bit| if let Bit::Code(c) = b { c.clone() } else { String::new() };
    let digit = |b: &Bit| matches!(code(b).as_str(), "0" | "#" | "?");
    let mut size = n.abs() * 100f64.powi(b.iter().filter(|b| code(b) == "%").count() as i32);
    let last = b.iter().rposition(digit).unwrap_or(0);
    let first = b.iter().position(digit).unwrap_or(0);
    let power = b.iter().position(|b| code(b).starts_with('E'));
    let slash = b.iter().position(|b| code(b) == "/").filter(|s| *s > first && *s < last);
    let point = b.iter().position(|b| code(b) == ".").filter(|_| slash.is_none());
    // Commas at the end leave out thousands, others set them apart.
    let end = power.map_or(last, |p| b[..p].iter().rposition(digit).unwrap_or(0));
    size /= 1000f64.powi(b[end + 1..].iter().take_while(|b| code(b) == ",").count() as i32);
    let apart = b[first..point.unwrap_or(end).max(first)].iter().any(|b| code(b) == ",");
    let count = |r: &[Bit], zeros: bool| r.iter().filter(|b| if zeros { code(b) == "0" } else { digit(b) }).count();

    let mut tail = String::new();
    let mut places = point.map_or(0, |p| count(&b[p..=end.max(p)], false)).min(30);
    let mut keep = point.map_or(0, |p| count(&b[p..=end.max(p)], true));
    if let Some(p) = power {
        let whole = count(&b[..point.unwrap_or(p).min(p)], false).max(1) as i32;
        let mut e = if size == 0.0 { 0 } else { size.log10().floor() as i32 };
        e = if whole > 1 { e.div_euclid(whole) * whole } else { e };
        let mut m = size / 10f64.powi(e);
        if (m * 10f64.powi(places as i32)).round() / 10f64.powi(places as i32) >= 10f64.powi(whole) {
            e += whole;
            m /= 10f64.powi(whole);
        }
        size = m;
        let sign = if e < 0 { "-" } else if code(&b[p]) == "E+" { "+" } else { "" };
        tail = format!("E{sign}{:0w$}", e.abs(), w = count(&b[p..], true).max(1));
    } else if let Some(s) = slash {
        // The fraction that comes closest.
        let fixed: String = b[s + 1..].iter().map(|(Bit::Code(c) | Bit::Text(c))| c.as_str()).take_while(|c| c.chars().all(|c| c.is_ascii_digit())).collect();
        let most = 10f64.powi(count(&b[s..], false).clamp(1, 4) as i32) as u32 - 1;
        let mixed = b[first..s].iter().any(|b| matches!(b, Bit::Text(t) if t.contains(' ')));
        let whole = if mixed { size.floor() } else { 0.0 };
        let rest = size - whole;
        let all = match fixed.parse::<u32>() {
            Ok(d) if d > 0 => d..=d,
            _ => 1..=most,
        };
        let d = all.min_by(|a, b| ((rest * *a as f64).round() / *a as f64 - rest).abs().total_cmp(&((rest * *b as f64).round() / *b as f64 - rest).abs())).unwrap_or(1);
        let mut top = (rest * d as f64).round();
        let mut whole = whole;
        if mixed && top == d as f64 {
            (whole, top) = (whole + 1.0, 0.0);
        }
        let shown = match (top == 0.0, whole == 0.0) {
            (true, _) if mixed => format!("{whole}"),
            (_, true) => format!("{top}/{d}"),
            _ => format!("{whole} {top}/{d}"),
        };
        let words = |b: &[Bit]| b.iter().map(|b| if let Bit::Text(t) = b { t.as_str() } else { "" }).collect::<String>();
        return format!("{}{}{shown}{}", if n < 0.0 { "-" } else { "" }, words(&b[..first]), words(&b[last + 1..])).trim().into();
    }
    places = places.max(keep);
    // Half goes up here, not to the next even number, and 1.005 is meant as such.
    let up = size * 10f64.powi(places as i32);
    let up = if up < 1e15 && (up - up.floor() - 0.5).abs() < 1e-6 { (up.floor() + 1.0) / 10f64.powi(places as i32) } else { size };
    let s = format!("{up:.places$}");
    let (whole, part) = s.split_once('.').unwrap_or((&s, ""));
    let mut part = part.to_string();
    while part.len() > keep && part.ends_with('0') {
        part.pop();
    }
    keep = count(&b[first..point.or(power).unwrap_or(end + 1).max(first)], true);
    let mut whole = if whole == "0" && keep == 0 { String::new() } else { format!("{whole:0>keep$}") };
    let none = whole.chars().chain(part.chars()).all(|c| c == '0');
    if apart {
        let len = whole.len();
        whole = whole.chars().enumerate().flat_map(|(i, c)| if i > 0 && (len - i) % 3 == 0 { vec![',', c] } else { vec![c] }).collect();
    }
    // Signs between the digits, as in 000-0000.
    let between = b[first..point.or(power).unwrap_or(end + 1).max(first)].iter().any(|b| matches!(b, Bit::Text(t) if !t.trim().is_empty()));
    let mut out = String::new();
    if n < 0.0 && !none {
        out.push('-');
    }
    if between && !apart {
        let mut digits: Vec<char> = whole.chars().collect();
        let mut back: Vec<String> = Vec::new();
        for x in b[first..point.or(power).unwrap_or(end + 1)].iter().rev() {
            match x {
                Bit::Text(t) => back.push(t.clone()),
                x if digit(x) => back.extend(digits.pop().map(String::from)),
                _ => {}
            }
        }
        back.push(digits.into_iter().collect());
        whole = back.into_iter().rev().collect();
    }
    let mut done = false;
    for (i, x) in b.iter().enumerate() {
        match x {
            Bit::Text(t) if i < first || i > last => out += t,
            Bit::Code(c) if c == "%" => out.push('%'),
            x if digit(x) && !done => {
                done = true;
                out += &whole;
                if !part.is_empty() || point.is_some_and(|p| b[p..].iter().any(|b| code(b) == "0")) && !part.is_empty() {
                    out.push('.');
                    out += &part;
                }
                out += &tail;
            }
            Bit::Code(c) if c == "." && !done => {
                done = true;
                out += &format!("{whole}.{part}");
            }
            _ => {}
        }
    }
    out.trim().into()
}

/// Days since 1900 as year, month, day and day of the week (0: Sunday).
fn day(serial: i64, late: bool) -> Option<(i64, u32, u32, usize)> {
    // Excel thinks that 1900 had a 29th of February.
    if serial == 60 && !late {
        return Some((1900, 2, 29, 3));
    }
    let days = serial + if late { 1462 } else { (serial < 60) as i64 };
    let z = days - 25_569 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    Some((yoe + era * 400 + (m <= 2) as i64, m as u32, (doy - (153 * mp + 2) / 5 + 1) as u32, (days + 6).rem_euclid(7) as usize))
}

fn date(n: f64, b: &[Bit], late: bool) -> Option<String> {
    if !(0.0..2_958_466.0).contains(&n) && !b.iter().any(|b| matches!(b, Bit::Code(c) if c.starts_with('['))) {
        return None;
    }
    if n.abs() > 1e9 {
        return None;
    }
    // Parts of a second only if the format shows them.
    let fine = b.windows(2).any(|w| matches!(&w[0], Bit::Code(c) if c == ".") && matches!(&w[1], Bit::Code(c) if c == "0"));
    let mut ms = (n.abs() * 86_400_000.0).round() as i64;
    if !fine {
        ms = (ms + 500) / 1000 * 1000;
    }
    let (y, m, d, w) = day(ms / 86_400_000, late)?;
    let (h, min, s) = (ms / 3_600_000 % 24, ms / 60_000 % 60, ms / 1000 % 60);
    let half = b.iter().any(|b| matches!(b, Bit::Code(c) if c == "AM/PM" || c == "A/P"));
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    let month = MONTHS[(m as usize - 1).min(11)];
    let (era, since) = match (y, m, d) {
        (2019.., 5.., _) | (2020.., ..) => (["R", "令", "令和"], 2018),
        (1989, 1, ..8) | (..1989, ..) if (y, m, d) >= (1926, 12, 25) => (["S", "昭", "昭和"], 1925),
        _ if y >= 1989 => (["H", "平", "平成"], 1988),
        _ if (y, m, d) >= (1912, 7, 30) => (["T", "大", "大正"], 1911),
        _ => (["M", "明", "明治"], 1867),
    };
    let two = |n: i64, c: &str| if c.len() > 1 { format!("{n:02}") } else { n.to_string() };
    let mut out = String::new();
    let mut tens = ms % 1000;
    let codes: Vec<&str> = b.iter().map(|b| if let Bit::Code(c) = b { c.as_str() } else { "" }).collect();
    for (i, x) in b.iter().enumerate() {
        let c = match x {
            Bit::Text(t) => {
                out += t;
                continue;
            }
            Bit::Code(c) => c.as_str(),
        };
        // "m" is minutes next to hours or seconds.
        let unit = |c: &&&str| c.starts_with(['y', 'm', 'd', 'h', 's', '[', 'g', 'e']);
        let minutes = || codes[..i].iter().rev().find(unit).is_some_and(|c| c.starts_with('h') || c.starts_with("[h")) || codes[i + 1..].iter().find(unit).is_some_and(|c| c.starts_with('s'));
        match c {
            "m" | "mm" if minutes() => out += &two(min, c),
            "m" | "mm" => out += &two(m as i64, c),
            "mmm" => out += &month[..3],
            "mmmmm" => out += &month[..1],
            c if c.starts_with('m') => out += month,
            "d" | "dd" => out += &two(d as i64, c),
            "ddd" => out += &DAYS[w][..3],
            c if c.starts_with('d') => out += DAYS[w],
            "aaa" => out.extend("日月火水木金土".chars().nth(w)),
            "aaaa" => {
                out.extend("日月火水木金土".chars().nth(w));
                out += "曜日";
            }
            "y" | "yy" => out += &format!("{:02}", y.rem_euclid(100)),
            c if c.starts_with('y') => out += &y.to_string(),
            "g" | "gg" | "ggg" => out += era[c.len() - 1],
            "e" | "ee" => out += &if codes.iter().any(|c| c.starts_with('g')) { two(y - since, c) } else { y.to_string() },
            "h" | "hh" => out += &two(if half { (h + 11) % 12 + 1 } else { h }, c),
            "s" | "ss" => out += &two(s, c),
            "AM/PM" => out += if h < 12 { "AM" } else { "PM" },
            "A/P" => out += if h < 12 { "A" } else { "P" },
            c if c.starts_with('[') => {
                let total = match c.as_bytes()[1] {
                    b'h' => ms / 3_600_000,
                    b'm' => ms / 60_000,
                    _ => ms / 1000,
                };
                if n < 0.0 {
                    out.push('-');
                }
                out += &two(total, &c[1..c.len() - 1]);
            }
            "0" => {
                out += &(tens / 100).to_string();
                tens = tens % 100 * 10;
            }
            "." | "/" | "," => out += c,
            _ => {}
        }
    }
    Some(out.trim().into())
}

#[cfg(test)]
mod tests {
    use super::super::made;
    use super::*;

    #[test]
    fn numbers() {
        let f = |n: f64, c: &str| format(n, c, false);
        for (n, code, want) in [
            (1234.5, "General", "1234.5"),
            (0.1 + 0.2, "General", "0.3"),
            (123456789012.0, "General", "1.23457E+11"),
            (1234567.891, "#,##0.00", "1,234,567.89"),
            (-5.0, "#,##0;(#,##0)", "(5)"),
            (-0.4, "0", "0"),
            (0.256, "0.0%", "25.6%"),
            (1.005, "0.00", "1.01"),
            (2.5, "0", "3"),
            (12.0, "0.##", "12"),
            (0.5, "#.##", ".5"),
            (1500.0, "[$¥-411]#,##0", "¥1,500"),
            (12.5, "#,##0.00 \"€\"", "12.50 €"),
            (-12.5, "#,##0.00\\ [$€-407]", "-12.50 €"),
            (1_500_000.0, "0.0,,\"M\"", "1.5M"),
            (12345.0, "0.00E+00", "1.23E+04"),
            (0.75, "# ?/?", "3/4"),
            (2.5, "# ??/??", "2 1/2"),
            (7.0, "000", "007"),
            (1600022.0, "000-0000", "160-0022"),
            (0.0, "0;-0;\"-\"", "-"),
            (5.0, "[<10]\"low\";\"high\"", "low"),
            (50.0, "[<10]\"low\";\"high\"", "high"),
            (45000.0, "yyyy-mm-dd", "2023-03-15"),
            (45000.0, "dddd, d mmmm yyyy", "Wednesday, 15 March 2023"),
            (45000.75, "dd/mm/yy hh:mm", "15/03/23 18:00"),
            (45000.75, "h:mm AM/PM", "6:00 PM"),
            (45000.0, "[$-411]ggge\"年\"m\"月\"d\"日\"(aaa)", "令和5年3月15日(水)"),
            (1.5, "[h]:mm:ss", "36:00:00"),
            (0.000_011_574_1 * 1.5, "mm:ss.0", "00:01.5"),
            (1.0, "yyyy/m/d", "1900/1/1"),
            (61.0, "yyyy/m/d", "1900/3/1"),
            (45000.999_999_9, "yyyy-mm-dd hh:mm", "2023-03-16 00:00"),
            (3.0, "0\" pieces\"", "3 pieces"),
            (3.0, "General\" kg\"", "3 kg"),
        ] {
            assert_eq!(f(n, code), want, "{n} {code}");
        }
        assert_eq!(format(0.0, "yyyy-mm-dd", true), "1904-01-01");
        // Nonsense must not stop anything.
        for code in ["", ";", ";;;", "[", "\"", "\\", "_", "*", "/", "0/", "/0", "E+", "E+0", "0E+", ".", ",", "%", "@", "[h", "[]", "[<]0", "ggggg", "eeee", "0.0.0", "#,", ",0", "0 /0", "[$", "General", "AM", "mmmmmmm", "0E-0/0.0,"] {
            for n in [0.0, -1.0, 1e300, -1e-300, 45000.5, 3e6, f64::MAX, f64::NAN] {
                format(n, code, false);
                format(n, code, true);
            }
        }
    }

    #[test]
    fn workbooks() {
        let d = made(
            "a.xlsx",
            &[
                ("xl/workbook.xml", r#"<workbook><sheets><sheet name="One" sheetId="1" r:id="a"/><sheet name="No" sheetId="2" state="hidden" r:id="a"/></sheets></workbook>"#),
                ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="a" Type="x/worksheet" Target="s1.xml"/><Relationship Id="b" Type="x/sharedStrings" Target="sst.xml"/><Relationship Id="c" Type="x/styles" Target="styles.xml"/></Relationships>"#),
                ("xl/sst.xml", "<sst><si><t>Day</t></si><si><r><t>A</t></r><r><t>mount</t></r><rPh><t>no</t></rPh></si></sst>"),
                ("xl/styles.xml", r#"<styleSheet><numFmts><numFmt numFmtId="170" formatCode="0.0"/></numFmts><fonts><font/><font><b/></font></fonts><cellXfs><xf numFmtId="0" fontId="1"/><xf numFmtId="14"/><xf numFmtId="170"/></cellXfs></styleSheet>"#),
                (
                    "xl/s1.xml",
                    r#"<worksheet><cols><col min="4" max="4" hidden="1"/></cols><sheetData><row r="2"><c r="B2" t="s" s="0"><v>0</v></c><c r="C2" t="s"><v>1</v></c><c r="D2"><v>9</v></c></row><row r="3"><c r="B3" s="1"><v>45000</v></c><c r="C3" s="2"><v>3</v></c></row><row r="4" hidden="1"><c r="B4"><v>1</v></c></row><row r="9"><c r="B9" t="inlineStr"><is><t>both</t></is></c><c r="C9"><v>1</v></c></row></sheetData><mergeCells><mergeCell ref="B9:C9"/></mergeCells></worksheet>"#,
                ),
            ],
        )
        .unwrap();
        assert_eq!(d.blocks.len(), 2);
        let Block::Table(t) = &d.blocks[1] else { panic!() };
        let row = |r: &Vec<Cell>| r.iter().map(|c| c.blocks.first().map_or(String::new(), |b| if let Block::Para(t, _) = b { plain(t) } else { String::new() })).collect::<Vec<_>>();
        assert_eq!(t.rows.iter().map(row).collect::<Vec<_>>(), [vec!["Day", "Amount"], vec!["2023-03-15", "3.0"], vec!["", ""], vec!["both"]]);
        assert_eq!((t.head, t.rows[3][0].across, d.hidden), (1, 2, [1, 1, 1]));
    }

    /// One long address isn't copied for every cell that has it.
    #[test]
    fn a_long_address_stays_away() {
        let text = |n: usize| {
            let rels = format!(r#"<Relationships><Relationship Id="h" Type="x/hyperlink" Target="https://a.b/{}" TargetMode="External"/></Relationships>"#, "x".repeat(n));
            let rows: String = (1..=1000).map(|r| format!(r#"<row r="{r}"><c r="A{r}"><v>7</v></c></row>"#)).collect();
            let links: String = (1..=1000).map(|r| format!(r#"<hyperlink ref="A{r}" r:id="h"/>"#)).collect();
            let d = made(
                "a.xlsx",
                &[
                    ("xl/workbook.xml", r#"<workbook><sheets><sheet name="One" sheetId="1" r:id="a"/></sheets></workbook>"#),
                    ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="a" Type="x/worksheet" Target="s1.xml"/></Relationships>"#),
                    ("xl/s1.xml", &format!("<worksheet><sheetData>{rows}</sheetData><hyperlinks>{links}</hyperlinks></worksheet>")),
                    ("xl/_rels/s1.xml.rels", &rels),
                ],
            );
            format!("{:?}", d.unwrap().blocks)
        };
        assert!(text(10).contains("https://a.b/x"));
        let long = text(100_000);
        assert!(long.len() < 10 << 20 && !long.contains("https://"));
    }

    #[test]
    fn places() {
        assert_eq!((place("A1"), place("$AB$12"), place("A0"), place("12"), place("ZZZZZZZZZ1")), (Some((0, 0)), Some((11, 27)), None, None, None));
    }
}
