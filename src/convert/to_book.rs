//! EPUB, FB2, MOBI and CBZ.

use crate::words::{key, tr};
use std::{
    collections::HashMap,
    io::{Seek, Write},
    sync::Arc,
};

use super::{
    doc::{Block, Doc, Inline, Picture, Shown, Style, Table, plain},
    to_text::{For, Manner, Page, Slot, base64, blank, file_name, grid, language, leftward, manner, paged, paragraphs, places, shown, title, web, words},
};
use crate::books::{
    book::{Book, Chapter, File, Kind, Source, Toc},
    kindle, library,
    xml::escape,
};

// ---- zip files -----------------------------------------------------------------------------------

pub struct Pack<W: Write> {
    out: W,
    at: u64,
    list: Vec<u8>,
    count: u16,
}

const LARGE: &str = key("The result would be too large for this kind of file.");
const FULL: &str = key("The file couldn't be saved. Is there enough room?");

const SUMS: [u32; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let (mut c, mut k) = (i as u32, 0);
        while k < 8 {
            c = if c & 1 == 1 { 0xedb8_8320 ^ c >> 1 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

fn sum(b: &[u8]) -> u32 {
    !b.iter().fold(!0, |c, b| SUMS[(c as u8 ^ b) as usize] ^ c >> 8)
}

impl<W: Write> Pack<W> {
    pub fn new(out: W) -> Self {
        Self { out, at: 0, list: Vec::new(), count: 0 }
    }

    /// Adds a file. Pictures are packed already and the first file of an EPUB must not be.
    pub fn add(&mut self, name: &str, bytes: &[u8], squeeze: bool) -> Result<(), String> {
        let packed = if squeeze { miniz_oxide::deflate::compress_to_vec(bytes, 6) } else { Vec::new() };
        let (how, data) = if squeeze && packed.len() < bytes.len() { (8u16, &packed[..]) } else { (0, bytes) };
        let end = self.at + (30 + name.len() + data.len()) as u64;
        if bytes.len() as u64 > u32::MAX as u64 || end + (self.list.len() as u64) > 0xf000_0000 || self.count == u16::MAX - 1 {
            return Err(tr(LARGE).into());
        }
        // Names in UTF-8, and no time: the same document gives the same file.
        let mut h = Vec::new();
        for v in [20, if name.is_ascii() { 0 } else { 0x800 }, how, 0, 0x21] {
            h.extend(v.to_le_bytes());
        }
        for v in [sum(bytes), data.len() as u32, bytes.len() as u32] {
            h.extend(v.to_le_bytes());
        }
        h.extend((name.len() as u16).to_le_bytes());
        h.extend([0; 2]);
        let put = |out: &mut W, b: &[u8]| out.write_all(b).map_err(|_| tr(FULL).to_string());
        for b in [b"PK\x03\x04", &h[..], name.as_bytes(), data] {
            put(&mut self.out, b)?;
        }
        self.list.extend(b"PK\x01\x02\x14\0");
        self.list.extend(h);
        self.list.extend([0; 10]);
        self.list.extend((self.at as u32).to_le_bytes());
        self.list.extend(name.as_bytes());
        (self.at, self.count) = (end, self.count + 1);
        Ok(())
    }

    pub fn finish(mut self) -> Result<W, String> {
        let mut end = b"PK\x05\x06\0\0\0\0".to_vec();
        end.extend(self.count.to_le_bytes());
        end.extend(self.count.to_le_bytes());
        end.extend((self.list.len() as u32).to_le_bytes());
        end.extend((self.at as u32).to_le_bytes());
        end.extend([0; 2]);
        self.out.write_all(&self.list).and_then(|_| self.out.write_all(&end)).and_then(|_| self.out.flush()).map_err(|_| tr(FULL))?;
        Ok(self.out)
    }
}

// ---- pictures --------------------------------------------------------------------------------------

/// What a picture really is. Files are often named wrong.
pub(super) fn sniff(b: &[u8]) -> Option<&'static str> {
    Some(match b {
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'B', b'M', ..] if b.len() > 30 => "image/bmp",
        _ if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") => "image/webp",
        _ if String::from_utf8_lossy(&b[..b.len().min(4000)]).trim_start_matches(['\u{feff}', ' ', '\n', '\r', '\t']).starts_with('<') && b[..b.len().min(8000)].windows(4).any(|w| w == b"<svg") => "image/svg+xml",
        _ => return None,
    })
}

pub(super) fn ending(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        _ => "svg",
    }
}

/// A drawing that only draws: no scripts, and nothing from outside of it.
pub(super) fn safe_svg(b: &[u8]) -> bool {
    let Ok(t) = std::str::from_utf8(b) else { return false };
    let t = t.to_ascii_lowercase();
    let bad = ["script", "<!entity", "foreignobject", "@import", "<?xml-stylesheet", "<iframe", "<audio", "<video"].iter().any(|w| t.contains(w));
    let after = |what: &str, ok: &[&str]| t.match_indices(what).all(|(i, _)| ok.iter().any(|o| t[i + what.len()..].trim_start_matches([' ', '"', '\'', '\n', '\r', '\t', '=']).starts_with(o)));
    // onload="..." and the like.
    let events = t.split(char::is_whitespace).any(|w| w.starts_with("on") && w[2..].find('=').is_some_and(|e| e > 0 && w[2..2 + e].bytes().all(|b| b.is_ascii_lowercase())));
    b.len() < 32 << 20 && !bad && !events && after("href", &["#", "data:image/"]) && after("url(", &["#", "data:"])
}

#[derive(Clone)]
pub(super) struct Drawn {
    pub bytes: Arc<[u8]>,
    pub mime: &'static str,
    pub size: (u32, u32),
}

/// A picture as JPEG, PNG, GIF or SVG, which every program opens. WebP and BMP are drawn anew.
pub(super) fn drawn(p: &Picture) -> Option<Drawn> {
    let mime = sniff(&p.bytes)?;
    match mime {
        "image/svg+xml" => safe_svg(&p.bytes).then(|| Drawn { bytes: p.bytes.clone(), mime, size: svg_size(&p.bytes) }),
        "image/webp" | "image/bmp" => redrawn(&p.bytes, p.bytes.get(12..16) == Some(b"VP8 ")),
        _ => {
            let size = image::ImageReader::new(std::io::Cursor::new(&p.bytes[..])).with_guessed_format().ok()?.into_dimensions().ok()?;
            (size.0 > 0 && size.1 > 0).then(|| Drawn { bytes: p.bytes.clone(), mime, size })
        }
    }
}

/// As JPEG if it's a photo, else as PNG.
pub(super) fn redrawn(bytes: &[u8], photo: bool) -> Option<Drawn> {
    let img = library::picture(bytes)?;
    let mut out = std::io::Cursor::new(Vec::new());
    let mime = if photo && !img.color().has_alpha() {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(&img.to_rgb8()).ok()?;
        "image/jpeg"
    } else {
        img.write_to(&mut out, image::ImageFormat::Png).ok()?;
        "image/png"
    };
    Some(Drawn { bytes: out.into_inner().into(), mime, size: (img.width(), img.height()) })
}

fn svg_size(b: &[u8]) -> (u32, u32) {
    let t = String::from_utf8_lossy(b);
    let tag = t.find("<svg").map_or("", |i| t[i..].split('>').next().unwrap_or(""));
    let get = |name: &str| tag.split_once(name)?.1.trim_start_matches([' ', '=']).strip_prefix(['"', '\''])?.split(['"', '\'']).next();
    let length = |v: &str| {
        let cut = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
        let by = match v[cut..].trim() {
            "" | "px" => 1.0,
            "pt" => 4.0 / 3.0,
            "mm" => 96.0 / 25.4,
            "cm" => 96.0 / 2.54,
            "in" => 96.0,
            _ => return None,
        };
        v[..cut].parse::<f32>().ok().map(|n| n * by).filter(|n| (1.0..20_000.0).contains(n))
    };
    let view: Vec<f32> = get("viewBox").unwrap_or("").split([' ', ',']).filter_map(|n| n.parse().ok()).collect();
    let view = (view.len() == 4 && (1.0..1e6).contains(&view[2]) && (1.0..1e6).contains(&view[3])).then(|| (view[2], view[3]));
    let (w, h) = match (get(" width").and_then(length), get(" height").and_then(length), view) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(v)) => (w, w * v.1 / v.0),
        (None, Some(h), Some(v)) => (h * v.0 / v.1, h),
        (_, _, Some(v)) => v,
        _ => (300.0, 150.0),
    };
    ((w as u32).clamp(1, 20_000), (h as u32).clamp(1, 20_000))
}

/// How large a picture is on paper, in points, within what there is room for.
pub(super) fn fit(size: (u32, u32), width: Option<f32>, most: (f32, f32)) -> (f32, f32) {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let wide = width.filter(|w| w.is_finite() && *w >= 1.0).unwrap_or(w * 0.75);
    let wide = wide.min(most.0).min(most.1 * w / h).max(1.0);
    (wide, (wide * h / w).max(1.0))
}

/// The pictures of a document that can be shown.
pub(super) fn pictures(doc: &Doc) -> HashMap<usize, Drawn> {
    shown(doc).into_iter().filter_map(|i| Some((i, drawn(&doc.pictures[i])?))).collect()
}

// ---- chapters --------------------------------------------------------------------------------------

fn weight(b: &Block) -> usize {
    match b {
        Block::Heading(_, t) | Block::Para(t, _) => 40 + t.iter().map(|i| if let Inline::Text(t, _) = i { t.len() + 10 } else { 60 }).sum::<usize>(),
        Block::Code(t) => t.len(),
        Block::Quote(b) => b.iter().map(weight).sum(),
        Block::List(_, i) => i.iter().flatten().map(weight).sum(),
        Block::Table(t) => t.rows.iter().flatten().map(|c| 20 + c.blocks.iter().map(weight).sum::<usize>()).sum(),
        _ => 20,
    }
}

/// The document cut where a chapter starts. A file of a book should stay small, too: some readers
/// take long over each.
fn chapters(doc: &Doc) -> Vec<&[Block]> {
    let mut counts = [0; 7];
    for b in &doc.blocks {
        if let Block::Heading(n, _) = b {
            counts[(*n).clamp(1, 6) as usize] += 1;
        }
    }
    // One heading above all others is the title.
    let level = (1..7).find(|l| counts[*l] > 1).or((1..7).find(|l| counts[*l] > 0)).unwrap_or(0) as u8;
    let (mut out, mut from, mut size, mut text) = (Vec::new(), 0, 0, false);
    for (i, b) in doc.blocks.iter().enumerate() {
        let w = weight(b);
        let cut = match b {
            Block::PageBreak => true,
            Block::Heading(n, _) if *n <= level => text,
            Block::Heading(n, _) if *n == level + 1 => text && size > 60_000,
            _ => size > 0 && size + w > 250_000,
        };
        if cut {
            out.push(&doc.blocks[from..i]);
            (from, size, text) = (i, 0, false);
        }
        size += w;
        text |= !matches!(b, Block::Heading(..) | Block::PageBreak);
    }
    out.push(&doc.blocks[from..]);
    out.retain(|c| c.iter().any(|b| !matches!(b, Block::PageBreak) && !matches!(b, Block::Para(t, _) if t.is_empty())));
    out
}

/// One line of the contents: how deep, its name, and where it is.
struct Entry {
    depth: usize,
    title: String,
    href: String,
}

fn contents(doc: &Doc, parts: &[&[Block]]) -> Vec<Entry> {
    let (mut out, mut open, mut n): (Vec<Entry>, Vec<u8>, usize) = (Vec::new(), Vec::new(), 0);
    for (file, part) in parts.iter().enumerate() {
        for b in *part {
            let Block::Heading(level, t) = b else { continue };
            if t.is_empty() {
                continue;
            }
            let name = plain(t).split_whitespace().collect::<Vec<_>>().join(" ");
            if !name.is_empty() {
                while open.last().is_some_and(|l| l >= level) {
                    open.pop();
                }
                out.push(Entry { depth: open.len(), title: name.chars().take(300).collect(), href: format!("{}#h{n}", file_name(file)) });
                open.push(*level);
            }
            n += 1;
        }
    }
    if out.is_empty() {
        out.push(Entry { depth: 0, title: name(doc), href: file_name(0) });
    }
    out
}

/// The contents as a list in a list, however such a thing is written.
fn nested(all: &[Entry], list: [&str; 2], end: &str, item: impl Fn(usize, &Entry) -> String) -> String {
    let (mut out, mut open) = (String::new(), 0);
    for (i, e) in all.iter().enumerate() {
        if open > e.depth {
            for _ in e.depth + 1..open {
                out += &format!("{end}{}", list[1]);
            }
            out += end;
        } else {
            out += list[0];
        }
        open = e.depth + 1;
        out += &item(i, e);
    }
    for _ in 0..open {
        out += &format!("{end}{}", list[1]);
    }
    out
}

fn name(doc: &Doc) -> String {
    let t = doc.meta.title.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() { title(doc) } else { t }
}

/// Every chapter as a page, and for each whether there is a picture in it.
fn written(doc: &Doc, parts: &[&[Block]], how: For, src: &dyn Fn(usize) -> Option<String>) -> Vec<String> {
    let known = places(doc);
    let mut spots = HashMap::new();
    for (file, part) in parts.iter().enumerate() {
        super::to_text::each(part, &mut |t| {
            if let super::to_text::Thing::Inline(Inline::Anchor(a)) = t {
                if let Some(n) = known.get(a.as_str()) {
                    spots.entry(a.as_str()).or_insert((file, *n));
                }
            }
        });
    }
    let mut page = Page::new(how, src, &spots);
    let mut out = Vec::new();
    for (file, part) in parts.iter().enumerate() {
        page.file = file;
        page.blocks(part);
        page.footnotes();
        out.push(std::mem::take(&mut page.out));
    }
    out
}

// ---- EPUB --------------------------------------------------------------------------------------------

fn css(m: Manner, lang: &str, vertical: bool) -> String {
    let mut css = String::from("body{margin:0 3%;line-height:1.5}h1,h2,h3,h4,h5,h6{line-height:1.3;margin:1.5em 0 .8em;page-break-after:avoid;break-after:avoid}h1{font-size:1.5em}h2{font-size:1.3em}h3{font-size:1.15em}h4,h5,h6{font-size:1em}\np{margin:0 0 .8em}.pic{margin:1em 0}img{max-width:100%;max-height:100%}.cover{text-align:center;margin:0}blockquote{margin:1em 0 1em 1.5em}li p{margin:.2em 0}pre{white-space:pre-wrap;font-size:.85em}code{font-family:monospace}hr{border:0;border-top:1px solid;width:30%;margin:1.5em auto}\ntable{border-collapse:collapse;margin:1em 0;font-size:.9em}table.small{font-size:.75em}table.tiny{font-size:.6em}th,td{border:1px solid #999;padding:.3em .5em;text-align:left;vertical-align:top}td p,th p{margin:0 0 .3em}sup,sub{line-height:0;font-size:.7em}rt{font-size:.5em}.n a{text-decoration:none}.notes{margin:2em 0 0;border-top:1px solid #999;padding-top:.5em;font-size:.9em}\n");
    if vertical {
        css += "html{-epub-writing-mode:vertical-rl;-webkit-writing-mode:vertical-rl;writing-mode:vertical-rl}body{margin:3% 0}h1,h2,h3,h4,h5,h6{margin:0 1.5em 0 .8em}.pic{margin:0 1em}blockquote{margin:1.5em 1em 0}hr{border:0;border-right:1px solid;width:auto;height:30%;margin:auto 1.5em}.notes{margin:0 2em 0 0;border-top:0;border-right:1px solid #999;padding:0 .5em 0 0}\n";
    }
    css + &paragraphs(m, lang)
}

const XHTML: &str = "application/xhtml+xml";

/// EPUB 3, with the contents of EPUB 2 for old readers.
pub fn epub(doc: &Doc) -> Result<Vec<u8>, String> {
    let lang = language(doc);
    let code = if lang.is_empty() { "und" } else { &lang };
    let comic = paged(doc);
    let drawn = pictures(doc);
    // Numbered as they are first seen.
    let order: Vec<usize> = shown(doc).into_iter().filter(|i| drawn.contains_key(i)).collect();
    let files: HashMap<usize, String> = order.iter().enumerate().map(|(n, i)| (*i, format!("p{n}.{}", ending(drawn[i].mime)))).collect();
    let src = |i: usize| files.get(&i).cloned();
    let dir = if leftward(&lang) { " dir=\"rtl\"" } else { "" };
    let page = |title: &str, head: &str, body: &str| {
        format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" lang=\"{code}\" xml:lang=\"{code}\"{dir}>\n<head>\n<meta charset=\"utf-8\"/>\n<title>{}</title>\n{head}<link rel=\"stylesheet\" type=\"text/css\" href=\"style.css\"/>\n</head>\n{body}\n</html>\n", escape(title))
    };
    let name = name(doc);
    let mut made: Vec<String> = Vec::new();
    let toc;
    if comic {
        for b in &doc.blocks {
            let Block::Picture(s) = b else { continue };
            let Some(p) = drawn.get(&s.picture) else { continue };
            let (w, h) = p.size;
            let body = format!("<body><div class=\"cover\"><img src=\"{}\" alt=\"{}\" width=\"{w}\" height=\"{h}\"/></div></body>", files[&s.picture], escape(&s.alt));
            made.push(page(&name, &format!("<meta name=\"viewport\" content=\"width={w}, height={h}\"/>\n"), &body));
        }
        if made.is_empty() {
            return Err(tr("None of the pictures could be read.").into());
        }
        toc = vec![Entry { depth: 0, title: name.clone(), href: file_name(0) }];
    } else {
        let mut parts = chapters(doc);
        if parts.is_empty() {
            parts.push(&[]);
        }
        toc = contents(doc, &parts);
        for (n, body) in written(doc, &parts, For::Epub, &src).iter().enumerate() {
            let file = file_name(n);
            let title = toc.iter().find(|e| e.href.starts_with(&format!("{file}#"))).map_or(name.as_str(), |e| e.title.as_str());
            made.push(page(title, "", &format!("<body>\n{body}</body>")));
        }
    }

    let mut zip = Pack::new(Vec::new());
    zip.add("mimetype", b"application/epub+zip", false)?;
    zip.add("META-INF/container.xml", b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>", true)?;

    let cover = doc.cover.or(order.first().copied().filter(|_| comic)).filter(|c| drawn.contains_key(c));
    let (mut items, mut spine, mut guide) = (String::new(), String::new(), String::new());
    for i in &order {
        let (f, kind) = (&files[i], if cover == Some(*i) { " properties=\"cover-image\"" } else { "" });
        let id = if cover == Some(*i) { "cover-image" } else { f.split('.').next().unwrap_or("") };
        items += &format!("<item id=\"{id}\" href=\"{f}\" media-type=\"{}\"{kind}/>\n", drawn[i].mime);
    }
    if let Some(c) = cover.filter(|_| !comic) {
        zip.add("OEBPS/cover.xhtml", page(&name, "", &format!("<body epub:type=\"cover\" style=\"margin:0\"><div class=\"cover\"><img src=\"{}\" alt=\"{}\"/></div></body>", files[&c], escape(&name))).as_bytes(), true)?;
        items += &format!("<item id=\"cover\" href=\"cover.xhtml\" media-type=\"{XHTML}\"/>\n");
        spine += "<itemref idref=\"cover\"/>\n";
        guide = "<guide><reference type=\"cover\" title=\"Cover\" href=\"cover.xhtml\"/></guide>\n".into();
    }
    for (n, p) in made.iter().enumerate() {
        let f = file_name(n);
        zip.add(&format!("OEBPS/{f}"), p.as_bytes(), true)?;
        items += &format!("<item id=\"c{n}\" href=\"{f}\" media-type=\"{XHTML}\"/>\n");
        spine += &format!("<itemref idref=\"c{n}\"/>\n");
    }

    let m = &doc.meta;
    // The same document always gets the same number.
    let mut hash = <sha2::Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut hash, format!("{}\n{}\n", m.title, m.author));
    made.iter().for_each(|p| sha2::Digest::update(&mut hash, p));
    let hash = sha2::Digest::finalize(hash);
    let hex: String = hash[..16].iter().enumerate().map(|(i, b)| format!("{:02x}", if i == 6 { b & 15 | 0x50 } else if i == 8 { b & 63 | 128 } else { *b })).collect();
    let uid = format!("urn:uuid:{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]);
    let mut facts = String::new();
    if !m.author.trim().is_empty() {
        facts += &format!("<dc:creator id=\"author\">{}</dc:creator>\n<meta refines=\"#author\" property=\"role\" scheme=\"marc:relators\">aut</meta>\n", escape(m.author.trim()));
    }
    if !m.series.trim().is_empty() {
        let s = escape(m.series.trim());
        facts += &format!("<meta property=\"belongs-to-collection\" id=\"series\">{s}</meta>\n<meta refines=\"#series\" property=\"collection-type\">series</meta>\n<meta name=\"calibre:series\" content=\"{s}\"/>\n");
        if m.number > 0.0 {
            facts += &format!("<meta refines=\"#series\" property=\"group-position\">{0}</meta>\n<meta name=\"calibre:series_index\" content=\"{0}\"/>\n", m.number);
        }
    }
    if cover.is_some() {
        facts += "<meta name=\"cover\" content=\"cover-image\"/>\n";
    }
    if comic {
        facts += "<meta property=\"rendition:layout\">pre-paginated</meta>\n<meta property=\"rendition:spread\">auto</meta>\n";
    }
    let way = if doc.vertical || leftward(&lang) { " page-progression-direction=\"rtl\"" } else { "" };
    let opf = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"uid\" xml:lang=\"{code}\">\n<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n<dc:identifier id=\"uid\">{uid}</dc:identifier>\n<dc:title>{}</dc:title>\n<dc:language>{code}</dc:language>\n{facts}<meta property=\"dcterms:modified\">{}</meta>\n</metadata>\n<manifest>\n<item id=\"nav\" href=\"nav.xhtml\" media-type=\"{XHTML}\" properties=\"nav\"/>\n<item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>\n<item id=\"css\" href=\"style.css\" media-type=\"text/css\"/>\n{items}</manifest>\n<spine toc=\"ncx\"{way}>\n{spine}</spine>\n{guide}</package>\n",
        escape(&name),
        now()
    );
    zip.add("OEBPS/content.opf", opf.as_bytes(), true)?;
    let list = nested(&toc, ["<ol>\n", "</ol>\n"], "</li>\n", |_, e| format!("<li><a href=\"{}\">{}</a>", e.href, escape(&e.title)));
    let word = match lang.get(..2) {
        Some("ja") => "目次",
        Some("zh") => "目录",
        Some("de") => "Inhalt",
        Some("fr") => "Sommaire",
        Some("ru") => "Содержание",
        Some("nl") => "Inhoud",
        Some("es") => "Índice",
        _ => "Contents",
    };
    zip.add("OEBPS/nav.xhtml", page(word, "", &format!("<body><nav epub:type=\"toc\" id=\"toc\"><h1>{word}</h1>\n{list}</nav></body>")).as_bytes(), true)?;
    let points = nested(&toc, ["", ""], "</navPoint>\n", |i, e| format!("<navPoint id=\"n{0}\" playOrder=\"{0}\"><navLabel><text>{1}</text></navLabel><content src=\"{2}\"/>", i + 1, escape(&e.title), e.href));
    let deep = toc.iter().map(|e| e.depth).max().unwrap_or(0) + 1;
    let ncx = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\" xml:lang=\"{code}\"><head><meta name=\"dtb:uid\" content=\"{uid}\"/><meta name=\"dtb:depth\" content=\"{deep}\"/><meta name=\"dtb:totalPageCount\" content=\"0\"/><meta name=\"dtb:maxPageNumber\" content=\"0\"/></head><docTitle><text>{}</text></docTitle><navMap>\n{points}</navMap></ncx>\n", escape(&name));
    zip.add("OEBPS/toc.ncx", ncx.as_bytes(), true)?;
    let css = if comic { "body,div{margin:0;padding:0}img{display:block}".into() } else { css(manner(doc), &lang, doc.vertical) };
    zip.add("OEBPS/style.css", css.as_bytes(), true)?;
    for i in &order {
        zip.add(&format!("OEBPS/{}", files[i]), &drawn[i].bytes, drawn[i].mime == "image/svg+xml")?;
    }
    zip.finish()
}

/// The time as 2026-12-08T16:30:00Z.
pub(super) fn now() -> String {
    let t = crate::settings::now();
    let (day, s) = ((t / 86400) as i64 + 719_468, t % 86400);
    let era = day / 146_097;
    let d = day % 146_097;
    let y = (d - d / 1460 + d / 36_524 - d / 146_096) / 365;
    let d = d - (365 * y + y / 4 - y / 100);
    let m = (5 * d + 2) / 153;
    let (month, date) = (if m < 10 { m + 3 } else { m - 9 }, d - (153 * m + 2) / 5 + 1);
    format!("{:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}Z", y + era * 400 + i64::from(month < 3), s / 3600, s / 60 % 60, s % 60)
}

// ---- FB2 -----------------------------------------------------------------------------------------------

#[derive(Default)]
struct Section {
    level: u8,
    title: String,
    /// Whether it is a picture, and how it is written.
    body: Vec<(bool, String)>,
    subs: Vec<Section>,
}

impl Section {
    fn write(mut self, out: &mut String) {
        *out += "<section>";
        if !self.title.is_empty() {
            *out += &format!("<title>{}</title>\n", self.title);
        }
        // Text and sections don't go into the same section.
        if !self.subs.is_empty() && !self.body.is_empty() {
            let body = std::mem::take(&mut self.body);
            self.subs.insert(0, Section { body, ..Default::default() });
        }
        if self.subs.is_empty() {
            // One picture may come first, then there has to be something else.
            let at = usize::from(self.body.first().is_some_and(|b| b.0));
            if self.body.get(at).is_none_or(|b| b.0) {
                self.body.insert(at, (false, "<empty-line/>".into()));
            }
            self.body.iter().for_each(|b| *out += &format!("{}\n", b.1));
        }
        self.subs.into_iter().for_each(|s| s.write(out));
        *out += "</section>\n";
    }
}

struct Fb<'a> {
    files: HashMap<usize, String>,
    places: HashMap<&'a str, usize>,
    notes: Vec<&'a [Block]>,
    note: bool,
    link: bool,
}

pub fn fb2(doc: &Doc) -> Result<Vec<u8>, String> {
    // JPEG and PNG are all it knows.
    let drawn: HashMap<usize, Drawn> = pictures(doc).into_iter().filter_map(|(i, d)| Some((i, if d.mime == "image/gif" { redrawn(&d.bytes, false)? } else { d }))).filter(|d| d.1.mime != "image/svg+xml").collect();
    let order: Vec<usize> = shown(doc).into_iter().filter(|i| drawn.contains_key(i)).collect();
    let files = order.iter().enumerate().map(|(n, i)| (*i, format!("p{n}.{}", ending(drawn[i].mime)))).collect();
    let mut fb = Fb { files, places: HashMap::new(), notes: Vec::new(), note: false, link: false };
    let known = places(doc);
    fb.spots(&doc.blocks, &known);
    let mut open = vec![Section::default()];
    let close = |open: &mut Vec<Section>| {
        if let (Some(s), Some(up)) = (open.pop(), open.last_mut()) {
            up.subs.push(s);
        }
    };
    for b in &doc.blocks {
        match b {
            Block::Heading(n, t) if !blank(t) => {
                while open.len() > 1 && open.last().is_some_and(|s| s.level >= *n) {
                    close(&mut open);
                }
                open.push(Section { level: *n, title: fb.para(t, "p").concat(), ..Default::default() });
            }
            b => {
                let mut body = std::mem::take(&mut open.last_mut().ok_or("")?.body);
                fb.block(b, "", false, &mut body);
                open.last_mut().ok_or("")?.body = body;
            }
        }
    }
    while open.len() > 1 {
        close(&mut open);
    }
    let mut root = open.pop().unwrap_or_default();
    if !root.body.is_empty() || root.subs.is_empty() {
        root.subs.insert(0, Section { body: std::mem::take(&mut root.body), ..Default::default() });
    }

    let m = &doc.meta;
    let author = |a: &str| match a.rsplit_once(' ') {
        Some((first, last)) => format!("<author><first-name>{}</first-name><last-name>{}</last-name></author>\n", escape(first), escape(last)),
        None => format!("<author><nickname>{}</nickname></author>\n", escape(a)),
    };
    let authors: String = m.author.split(", ").map(|a| author(a.trim())).collect();
    let cover = doc.cover.and_then(|c| fb.files.get(&c)).map(|f| format!("<coverpage><image l:href=\"#{f}\"/></coverpage>\n")).unwrap_or_default();
    let lang = language(doc);
    let series = if m.series.trim().is_empty() { String::new() } else { format!("<sequence name=\"{}\"{}/>\n", escape(m.series.trim()), if m.number > 0.0 { format!(" number=\"{}\"", m.number as u32) } else { String::new() }) };
    let time = now();
    let day = &time[..10];
    let id = format!("shorui-{:08x}", sum(format!("{}\n{}\n{}", m.title, m.author, words(&doc.blocks)).as_bytes()));
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\" xmlns:l=\"http://www.w3.org/1999/xlink\">\n<description>\n<title-info>\n<genre>prose_contemporary</genre>\n{authors}<book-title>{}</book-title>\n{cover}<lang>{}</lang>\n{series}</title-info>\n<document-info>\n<author><nickname>Shorui</nickname></author>\n<program-used>Shorui</program-used>\n<date value=\"{day}\">{day}</date>\n<id>{id}</id>\n<version>1.0</version>\n</document-info>\n</description>\n<body>\n",
        escape(&name(doc)),
        if lang.is_empty() { "en" } else { &lang }
    );
    root.subs.into_iter().for_each(|s| s.write(&mut out));
    out += "</body>\n";
    if !fb.notes.is_empty() {
        fb.note = true;
        out += "<body name=\"notes\">\n";
        for (i, b) in std::mem::take(&mut fb.notes).into_iter().enumerate() {
            let mut body = Vec::new();
            b.iter().for_each(|b| fb.block(b, "", false, &mut body));
            let mut text = String::new();
            Section { title: format!("<p>{}</p>", i + 1), body, ..Default::default() }.write(&mut text);
            out += &text.replacen("<section>", &format!("<section id=\"n{}\">", i + 1), 1);
        }
        out += "</body>\n";
    }
    for i in order {
        out += &format!("<binary id=\"{}\" content-type=\"{}\">", fb.files[&i], drawn[&i].mime);
        out += &base64(&drawn[&i].bytes);
        out += "</binary>\n";
    }
    out += "</FictionBook>\n";
    Ok(out.into_bytes())
}

impl<'a> Fb<'a> {
    /// A paragraph has one name at most, so all anchors in it share the first one's.
    fn spots(&mut self, blocks: &'a [Block], known: &HashMap<&'a str, usize>) {
        for b in blocks {
            match b {
                Block::Heading(_, t) | Block::Para(t, _) if !blank(t) => {
                    let mut first = None;
                    for a in t.iter().filter_map(|i| if let Inline::Anchor(a) = i { known.get_key_value(a.as_str()) } else { None }) {
                        let n = *first.get_or_insert(*a.1);
                        self.places.entry(*a.0).or_insert(n);
                    }
                }
                Block::Quote(b) => self.spots(b, known),
                Block::List(_, i) => i.iter().for_each(|i| self.spots(i, known)),
                _ => {}
            }
        }
    }

    /// A paragraph, or several where it has new lines.
    fn para(&mut self, text: &'a [Inline], tag: &str) -> Vec<String> {
        let id = text.iter().find_map(|i| if let Inline::Anchor(a) = i { self.places.get(a.as_str()).copied() } else { None });
        let mut out = Vec::new();
        for line in text.split(|i| matches!(i, Inline::Break)) {
            let mut t = String::new();
            self.inline(line, &mut t);
            let t = t.trim_matches([' ', '\n']);
            if !t.is_empty() {
                let id = id.filter(|_| out.is_empty()).map(|n| format!(" id=\"a{n}\"")).unwrap_or_default();
                out.push(format!("<{tag}{id}>{t}</{tag}>"));
            }
        }
        out
    }

    fn inline(&mut self, text: &'a [Inline], out: &mut String) {
        for i in text {
            match i {
                Inline::Text(t, s) => fb_text(t, *s, out),
                Inline::Break => out.push(' '),
                Inline::Link(to, t) => {
                    let to = match to.strip_prefix('#') {
                        Some(n) => self.places.get(n).map(|n| format!("#a{n}")),
                        None => web(to),
                    };
                    match to.filter(|_| !self.link && !blank(t)) {
                        Some(to) => {
                            *out += &format!("<a l:href=\"{}\">", escape(&to));
                            self.link = true;
                            self.inline(t, out);
                            self.link = false;
                            *out += "</a>";
                        }
                        None => self.inline(t, out),
                    }
                }
                Inline::Anchor(_) => {}
                Inline::Ruby(t, r) => {
                    self.inline(t, out);
                    if !r.trim().is_empty() {
                        *out += &format!("（{}）", escape(r));
                    }
                }
                Inline::Picture(s) if !self.link => *out += &self.picture(s),
                Inline::Picture(_) => {}
                Inline::Note(b) if self.note || self.link => *out += &format!(" [{}]", escape(&words(b))),
                Inline::Note(b) => {
                    self.notes.push(b);
                    *out += &format!("<a l:href=\"#n{0}\" type=\"note\">[{0}]</a>", self.notes.len());
                }
            }
        }
    }

    fn picture(&self, s: &Shown) -> String {
        self.files.get(&s.picture).map(|f| format!("<image l:href=\"#{f}\" alt=\"{}\"/>", escape(&s.alt))).unwrap_or_default()
    }

    /// `lead` stands before each paragraph: there are no lists.
    fn block(&mut self, b: &'a Block, lead: &str, quote: bool, out: &mut Vec<(bool, String)>) {
        let first = |p: String| match p.find('>').filter(|_| !lead.is_empty()) {
            Some(i) => (false, format!("{}{lead}{}", &p[..=i], &p[i + 1..])),
            None => (false, p),
        };
        match b {
            Block::Para(t, _) if t.is_empty() => out.push((false, "<empty-line/>".into())),
            // In a list or a quote.
            Block::Heading(_, t) => out.extend(self.para(t, "subtitle").into_iter().map(first)),
            Block::Para(t, _) => out.extend(self.para(t, "p").into_iter().map(first)),
            Block::Code(t) => {
                for l in t.lines() {
                    let spaces = l.len() - l.trim_start().len();
                    let l = format!("{}{}", "\u{a0}".repeat(spaces), escape(l.trim()));
                    out.push(if l.is_empty() { (false, "<empty-line/>".into()) } else { first(format!("<p><code>{l}</code></p>")) });
                }
            }
            Block::Quote(b) => {
                let mut inner = Vec::new();
                b.iter().for_each(|b| self.block(b, lead, true, &mut inner));
                if quote || inner.is_empty() {
                    return out.append(&mut inner);
                }
                let all: String = inner.into_iter().map(|b| b.1).collect();
                out.push((false, format!("<cite>{all}</cite>")));
            }
            Block::List(start, items) => {
                for (n, i) in items.iter().enumerate() {
                    let mark = start.map_or("• ".into(), |s| format!("{}. ", s.saturating_add(n as u32)));
                    // Nested lists stand further in.
                    let space: String = lead.chars().take_while(|c| *c == '\u{2003}').collect();
                    for (k, b) in i.iter().enumerate() {
                        let deeper = matches!(b, Block::List(..));
                        let lead = if deeper { format!("{space}\u{2003}x") } else if k == 0 { format!("{space}{mark}") } else { space.clone() };
                        self.block(b, &lead, quote, out);
                    }
                }
            }
            Block::Table(t) => {
                let t = self.table(t);
                if !t.is_empty() {
                    out.push((false, t));
                }
            }
            Block::Picture(s) => {
                let p = self.picture(s);
                if !p.is_empty() {
                    out.push(if quote { (false, format!("<p>{p}</p>")) } else { (true, p) });
                }
            }
            Block::Rule => out.push((false, "<subtitle>* * *</subtitle>".into())),
            Block::PageBreak => {}
        }
    }

    fn table(&mut self, t: &'a Table) -> String {
        let mut out = String::new();
        for (r, row) in grid(t).iter().enumerate() {
            let tag = if r < t.head { "th" } else { "td" };
            let mut line = String::new();
            for s in row {
                match s {
                    Slot::Cell(c, across, down) => {
                        let a = if *across > 1 { format!(" colspan=\"{across}\"") } else { String::new() };
                        let d = if *down > 1 { format!(" rowspan=\"{down}\"") } else { String::new() };
                        let mut parts = Vec::new();
                        self.cell(&c.blocks, &mut parts);
                        line += &format!("<{tag}{a}{d}>{}</{tag}>", parts.join(" "));
                    }
                    Slot::Empty => line += &format!("<{tag}/>"),
                    Slot::Below(_) | Slot::Covered => {}
                }
            }
            if line.is_empty() {
                line = format!("<{tag}/>");
            }
            out += &format!("<tr>{line}</tr>");
        }
        if out.is_empty() { out } else { format!("<table>{out}</table>") }
    }

    fn cell(&mut self, blocks: &'a [Block], out: &mut Vec<String>) {
        for b in blocks {
            match b {
                Block::Para(t, _) | Block::Heading(_, t) => {
                    let mut line = String::new();
                    self.inline(t, &mut line);
                    out.push(line);
                }
                Block::Quote(b) => self.cell(b, out),
                Block::List(_, items) => items.iter().for_each(|i| {
                    out.push("•".into());
                    self.cell(i, out);
                }),
                Block::Picture(s) => out.push(self.picture(s)),
                b => out.push(escape(&words(std::slice::from_ref(b)))),
            }
        }
    }
}

fn fb_text(t: &str, s: Style, out: &mut String) {
    let tags = [(s.bold, "strong"), (s.italic, "emphasis"), (s.strike, "strikethrough"), (s.raised, "sup"), (s.lowered && !s.raised, "sub"), (s.code, "code")];
    tags.iter().filter(|t| t.0).for_each(|t| *out += &format!("<{}>", t.1));
    *out += &escape(t);
    tags.iter().rev().filter(|t| t.0).for_each(|t| *out += &format!("</{}>", t.1));
}

// ---- MOBI ------------------------------------------------------------------------------------------------

/// The pages of a book, held in memory.
struct Held(HashMap<String, (Arc<[u8]>, &'static str)>);

impl Source for Held {
    fn get(&self, href: &str) -> Option<File> {
        self.0.get(href).map(|(b, mime)| File { bytes: b.to_vec(), mime })
    }
}

pub fn mobi(doc: &Doc) -> Result<Vec<u8>, String> {
    let mut drawn = pictures(doc);
    drawn.retain(|_, d| d.mime != "image/svg+xml");
    let src = |i: usize| drawn.get(&i).map(|d| format!("p{i}.{}", ending(d.mime)));
    let mut files: HashMap<String, (Arc<[u8]>, &'static str)> = HashMap::new();
    let chapter = |href: String| Chapter { href, size: 1, spread: None, aside: false };
    let (mut spine, mut toc) = (Vec::new(), Vec::new());
    let comic = paged(doc);
    if comic {
        spine.extend(doc.blocks.iter().filter_map(|b| if let Block::Picture(s) = b { src(s.picture) } else { None }).map(chapter));
        if spine.is_empty() {
            return Err(tr("None of the pictures could be read.").into());
        }
    } else {
        let parts = chapters(doc);
        let lang = language(doc);
        files.insert("style.css".into(), (paragraphs(manner(doc), &lang).into_bytes().into(), "text/css"));
        for (n, body) in written(doc, &parts, For::Kindle, &src).iter().enumerate() {
            let page = format!("<html><head><link rel=\"stylesheet\" href=\"style.css\"/></head><body>{body}</body></html>");
            files.insert(file_name(n), (page.into_bytes().into(), "application/xhtml+xml"));
            spine.push(chapter(file_name(n)));
        }
        toc.extend(contents(doc, &parts).into_iter().filter(|e| e.href.contains('#')).map(|e| Toc { title: e.title, href: e.href, depth: e.depth as u8 }));
    }
    let cover = doc.cover.and_then(src).or_else(|| spine.first().filter(|_| comic).map(|c| c.href.clone()));
    files.extend(drawn.iter().filter_map(|(i, d)| Some((src(*i)?, (d.bytes.clone(), d.mime)))));
    let mut meta = doc.meta.clone();
    (meta.title, meta.language) = (name(doc), language(doc));
    kindle::write(&Book { meta, kind: if comic { Kind::Images } else { Kind::Flow }, spine, toc, rtl: false, vertical: false, cover, source: Box::new(Held(files)) })
}

// ---- CBZ -------------------------------------------------------------------------------------------------

/// Pictures as a comic, one after the other.
pub fn cbz(out: &mut (impl Write + Seek), pages: impl Iterator<Item = Result<Picture, String>>) -> Result<(), String> {
    let mut zip = Pack::new(out);
    let mut n = 0;
    for p in pages {
        let p = p?;
        let (bytes, mime) = match sniff(&p.bytes) {
            Some("image/bmp") => match redrawn(&p.bytes, false) {
                Some(d) => (d.bytes, d.mime),
                None => continue,
            },
            Some("image/svg+xml") | None => continue,
            Some(m) => (p.bytes, m),
        };
        n += 1;
        zip.add(&format!("{n:05}.{}", ending(mime)), &bytes, false)?;
    }
    if n == 0 {
        return Err(tr("There are no pages to save.").into());
    }
    zip.finish().map(|_| ())
}

#[cfg(test)]
pub(super) mod tests {
    use super::{
        super::{
            from_book,
            to_text::tests::{deep, p, png, sample, t, well},
        },
        *,
    };
    use crate::{
        books::{book, zip::Zip},
        convert::doc::Align,
    };

    /// Writes a file, hands it over and takes it away again.
    pub fn with<T>(name: &str, bytes: &[u8], f: impl FnOnce(&std::path::Path) -> T) -> T {
        let dir = std::env::temp_dir().join(format!("shorui-writers-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(name);
        std::fs::write(&file, bytes).unwrap();
        let out = f(&file);
        let _ = std::fs::remove_dir_all(&dir);
        out
    }

    fn back(name: &str, bytes: &[u8]) -> Doc {
        with(name, bytes, |f| from_book::doc(&book::open(f).unwrap()).unwrap())
    }

    pub fn all_well(name: &str, bytes: &[u8]) {
        with(name, bytes, |f| {
            let zip = Zip::open(f).unwrap();
            for n in zip.names().filter(|n| n.ends_with(".xml") || n.ends_with(".xhtml") || n.ends_with(".opf") || n.ends_with(".ncx") || n.ends_with(".rels")) {
                let x = String::from_utf8(zip.read(n).unwrap()).unwrap();
                well(&x);
            }
        });
    }

    fn same(d: &Doc, what: &str) {
        let all = format!("{:?}", d.blocks);
        assert_eq!((d.meta.title.as_str(), d.meta.author.as_str()), ("Ships & <sails>", "Mara Ellery"), "{what}");
        assert!(d.cover.is_some(), "{what}");
        let heads: Vec<_> = d.blocks.iter().filter_map(|b| if let Block::Heading(1, t) = b { Some(plain(t)) } else { None }).collect();
        assert_eq!(heads, ["One & two", "There"], "{what}");
        for s in ["Note([Para([Text(\"The <note>.\"", "Text(\"bold\", Style { bold: true", "Link(\"https://example.com/?a=1&b=2\"", "deep\"", "Text(\"Quoted.\"", "Text(\"The end.\"", "Rule"] {
            assert!(all.contains(s), "{what}: {s}\n{all}");
        }
        assert!(!all.contains("bad()"));
    }

    #[test]
    fn epub_there_and_back() {
        let b = epub(&sample()).unwrap();
        // First, and as it is.
        assert_eq!(&b[..58], [&b"PK\x03\x04"[..], &b[4..8], &[0, 0], &b[10..26], &[8, 0, 0, 0], b"mimetypeapplication/epub+zip"].concat());
        all_well("a.epub", &b);
        let d = back("a.epub", &b);
        same(&d, "epub");
        let all = format!("{:?}", d.blocks);
        assert!(all.contains("Ruby([Text(\"漢字\"") && all.contains("List(Some(3)") && d.blocks.iter().any(|b| matches!(b, Block::Table(t) if t.head == 1)), "{all}");
        for d in [deep(90), Doc::default()] {
            all_well("b.epub", &epub(&d).unwrap());
        }
    }

    #[test]
    fn fb2_there_and_back() {
        let b = fb2(&sample()).unwrap();
        well(std::str::from_utf8(&b).unwrap());
        same(&back("a.fb2", &b), "fb2");
        well(std::str::from_utf8(&fb2(&deep(90)).unwrap()).unwrap());
        well(std::str::from_utf8(&fb2(&Doc::default()).unwrap()).unwrap());
    }

    #[test]
    fn mobi_there_and_back() {
        same(&back("a.mobi", &mobi(&sample()).unwrap()), "mobi");
        mobi(&deep(90)).unwrap();
        mobi(&Doc::default()).unwrap();
    }

    #[test]
    fn upright_lines() {
        let mut d = Doc { vertical: true, blocks: vec![Block::Heading(1, vec![t("一")]), p("吾輩は猫である。"), Block::Para(vec![], Align::Start), p("名前はまだ無い。")], ..Default::default() };
        d.meta.language = "ja".into();
        let b = back("v.epub", &epub(&d).unwrap());
        assert!(b.vertical);
        assert!(matches!(&b.blocks[..], [Block::Heading(..), Block::Para(..), Block::Para(gap, _), Block::Para(..)] if gap.is_empty()), "{:?}", b.blocks);
    }

    #[test]
    fn comics() {
        let mut d = Doc::default();
        for i in 1..4 {
            let picture = d.picture(&png(100 * i, 150), "image/png");
            if i > 1 {
                d.blocks.push(Block::PageBreak);
            }
            d.blocks.push(Block::Picture(Shown { picture, ..Default::default() }));
        }
        let mut z = std::io::Cursor::new(Vec::new());
        cbz(&mut z, d.pictures.iter().cloned().map(Ok)).unwrap();
        for (name, b) in [("c.epub", epub(&d).unwrap()), ("c.cbz", z.into_inner()), ("c.mobi", mobi(&d).unwrap())] {
            with(name, &b, |f| {
                let book = book::open(f).unwrap();
                let mut sizes = Vec::new();
                from_book::pages(&book, &mut |p| Ok(sizes.push(image::load_from_memory(&p.bytes).unwrap().width()))).unwrap();
                assert_eq!(sizes.len(), 3, "{name}");
                assert!(name == "c.mobi" || sizes == [100, 200, 300], "{name} {sizes:?}");
            });
        }
        assert!(cbz(&mut std::io::Cursor::new(Vec::new()), [Err("no".to_string())].into_iter()).is_err());
    }

    #[test]
    fn drawings() {
        assert!(safe_svg(b"<svg xmlns='http://www.w3.org/2000/svg'><rect width='5'/></svg>"));
        for bad in ["<svg><script/></svg>", "<svg onload='x()'/>", "<svg><a href='javascript:x'/></svg>", "<svg><image href='https://example.com/x.png'/></svg>", "<svg><foreignObject/></svg>", "<!DOCTYPE svg [<!ENTITY a 'b'>]><svg/>"] {
            assert!(!safe_svg(bad.as_bytes()), "{bad}");
        }
    }
}
