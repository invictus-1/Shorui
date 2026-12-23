//! Excel 97 to 2003 (and 5 and 95): one long row of small records. And Excel's XML of 2003.

use crate::words::tr;
use std::collections::{HashMap, HashSet};

use super::{
    each, exact,
    ole::{Ole, n16, n32, wide},
    piece,
    xlsx::{Format, Grid, built_in, format},
};
use crate::{
    books::book,
    convert::{
        doc::*,
        from_text::{
            encoding,
            parts::{DAMAGED, LOCKED},
        },
    },
};

/// Kind and contents of each record from `at` on.
fn records(b: &[u8], mut at: usize) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let (kind, len) = (n16(b, at)?, n16(b, at + 2)? as usize);
        let body = b.get(at + 4..at + 4 + len)?;
        at += 4 + len;
        Some((kind, body))
    })
}

/// Text that goes on in further records. Where letters are cut, the next record says again how wide
/// they are.
struct Strings<'a> {
    parts: Vec<&'a [u8]>,
    part: usize,
    at: usize,
}

impl Strings<'_> {
    fn byte(&mut self) -> Option<u8> {
        while self.at >= self.parts.get(self.part)?.len() {
            (self.part, self.at) = (self.part + 1, 0);
        }
        self.at += 1;
        Some(self.parts[self.part][self.at - 1])
    }

    fn number(&mut self, bytes: u32) -> Option<usize> {
        (0..bytes).try_fold(0, |n, i| Some(n | (self.byte()? as usize) << (8 * i)))
    }

    /// With the number of letters in one byte or two.
    fn next(&mut self, size: u32) -> Option<String> {
        let n = self.number(size)?;
        let flags = self.byte()?;
        let runs = if flags & 8 != 0 { self.number(2)? } else { 0 };
        let more = if flags & 4 != 0 { self.number(4)? } else { 0 };
        let (mut two, mut out) = (flags & 1 != 0, Vec::with_capacity(n.min(1000)));
        while out.len() < n {
            let Some(part) = self.parts.get(self.part).copied() else { break };
            if self.at >= part.len() {
                (self.part, self.at) = (self.part + 1, 0);
                two = self.byte()? & 1 != 0;
                continue;
            }
            let low = self.byte()? as u16;
            let high = if two && self.at < part.len() { self.byte()? as u16 } else { 0 };
            out.push(high << 8 | low);
        }
        // How parts of it look, and furigana.
        let mut skip = runs * 4 + more;
        while let Some(part) = self.parts.get(self.part).copied().filter(|_| skip > 0) {
            let n = skip.min(part.len() - self.at.min(part.len()));
            (skip, self.at) = (skip - n, self.at + n);
            if skip > 0 {
                (self.part, self.at) = (self.part + 1, 0);
            }
        }
        Some(String::from_utf16_lossy(&out))
    }
}

struct Book<'a> {
    b: &'a [u8],
    /// Excel 97 and later.
    new: bool,
    page: i32,
    late: bool,
    shared: Vec<String>,
    formats: Vec<Format>,
}

impl Book<'_> {
    fn string(&self, b: &[u8], size: u32) -> String {
        if self.new {
            return Strings { parts: vec![b], part: 0, at: 0 }.next(size).unwrap_or_default();
        }
        let n = if size == 1 { b.first().map_or(0, |n| *n as usize) } else { n16(b, 0).unwrap_or(0) as usize };
        let b = b.get(size as usize..).unwrap_or(&[]);
        encoding(self.page).decode_without_bom_handling(&b[..b.len().min(n)]).0.into_owned()
    }

    fn sheet(&self, at: usize, end: usize, cells: &mut usize, left: &mut [usize; 3]) -> Result<Option<Block>, String> {
        let b = &self.b[..end];
        let mut g = Grid::default();
        let (mut hidden, mut web) = (HashSet::new(), HashMap::new());
        // Charts have their own start and end in here.
        let inner = |deep: &mut i32, kind: u16| {
            *deep += (kind == 0x809) as i32 - (kind == 10) as i32;
            *deep
        };
        let mut deep = 0;
        for (kind, r) in records(b, at) {
            match (inner(&mut deep, kind), kind) {
                (..=0, _) => break,
                (1, 0x208) if n16(r, 12).is_some_and(|f| f & 0x20 != 0) => drop(hidden.insert(n16(r, 0).unwrap_or(0))),
                (1, 0x7d) if n16(r, 8).is_some_and(|f| f & 1 != 0) => g.hidden_columns.extend(n16(r, 0).unwrap_or(0) as u32..=n16(r, 2).unwrap_or(0).min(255) as u32),
                (1, 0xe5) => g.merges.extend(r.get(2..).unwrap_or(&[]).chunks_exact(8).map(|m| {
                    let n = |i| n16(m, i).unwrap_or(0) as u32;
                    (n(0), n(4), n(2), n(6))
                })),
                (1, 0x1b8) => {
                    if let (Some(to), Some(row), Some(column)) = (link(r), n16(r, 0), n16(r, 4)) {
                        web.insert((row as u32, column as u32), to);
                    }
                }
                _ => {}
            }
        }
        let mut deep = 0;
        // A formula whose text comes in the next record.
        let mut waits: Option<(u16, u16, u16)> = None;
        for (kind, r) in records(b, at) {
            match inner(&mut deep, kind) {
                ..=0 => break,
                1 => {}
                _ => continue,
            }
            let mut put = |(row, column, x): (u16, u16, u16), shown: &str, number: bool| {
                if hidden.contains(&row) {
                    if !shown.trim().is_empty() {
                        g.hidden_rows.insert(row as u32);
                    }
                    return Ok(());
                }
                let at = (row as u32, column as u32);
                g.show(at, shown, number, self.formats.get(x as usize), web.get(&at), cells)
            };
            if let Some(w) = waits.filter(|_| kind == 0x207) {
                waits = None;
                put(w, &self.string(r, 2), false)?;
                continue;
            }
            let (Some(row), Some(column), Some(x)) = (n16(r, 0), n16(r, 2), n16(r, 4)) else { continue };
            let show = |n: f64, x: u16| format(n, self.formats.get(x as usize).map_or("General", |f| &f.code), self.late);
            let here = (row, column, x);
            let double = |b: &[u8], at: usize| b.get(at..at + 8).and_then(|b| b.try_into().ok()).map(f64::from_le_bytes);
            match kind {
                0x203 => put(here, &double(r, 6).map(|n| show(n, x)).unwrap_or_default(), true)?,
                0x27e => put(here, &n32(r, 6).map(|n| show(packed(n), x)).unwrap_or_default(), true)?,
                0xbd => {
                    for (i, c) in r[4..].chunks_exact(6).enumerate() {
                        let (x, n) = (n16(c, 0).unwrap_or(0), n32(c, 2).unwrap_or(0));
                        put((row, column.saturating_add(i as u16), x), &show(packed(n), x), true)?;
                    }
                }
                0xfd => put(here, n32(r, 6).and_then(|i| self.shared.get(i as usize)).map_or("", |s| s), false)?,
                0x204 | 0xd6 => put(here, &self.string(&r[6..], 2).replace("\r\n", "\n"), false)?,
                0x205 => put(here, truth(r.get(6), r.get(7) == Some(&1)), false)?,
                // What came out of a formula: a number, or one of those that isn't one.
                6 => match (n16(r, 12), r.get(6), r.get(8)) {
                    (Some(0xffff), Some(0), _) => waits = Some(here),
                    (Some(0xffff), Some(1), v) => put(here, truth(v, false), false)?,
                    (Some(0xffff), Some(2), v) => put(here, truth(v, true), false)?,
                    (Some(0xffff), ..) => {}
                    _ => put(here, &double(r, 6).map(|n| show(n, x)).unwrap_or_default(), true)?,
                },
                _ => {}
            }
        }
        Ok(g.done(left))
    }
}

fn truth(v: Option<&u8>, error: bool) -> &'static str {
    match (v.copied().unwrap_or(0), error) {
        (0, false) => "FALSE",
        (_, false) => "TRUE",
        (0, _) => "#NULL!",
        (7, _) => "#DIV/0!",
        (15, _) => "#VALUE!",
        (23, _) => "#REF!",
        (29, _) => "#NAME?",
        (36, _) => "#NUM!",
        _ => "#N/A",
    }
}

/// A number in four bytes: a short whole one, or the front half of a long one. Maybe times 100.
fn packed(n: u32) -> f64 {
    let v = if n & 2 != 0 { (n as i32 >> 2) as f64 } else { f64::from_bits(((n & !3) as u64) << 32) };
    if n & 1 != 0 { v / 100.0 } else { v }
}

/// The web address of a cell.
fn link(r: &[u8]) -> Option<String> {
    let flags = n32(r, 28)?;
    let mut at = 32;
    for bit in [0x10, 0x80] {
        if flags & bit != 0 {
            at += 4 + (n32(r, at)? as usize).checked_mul(2)?;
        }
    }
    let known = [0xe0, 0xc9, 0xea, 0x79, 0xf9, 0xba, 0xce, 0x11];
    if flags & 0x101 != 1 || r.get(at..at.checked_add(8)?)? != known {
        return None;
    }
    let len = n32(r, at + 16)? as usize;
    Some(wide(r.get(at + 20..)?, len / 2).split('\0').next()?.to_string()).filter(|t| t.len() <= LONGEST_LINK)
}

pub fn read(ole: &Ole) -> Result<Doc, String> {
    let b = ole.read("Workbook").or_else(|| ole.read("Book")).ok_or(tr(DAMAGED))?;
    let mut book = Book { b: &b, new: true, page: 1252, late: false, shared: Vec::new(), formats: Vec::new() };
    let mut own: HashMap<u16, String> = HashMap::new();
    let (mut fonts, mut looks, mut sheets): (Vec<Style>, Vec<(u16, u16, u8)>, Vec<(usize, String)>) = Default::default();
    let mut all = records(&b, 0).peekable();
    while let Some((kind, r)) = all.next() {
        match kind {
            0x809 => book.new = n16(r, 0) != Some(0x500),
            0x2f => return Err(tr(LOCKED).into()),
            0x42 => book.page = n16(r, 0).unwrap_or(1252) as i32,
            0x22 => book.late = n16(r, 0) == Some(1),
            0x31 => {
                let f = n16(r, 2).unwrap_or(0);
                fonts.push(Style { bold: n16(r, 6).is_some_and(|w| w >= 600), italic: f & 2 != 0, strike: f & 8 != 0, ..Default::default() });
                // There is no font 4.
                if fonts.len() == 4 {
                    fonts.push(Style::default());
                }
            }
            0x41e => drop(own.insert(n16(r, 0).unwrap_or(0), book.string(r.get(2..).unwrap_or(&[]), if book.new { 2 } else { 1 }))),
            0xe0 => looks.push((n16(r, 0).unwrap_or(0), n16(r, 2).unwrap_or(0), r.get(6).map_or(0, |a| a & 7))),
            // Only sheets that are seen, and no charts or macros.
            0x85 if r.len() > 6 && r[4] & 3 == 0 && r[5] == 0 => sheets.push((n32(r, 0).unwrap_or(0) as usize, book.string(&r[6..], 1))),
            0xfc => {
                let mut parts = vec![r.get(8..).unwrap_or(&[])];
                while let Some((_, r)) = all.next_if(|r| r.0 == 0x3c) {
                    parts.push(r);
                }
                let mut s = Strings { parts, part: 0, at: 0 };
                while let Some(t) = s.next(2) {
                    book.shared.push(t.replace("\r\n", "\n"));
                }
            }
            10 => break,
            _ => {}
        }
    }
    for (font, code, align) in looks {
        let align = match align {
            1 => Some(Align::Start),
            2 | 6 => Some(Align::Center),
            3 => Some(Align::End),
            _ => None,
        };
        let code = own.get(&code).cloned().filter(|_| code != 14).unwrap_or_else(|| built_in(code as u32).into());
        book.formats.push(Format { code, style: fonts.get(font as usize).copied().unwrap_or_default(), align });
    }
    if sheets.is_empty() {
        return Err(tr(DAMAGED).into());
    }
    let mut doc = Doc::default();
    let mut cells = 0;
    // None lies in another one.
    let mut starts: Vec<usize> = sheets.iter().map(|s| s.0).collect();
    starts.sort();
    let mut seen = HashSet::new();
    for (at, name) in sheets.into_iter().filter(|s| seen.insert(s.0)).take(5000) {
        let end = starts.get(starts.partition_point(|s| *s <= at)).map_or(b.len(), |e| b.len().min(*e));
        if let Some(t) = book.sheet(at, end, &mut cells, &mut doc.hidden)? {
            doc.blocks.extend([Block::Heading(1, vec![Inline::Text(name, Style::default())]), t]);
        }
    }
    ole.about(&mut doc.meta);
    Ok(doc)
}

/// Excel's XML of 2003, which other programs like to write and call ".xls". None: it's something else.
pub fn xml(b: &[u8]) -> Result<Option<Doc>, String> {
    let head = book::decode(&b[..b.len().min(3000)]);
    if !head.contains("urn:schemas-microsoft-com:office:spreadsheet") || head.to_lowercase().contains("<html") {
        return Ok(None);
    }
    let x = book::decode(b);
    let (mut doc, mut cells) = (Doc::default(), 0);
    let mut formats: HashMap<String, Format> = HashMap::new();
    each(&x, "Workbook", &mut |name, s| {
        if name == "Styles" {
            for s in piece(s).els() {
                let code = s.child("NumberFormat").and_then(|n| n.attr("Format")).unwrap_or("General");
                let code = match code {
                    "Short Date" => "yyyy-mm-dd",
                    "General Date" => "yyyy-mm-dd hh:mm",
                    "Fixed" => "0.00",
                    "Standard" => "#,##0.00",
                    "Percent" => "0.00%",
                    "Scientific" => "0.00E+00",
                    "Short Time" => "h:mm",
                    c => c,
                };
                let is = |n: &str| s.child("Font").and_then(|f| f.attr(n)) == Some("1");
                let style = Style { bold: is("Bold"), italic: is("Italic"), ..Default::default() };
                formats.insert(s.attr("ID").unwrap_or("").into(), Format { code: code.into(), style, align: None });
            }
        }
        if name != "Worksheet" {
            return Ok(true);
        }
        let top = piece(&s[..s.find('>').map_or(s.len(), |i| i + 1)]);
        let (mut g, mut row, mut gone) = (Grid::default(), 0u32, false);
        each(s, "Worksheet", &mut |name, s| {
            gone |= name == "WorksheetOptions" && piece(s).child("Visible").is_some_and(|v| v.text().contains("Hidden"));
            if name != "Table" {
                return Ok(true);
            }
            each(s, "Table", &mut |name, s| {
                if name != "Row" {
                    return Ok(true);
                }
                let r = piece(s);
                let n = |e: &crate::books::xml::El, k: &str| e.attr(k).and_then(|n| n.parse::<u32>().ok()).filter(|n| *n < 2_000_000);
                row = n(&r, "Index").map_or(row, |i| i.saturating_sub(1));
                if r.attr("Hidden") == Some("1") && r.all("Data").iter().any(|d| !d.text().trim().is_empty()) {
                    g.hidden_rows.insert(row);
                }
                let mut column = 0;
                for c in r.els().filter(|c| c.name == "Cell" && r.attr("Hidden") != Some("1")) {
                    column = n(c, "Index").map_or(column, |i| i.saturating_sub(1));
                    let (across, down) = (n(c, "MergeAcross").unwrap_or(0), n(c, "MergeDown").unwrap_or(0));
                    if across + down > 0 {
                        g.merges.push((row, column, row.saturating_add(down), column.saturating_add(across)));
                    }
                    if let Some(d) = c.child("Data") {
                        let mut t = String::new();
                        exact(d, &mut t);
                        let f = c.attr("StyleID").or(r.attr("StyleID")).and_then(|s| formats.get(s));
                        let (t, number) = match d.attr("Type") {
                            Some("Number") => (t.trim().parse().map(|n| format(n, f.map_or("General", |f| &f.code), false)).unwrap_or(t), true),
                            Some("DateTime") => (t.trim().trim_end_matches(".000").trim_end_matches("T00:00:00").replace('T', " "), true),
                            Some("Boolean") => (truth(Some(&((t.trim() == "1") as u8)), false).into(), false),
                            _ => (t, false),
                        };
                        g.show((row, column), &t, number, f, c.attr("HRef").map(String::from).as_ref(), &mut cells)?;
                    }
                    column = column.saturating_add(1 + across);
                }
                row = row.saturating_add(1 + n(&r, "Span").unwrap_or(0));
                Ok(true)
            })?;
            Ok(true)
        })?;
        doc.hidden[2] += gone as usize;
        if let Some(t) = if gone { None } else { g.done(&mut doc.hidden) } {
            doc.blocks.extend([Block::Heading(1, vec![Inline::Text(top.attr("Name").unwrap_or("").into(), Style::default())]), t]);
        }
        Ok(true)
    })?;
    Ok(Some(doc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::from_office::ole::tests::made;

    fn record(kind: u16, b: &[u8]) -> Vec<u8> {
        [&kind.to_le_bytes(), &(b.len() as u16).to_le_bytes(), b].concat()
    }

    fn book(new: bool) -> Vec<u8> {
        let start = record(0x809, &[0, if new { 6 } else { 5 }, 5, 0, 0, 0, 0, 0]);
        let name: &[u8] = if new { b"\0\0\0\0\0\0\x02\0Ab" } else { b"\0\0\0\0\0\0\x02Ab" };
        let mut b = [start.clone(), record(0x42, &932u16.to_le_bytes()), record(0xe0, &[0; 20]), record(0xe0, &[0, 0, 14, 0, 0, 0, 0, 0])].concat();
        if new {
            // Two texts. The first is cut in the middle, and goes on in wide letters.
            b.extend(record(0xfc, b"\x02\0\0\0\x02\0\0\0\x04\0\0ab"));
            b.extend(record(0x3c, b"\x01\xe5\x65\x2c\x67\x01\0\0z"));
        }
        let at = b.len() + 4;
        b.extend(record(0x85, name));
        b.extend(record(10, &[]));
        let sheet = b.len() as u32;
        b[at..at + 4].copy_from_slice(&sheet.to_le_bytes());
        b.extend(start);
        b.extend(record(0x208, &[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x20, 0, 0, 0]));
        if new {
            b.extend(record(0xfd, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        } else {
            b.extend(record(0x204, b"\0\0\0\0\0\0\x04\0\x93\xfa\x96\x7b"));
        }
        b.extend(record(0xbd, &[&[0u8, 0, 1, 0, 0, 0][..], &(1234u32 << 2 | 3).to_le_bytes(), &[1, 0], &(45000u32 << 2 | 2).to_le_bytes(), &[2, 0]].concat()));
        b.extend(record(6, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 0]));
        b.extend(record(0x207, if new { b"\x02\0\0ok" } else { b"\x02\0ok" }));
        b.extend(record(0x203, &[&[2u8, 0, 0, 0, 0, 0][..], &77f64.to_le_bytes()].concat()));
        b.extend(record(10, &[]));
        b
    }

    fn open(b: &[u8], new: bool) -> Result<Doc, String> {
        read(&Ole::open(made(&[(if new { "Workbook" } else { "Book" }, b)])).unwrap())
    }

    #[test]
    fn excel() {
        for new in [true, false] {
            let s = format!("{:?}", open(&book(new), new).unwrap().blocks);
            for t in [if new { "\"ab日本\"" } else { "\"日本\"" }, "\"Ab\"", "\"12.34\"", "2023-03-15", "\"ok\""] {
                assert!(s.contains(t), "{t} {s}");
            }
            assert!(!s.contains("77"), "{s}");
        }
        let locked = [record(0x809, &[0, 6, 5, 0]), record(0x2f, &[0; 4])].concat();
        assert_eq!(open(&locked, true).unwrap_err(), LOCKED);
        for new in [true, false] {
            let good = book(new);
            for i in 0..good.len() {
                let mut bad = good.clone();
                bad[i] = 0xff;
                let _ = open(&bad, new);
                let _ = open(&good[..i.max(1)], new);
            }
        }
    }

    #[test]
    fn excel_xml() {
        let x = r##"<?xml version="1.0"?><?mso-application progid="Excel.Sheet"?>
<Workbook xmlns="urn:schemas-microsoft-com:office:spreadsheet" xmlns:ss="urn:schemas-microsoft-com:office:spreadsheet"><Styles><Style ss:ID="p"><Font ss:Bold="1"/><NumberFormat ss:Format="Percent"/></Style></Styles>
<Worksheet ss:Name="売上"><Table><Row><Cell ss:MergeAcross="1"><Data ss:Type="String">a &lt; b</Data></Cell><Cell><Data ss:Type="DateTime">2024-02-03T00:00:00.000</Data></Cell></Row>
<Row ss:Index="3"><Cell ss:Index="2" ss:StyleID="p"><Data ss:Type="Number">0.125</Data></Cell></Row></Table></Worksheet></Workbook>"##;
        let s = format!("{:?}", xml(x.as_bytes()).unwrap().unwrap().blocks);
        for t in ["売上", "a < b", "across: 2", "\"2024-02-03\"", "12.50%", "bold: true"] {
            assert!(s.contains(t), "{t} {s}");
        }
        assert!(xml(b"<html>").unwrap().is_none());
    }
}
