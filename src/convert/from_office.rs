//! DOCX, ODT, PPTX, ODP, XLSX and ODS.

use crate::words::{self, key, tr};
use std::{collections::HashMap, io::Read, path::Path};

use ole::Ole;

use super::{
    doc::*,
    from_text::{
        self, by_content,
        parts::{self, DAMAGED, LARGE, LOCKED, finish, read, safely},
    },
};
use crate::books::{
    self,
    book::{self, resolve, unquote},
    xml::{self, El},
    zip::Zip,
};

mod doc;
mod docx;
mod odf;
mod ole;
mod pptx;
mod xls;
mod xlsx;

const OLD: &str = key("This file was made by a very old version of Office. Save it in a newer format first.");

/// The largest part of a file that is read at all (the same as in `zip.rs`).
const MOST: u64 = 64 << 20;

pub fn docx(path: &Path) -> Result<Doc, String> {
    safely(|| any(path))
}

pub fn odt(path: &Path) -> Result<Doc, String> {
    safely(|| any(path))
}

/// Word 97 to 2003, and all that is only called so.
pub fn doc(path: &Path) -> Result<Doc, String> {
    safely(|| old(path, from_text::text))
}

/// Excel 97 to 2003, and all that is only called so.
pub fn xls(path: &Path) -> Result<Doc, String> {
    safely(|| old(path, from_text::csv))
}

/// `plain`: what to do with plain text under such a name.
fn old(path: &Path, plain: fn(&Path) -> Result<Doc, String>) -> Result<Doc, String> {
    let mut b = Vec::new();
    books::files::open(path).and_then(|f| f.take(4000).read_to_end(&mut b)).map_err(|_| tr("This file can't be opened."))?;
    let wide = b.starts_with(&[0xff, 0xfe]) || b.starts_with(&[0xfe, 0xff]);
    let text = wide || !b.iter().any(|c| *c < 9 || (14..27).contains(c));
    match any(path) {
        Err(e) if words::is(&e, DAMAGED) && text && !b.starts_with(b"<") => plain(path),
        r => r,
    }
}

/// A heading per slide with its text, tables, pictures and notes.
pub fn slides(path: &Path) -> Result<Doc, String> {
    safely(|| any(path))
}

/// A heading and a table per sheet, with the values as they are shown.
pub fn sheets(path: &Path) -> Result<Doc, String> {
    safely(|| any(path))
}

/// Goes by what a file is, not by what it's called.
pub(super) fn any(path: &Path) -> Result<Doc, String> {
    // An old file can end with a new one that was put into it.
    let mut head = [0; 4];
    let old = books::files::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == ole::MAGIC;
    let Some(zip) = (!old).then(|| Zip::open(path)).flatten() else { return other(path) };
    let kind = zip.read("mimetype").map(|m| String::from_utf8_lossy(&m).into_owned()).unwrap_or_default();
    if kind.contains("opendocument") || zip.size("content.xml") > 0 {
        if zip.read_xml("META-INF/manifest.xml").is_some_and(|m| m.find("encryption-data").is_some()) {
            return Err(tr(LOCKED).into());
        }
        return finish(odf::read(&zip, &kind)?, path);
    }
    let main = rels(&zip, "").into_values().find(|r| r.kind == "officeDocument").map(|r| r.target);
    let known = ["word/document.xml", "ppt/presentation.xml", "xl/workbook.xml"];
    let main = main.filter(|m| zip.size(m) > 0).or_else(|| known.iter().find(|k| zip.size(k) > 0).map(|k| k.to_string())).ok_or(tr(DAMAGED))?;
    // The name of the main part can be anything, so what is in it decides.
    let head = text(&zip, &main)?;
    let mut doc = match head.as_str() {
        h if h.contains("presentation") && h.contains("sldMasterIdLst") || h.contains(":presentation") => pptx::read(&zip, &main)?,
        h if h.contains("<workbook") || h.contains(":workbook") => xlsx::read(&zip, &main)?,
        _ => docx::read(&zip, &main, &head)?,
    };
    let core = rels(&zip, "").into_values().find(|r| r.kind == "core-properties").map_or("docProps/core.xml".into(), |r| r.target);
    if let Some(c) = zip.read_xml(&core) {
        let get = |n: &str| c.find(n).map(|e| e.text()).unwrap_or_default();
        // What the file says about itself comes before its first lines.
        doc.meta.title = Some(get("title")).filter(|t| !t.trim().is_empty()).unwrap_or(doc.meta.title);
        doc.meta.author = get("creator").split(';').map(str::trim).filter(|a| !a.is_empty()).take(4).collect::<Vec<_>>().join(", ");
        if !get("language").is_empty() {
            doc.meta.language = get("language");
        }
    }
    finish(doc, path)
}

/// Files that aren't zip archives: locked ones, old ones, and those with a wrong name.
fn other(path: &Path) -> Result<Doc, String> {
    let b = read(path, 512 << 20)?;
    if b.starts_with(&ole::MAGIC) {
        let ole = Ole::open(b).ok_or(tr(DAMAGED))?;
        return match () {
            _ if ole.has("EncryptedPackage") => Err(tr(LOCKED).into()),
            _ if ole.has("WordDocument") => finish(doc::read(&ole)?, path),
            _ if ole.has("Workbook") || ole.has("Book") => finish(xls::read(&ole)?, path),
            _ if ole.has("PowerPoint Document") => Err(tr(OLD).into()),
            _ => Err(tr(DAMAGED).into()),
        };
    }
    // Excel before 5 had no container.
    if b.len() > 8 && b[0] == 9 && matches!(b[1], 0 | 2 | 4) && b[3] == 0 {
        return Err(tr(OLD).into());
    }
    if let Some(d) = xls::xml(&b)? {
        return finish(d, path);
    }
    by_content(&b, path).unwrap_or_else(|| Err(tr(DAMAGED).into()))
}

struct Rel {
    kind: String,
    target: String,
    outside: bool,
}

/// What the part `of` refers to, by id.
fn rels(zip: &Zip, of: &str) -> HashMap<String, Rel> {
    let (dir, name) = of.rsplit_once('/').unwrap_or(("", of));
    let file = format!("{dir}{}_rels/{name}.rels", if dir.is_empty() { "" } else { "/" });
    let mut out = HashMap::new();
    for r in zip.read_xml(&file).iter().flat_map(|x| x.all("Relationship")) {
        let (Some(id), Some(target)) = (r.attr("Id"), r.attr("Target")) else { continue };
        let outside = r.attr("TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("external"));
        if outside && target.len() > super::doc::LONGEST_LINK {
            continue;
        }
        let kind = r.attr("Type").and_then(|t| t.rsplit('/').next()).unwrap_or("").to_string();
        let target = if outside { target.to_string() } else { resolve(of, &unquote(target)) };
        out.insert(id.to_string(), Rel { kind, target, outside });
    }
    out
}

/// A large part as text.
fn text(zip: &Zip, name: &str) -> Result<String, String> {
    match zip.read(name) {
        Some(b) => Ok(book::decode(&b)),
        None if zip.size(name) > MOST => Err(tr(LARGE).into()),
        None => Err(tr(DAMAGED).into()),
    }
}

/// Everything right inside the first `outer`, one piece of XML at a time: long documents don't fit
/// in memory as a tree. Stops when `f` says so.
fn each<'a>(xml: &'a str, outer: &str, f: &mut dyn FnMut(&'a str, &'a str) -> Result<bool, String>) -> Result<(), String> {
    let b = xml.as_bytes();
    let (mut i, mut deep, mut from, mut name) = (0, None::<usize>, 0, "");
    while let Some(at) = xml[i..].find('<') {
        let start = i + at;
        let r = &xml[start..];
        let skip = |open: &str, close: &str| r.starts_with(open).then(|| r.find(close).map_or(xml.len(), |e| start + e + close.len()));
        if let Some(end) = skip("<!--", "-->").or(skip("<![CDATA[", "]]>")).or(skip("<?", "?>")).or(skip("<!", ">")) {
            i = end;
            continue;
        }
        let mut quote = 0;
        let mut end = start + 1;
        while end < b.len() && (quote != 0 || b[end] != b'>') {
            if quote == 0 && matches!(b[end], b'"' | b'\'') {
                quote = b[end];
            } else if b[end] == quote {
                quote = 0;
            }
            end += 1;
        }
        i = (end + 1).min(b.len());
        let tag = &xml[start + 1..end];
        let closes = tag.starts_with('/');
        let t = tag.trim_start_matches('/');
        let t = t[..t.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(t.len())].rsplit(':').next().unwrap_or("");
        let alone = tag.ends_with('/');
        match deep {
            None => {
                if t == outer && !closes {
                    if alone {
                        return Ok(());
                    }
                    deep = Some(0);
                }
            }
            Some(0) if closes => return Ok(()),
            Some(n) => {
                if n == 0 {
                    (from, name) = (start, t);
                }
                let now = if closes { n - 1 } else if alone { n } else { n + 1 };
                deep = Some(now);
                if now == 0 && !f(name, &xml[from..i])? {
                    return Ok(());
                }
            }
        }
    }
    // Cut off in the middle.
    if deep.is_some_and(|d| d > 0) {
        f(name, &xml[from..])?;
    }
    Ok(())
}

/// A piece from `each`, as a tree.
fn piece(s: &str) -> El {
    let mut x = xml::parse(s);
    let at = x.kids.iter().position(|k| matches!(k, xml::Node::El(_)));
    match at.map(|i| x.kids.swap_remove(i)) {
        Some(xml::Node::El(e)) => e,
        _ => x,
    }
}

/// "true", "1", or the element alone without a value.
fn on(e: &El) -> bool {
    !matches!(e.attr("val"), Some("0" | "false" | "off" | "none"))
}

/// The text of `t` elements, exactly as it is.
fn exact(e: &El, out: &mut String) {
    for k in &e.kids {
        match k {
            xml::Node::Text(t) => out.push_str(t),
            xml::Node::El(k) => exact(k, out),
        }
    }
}

/// Points from Office's smallest unit.
fn points(emu: Option<&str>) -> Option<f32> {
    emu?.parse::<f32>().ok().map(|n| n / 12_700.0).filter(|n| *n > 1.0 && *n < 10_000.0)
}

/// Parts that were read already, and which picture they are. The same one on every page is read once.
type Seen = HashMap<String, Option<usize>>;

fn shown(zip: &Zip, name: &str, doc: &mut Doc, seen: &mut Seen) -> Option<usize> {
    if let Some(p) = seen.get(name) {
        return *p;
    }
    let p = zip.read(name).and_then(|b| parts::picture(doc, &b));
    seen.insert(name.into(), p);
    p
}

/// A picture that the part refers to by `id`.
fn linked(zip: &Zip, rels: &HashMap<String, Rel>, id: &str, doc: &mut Doc, seen: &mut Seen) -> Option<usize> {
    let r = rels.get(id).filter(|r| !r.outside)?;
    shown(zip, &r.target, doc, seen)
}

/// The same chart twice is a trick to fill the memory.
fn fresh(name: &str, seen: &mut Seen) -> bool {
    seen.insert(name.into(), None).is_none()
}

/// What a piece counts for when it's there many times: one, and more if it's long.
fn weight(e: &El) -> usize {
    let times = |k: &El| ["number-columns-repeated", "number-rows-repeated"].iter().filter_map(|n| k.attr(n)?.parse::<usize>().ok()).fold(1, |a, n| a * n.clamp(1, 100));
    e.kids.iter().fold(1, |n: usize, k| {
        n.saturating_add(match k {
            xml::Node::El(k) => weight(k).saturating_mul(times(k)),
            xml::Node::Text(t) => t.len() / 50,
        })
    })
}

/// A drawing made of boxes and arrows, as the list of what is written in it.
fn boxes(zip: &Zip, name: &str) -> Option<Block> {
    let x = zip.read_xml(name)?;
    let mut items = Vec::new();
    for pt in x.all("pt").into_iter().take(2000) {
        let Some(t) = pt.child("t") else { continue };
        let mut s = String::new();
        for p in t.els().filter(|e| e.name == "p") {
            p.all("t").iter().for_each(|t| exact(t, &mut s));
            s.push(' ');
        }
        if !s.trim().is_empty() {
            items.push(vec![Block::Para(vec![Inline::Text(s.trim().into(), Style::default())], Align::Start)]);
        }
    }
    (!items.is_empty()).then_some(Block::List(None, items))
}

/// A chart as the table it was made from.
fn chart(zip: &Zip, name: &str) -> Vec<Block> {
    let Some(x) = zip.read_xml(name) else { return Vec::new() };
    let mut out = Vec::new();
    if let Some(t) = x.find("chart").and_then(|c| c.child("title")) {
        let mut s = String::new();
        t.all("t").iter().for_each(|t| exact(t, &mut s));
        if !s.trim().is_empty() {
            out.push(Block::Para(vec![Inline::Text(s.trim().into(), Style { bold: true, ..Default::default() })], Align::Start));
        }
    }
    let points = |e: Option<&El>| -> Vec<(usize, String)> {
        let Some(e) = e else { return Vec::new() };
        e.all("pt").iter().filter_map(|p| Some((p.attr("idx")?.parse().ok()?, p.child("v")?.text()))).filter(|p: &(usize, String)| p.0 < 1000).collect()
    };
    let series: Vec<&El> = x.all("ser").into_iter().take(50).collect();
    let names: Vec<(usize, String)> = series.first().map(|s| points(s.child("cat").or(s.child("xVal")))).unwrap_or_default();
    let values: Vec<(String, Vec<(usize, String)>)> = series.iter().map(|s| (s.child("tx").and_then(|t| t.find("v")).map(|v| v.text()).unwrap_or_default(), points(s.child("val").or(s.child("yVal"))))).collect();
    let rows = values.iter().flat_map(|v| &v.1).chain(&names).map(|p| p.0 + 1).max().unwrap_or(0);
    if rows == 0 {
        return out;
    }
    let cell = |s: &str, align| parts::cell(s, Style::default(), align);
    let get = |v: &[(usize, String)], i: usize| v.get(i).filter(|p| p.0 == i).or_else(|| v.iter().find(|p| p.0 == i)).map(|p| p.1.clone()).unwrap_or_default();
    let mut t = Table { head: 1, rows: vec![std::iter::once(cell("", Align::Start)).chain(values.iter().map(|v| cell(&v.0, Align::Start))).collect()] };
    for i in 0..rows {
        let number = |s: String| s.parse::<f64>().map(xlsx::general).unwrap_or(s);
        let mut row = vec![cell(&get(&names, i), Align::Start)];
        row.extend(values.iter().map(|v| cell(&number(get(&v.1, i)), Align::End)));
        t.rows.push(row);
    }
    out.push(Block::Table(t));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zip archive with nothing packed, for tests.
    pub fn zipped(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let (mut out, mut dir) = (Vec::new(), Vec::new());
        for (n, body) in files {
            let at = out.len() as u32;
            let mut head = vec![20, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            head.extend((body.len() as u32).to_le_bytes());
            head.extend((body.len() as u32).to_le_bytes());
            head.extend((n.len() as u16).to_le_bytes());
            head.extend([0, 0]);
            out.extend(b"PK\x03\x04");
            out.extend(&head);
            out.extend(n.bytes());
            out.extend(body.bytes());
            dir.extend(b"PK\x01\x02\x14\x00");
            dir.extend(&head);
            dir.extend([0; 10]);
            dir.extend(at.to_le_bytes());
            dir.extend(n.bytes());
        }
        let at = out.len() as u32;
        out.extend(&dir);
        out.extend(b"PK\x05\x06\0\0\0\0\0\0\0\0");
        out.extend((dir.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0, 0]);
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("shorui-test-{}-{n}-{name}", std::process::id()));
        std::fs::write(&path, out).unwrap();
        path
    }

    /// Reads made-up files and takes them away again.
    pub fn made(name: &str, files: &[(&str, &str)]) -> Result<Doc, String> {
        let path = zipped(name, files);
        let doc = docx(&path);
        let _ = std::fs::remove_file(path);
        doc
    }

    #[test]
    fn pieces() {
        let mut got = Vec::new();
        each("<?xml?><w:a x='>'><w:b/><!-- <c> --><w:c y=\"/>\"><c>1</c></w:c> t <d/></w:a><e/>", "a", &mut |n, s| {
            got.push((n.to_string(), s.to_string()));
            Ok(true)
        })
        .unwrap();
        assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["b", "c", "d"]);
        assert_eq!(got[1].1, "<w:c y=\"/>\"><c>1</c></w:c>");
        assert_eq!(piece(&got[1].1).text(), "1");
        for bad in ["<a", "<a>", "<a><", "<a><b", "<a></b></a>", "<a><b></a>", "<a><!--", "<a><b>é"] {
            each(bad, "a", &mut |_, s| {
                piece(s);
                Ok(true)
            })
            .unwrap();
        }
    }

    #[test]
    fn other_files() {
        let path = std::env::temp_dir().join(format!("shorui-test-{}-x.doc", std::process::id()));
        std::fs::write(&path, b"{\\rtf1 hello}").unwrap();
        assert_eq!(docx(&path).unwrap().blocks.len(), 1);
        std::fs::write(&path, ole::tests::made(&[("EncryptedPackage", b"x")])).unwrap();
        assert_eq!(docx(&path).unwrap_err(), LOCKED);
        std::fs::write(&path, ole::tests::made(&[("PowerPoint Document", b"x")])).unwrap();
        assert_eq!(doc(&path).unwrap_err(), OLD);
        std::fs::write(&path, b"a,b\nc,d\n").unwrap();
        assert!(matches!(doc(&path).unwrap().blocks[0], Block::Para(..)));
        assert!(matches!(xls(&path).unwrap().blocks[0], Block::Table(_)));
        std::fs::write(&path, b"<table><tr><td>a<td>b</table>").unwrap();
        assert!(matches!(xls(&path).unwrap().blocks[0], Block::Table(_)));
        std::fs::write(&path, b"\0\x01\x02").unwrap();
        assert_eq!(xls(&path).unwrap_err(), DAMAGED);
        std::fs::write(&path, b"").unwrap();
        assert_eq!(docx(&path).unwrap_err(), DAMAGED);
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
use tests::made;
