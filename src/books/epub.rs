//! EPUB 2 and 3.

use crate::words::tr;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use super::{
    book::{self, Book, Chapter, DAMAGED, File, Kind, Meta, PROTECTED, Source, Toc, resolve, unquote},
    xml::El,
    zip::Zip,
};

struct Epub {
    zip: Zip,
    /// What the book says its files are, for those without a telling name.
    mimes: HashMap<String, &'static str>,
    /// Fonts with a scrambled start: how many bytes, and what with.
    scrambled: HashMap<String, (usize, Vec<u8>)>,
}

impl Source for Epub {
    fn get(&self, href: &str) -> Option<File> {
        let mime = match book::mime(href) {
            "application/octet-stream" => self.mimes.get(href).copied().unwrap_or("application/octet-stream"),
            m => m,
        };
        let mut bytes = self.zip.read(href)?;
        if let Some((n, key)) = self.scrambled.get(href) {
            bytes.iter_mut().take(*n).zip(key.iter().cycle()).for_each(|(b, k)| *b ^= k);
        }
        Some(File { bytes, mime })
    }
}

pub fn open(path: &Path) -> Result<Book, String> {
    read_zip(Zip::open(path).ok_or(tr(DAMAGED))?)
}

pub fn read_zip(zip: Zip) -> Result<Book, String> {
    let read = |name: &str| zip.read_xml(name);
    let encryption = read("META-INF/encryption.xml");
    if protected(&zip, encryption.as_ref()) {
        return Err(tr(PROTECTED).into());
    }
    let opf_path = read("META-INF/container.xml")
        .and_then(|c| c.find("rootfile").and_then(|r| r.attr("full-path").map(unquote)))
        .or_else(|| zip.names().find(|n| n.to_lowercase().ends_with(".opf")).map(String::from))
        .ok_or(tr(DAMAGED))?;
    let opf = read(&opf_path).ok_or(tr(DAMAGED))?;
    let package = opf.child("package").unwrap_or(&opf);

    struct Item {
        href: String,
        mime: String,
        props: String,
    }
    let mut items: HashMap<&str, Item> = HashMap::new();
    let mut mimes = HashMap::new();
    for i in package.all("item") {
        let (Some(id), Some(href)) = (i.attr("id"), i.attr("href")) else { continue };
        let href = resolve(&opf_path, &unquote(href));
        let mime = i.attr("media-type").unwrap_or("").to_string();
        if let Some(known) = ["application/xhtml+xml", "text/css", "image/jpeg", "image/png", "image/gif", "image/webp", "image/svg+xml"].into_iter().find(|m| *m == mime) {
            mimes.insert(href.clone(), known);
        }
        items.insert(id, Item { href, mime, props: i.attr("properties").unwrap_or("").to_string() });
    }

    let metas = package.all("meta");
    let property = |name: &str| metas.iter().find(|m| m.attr("property") == Some(name)).map(|m| m.text());
    let named = |name: &str| metas.iter().find(|m| m.attr("name") == Some(name)).and_then(|m| m.attr("content"));
    let first = |name: &str| package.find(name).map(|e| e.text()).unwrap_or_default();
    let authors: Vec<String> = package.all("creator").iter().map(|c| c.text()).filter(|c| !c.is_empty()).take(4).collect();
    let meta = Meta {
        title: first("title"),
        author: authors.join(", "),
        language: first("language"),
        series: named("calibre:series").map(String::from).or_else(|| property("belongs-to-collection")).unwrap_or_default(),
        number: named("calibre:series_index").map(String::from).or_else(|| property("group-position")).and_then(|n| n.parse().ok()).unwrap_or(0.0),
    };
    let fixed = property("rendition:layout").is_some_and(|l| l == "pre-paginated")
        || named("fixed-layout").is_some_and(|v| v.eq_ignore_ascii_case("true"));

    let spine_el = package.find("spine");
    let (mut spine, mut asides, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    for r in package.all("itemref") {
        let Some(item) = r.attr("idref").and_then(|id| items.get(id)) else { continue };
        if !(item.mime.contains("html") || item.mime.contains("svg") || item.mime.is_empty()) {
            continue;
        }
        let size = zip.size(&item.href);
        if size == 0 || !seen.insert(&item.href) {
            continue;
        }
        let props = r.attr("properties").unwrap_or("");
        let spread = [("spread-left", "left"), ("spread-right", "right"), ("spread-center", "center")].into_iter().find(|s| props.contains(s.0)).map(|s| s.1);
        // Notes are often kept out of the way: links lead there, turning pages doesn't.
        if r.attr("linear") == Some("no") {
            asides.push(Chapter { href: item.href.clone(), size: 0, spread, aside: true });
        } else {
            spine.push(Chapter { href: item.href.clone(), size, spread, aside: false });
        }
    }
    let main = spine.first().map(|c| c.href.clone());
    if !fixed {
        spine.extend(asides);
    }

    // Contents: EPUB 3's own page, or the NCX of EPUB 2.
    let mut toc = Vec::new();
    if let Some(nav) = items.values().find(|i| i.props.split_whitespace().any(|p| p == "nav")) {
        if let Some(doc) = read(&nav.href) {
            let navs = doc.all("nav");
            if let Some(n) = navs.iter().find(|n| n.attr("type").is_some_and(|t| t.contains("toc"))).or(navs.first()) {
                if let Some(ol) = n.find("ol") {
                    nav_list(ol, &nav.href, 0, &mut toc);
                }
            }
        }
    }
    if toc.is_empty() {
        let ncx = spine_el.and_then(|s| s.attr("toc")).and_then(|id| items.get(id)).or_else(|| items.values().find(|i| i.mime.contains("ncx")));
        if let Some((href, doc)) = ncx.and_then(|n| Some((&n.href, read(&n.href)?))) {
            if let Some(map) = doc.find("navMap") {
                ncx_points(map, href, 0, &mut toc);
            }
        }
    }

    let is_image = |i: &&Item| i.mime.starts_with("image/");
    let cover = items
        .values()
        .find(|i| i.props.split_whitespace().any(|p| p == "cover-image"))
        .or_else(|| named("cover").and_then(|id| items.get(id)).filter(is_image))
        .or_else(|| ["cover", "cover-image", "coverimage", "cover.jpg"].iter().find_map(|id| items.get(*id).filter(is_image)))
        .map(|i| i.href.clone())
        .or_else(|| first_picture(&read(main.as_ref()?)?, main.as_ref()?))
        .or_else(|| items.values().filter(is_image).map(|i| &i.href).find(|h| h.to_lowercase().contains("cover")).cloned());

    let ids = package.all("identifier");
    let main_id = ids.iter().find(|i| i.attr("id").is_some_and(|id| package.attr("unique-identifier") == Some(id))).or(ids.first());
    let others = ids.iter().map(|i| i.text());
    let scrambled = encryption.map(|e| scrambled(&e, &main_id.map(|i| i.text()).unwrap_or_default(), others)).unwrap_or_default();

    let rtl = spine_el.and_then(|s| s.attr("page-progression-direction")) == Some("rtl");
    Ok(Book {
        meta,
        kind: if fixed { Kind::Fixed } else { Kind::Flow },
        spine,
        toc,
        rtl,
        vertical: false,
        cover,
        source: Box::new(Epub { zip, mimes, scrambled }),
    })
}

/// The picture on a page that shows little else.
pub fn first_picture(page: &El, href: &str) -> Option<String> {
    let img = page.find("img").and_then(|i| i.attr("src")).or_else(|| page.find("image").and_then(|i| i.attr("href")))?;
    Some(resolve(href, &unquote(img)))
}

/// Real protection, not just scrambled fonts, which are common in books without any.
fn protected(zip: &Zip, encryption: Option<&El>) -> bool {
    if zip.names().any(|n| n.eq_ignore_ascii_case("META-INF/license.lcpl") || n.eq_ignore_ascii_case("META-INF/sinf.xml")) {
        return true;
    }
    encryption.is_some_and(|e| {
        e.all("EncryptedData").iter().any(|d| {
            let how = d.child("EncryptionMethod").and_then(|m| m.attr("Algorithm")).unwrap_or("");
            !how.contains("idpf.org/2008/embedding") && !how.contains("ns.adobe.com/pdf/enc")
        })
    })
}

/// Publishers scramble the start of a font with the book's own number, so it's of no use outside the
/// book. The EPUB standard says how, so that every reader can show it. Adobe has its own way.
fn scrambled(encryption: &El, id: &str, others: impl Iterator<Item = String>) -> HashMap<String, (usize, Vec<u8>)> {
    let epub = sha1(id.split_whitespace().collect::<String>().as_bytes()).to_vec();
    let adobe = std::iter::once(id.to_string()).chain(others).find_map(|i| {
        let hex: Vec<u8> = i.trim().trim_start_matches("urn:").trim_start_matches("uuid:").bytes().filter(|b| *b != b'-').collect();
        let hex = std::str::from_utf8(&hex).ok().filter(|h| h.len() == 32 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
        (0..16).map(|k| u8::from_str_radix(&hex[k * 2..k * 2 + 2], 16).ok()).collect::<Option<Vec<u8>>>()
    });
    let mut out = HashMap::new();
    for d in encryption.all("EncryptedData") {
        let how = d.child("EncryptionMethod").and_then(|m| m.attr("Algorithm")).unwrap_or("");
        let Some(file) = d.find("CipherReference").and_then(|c| c.attr("URI")).map(|u| resolve("", &unquote(u))) else { continue };
        if how.contains("idpf.org/2008/embedding") {
            out.insert(file, (1040, epub.clone()));
        } else if let Some(key) = &adobe {
            out.insert(file, (1024, key.clone()));
        }
    }
    out
}

/// Only for fonts: as protection it's long outdated.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut all = data.to_vec();
    all.push(0x80);
    all.resize((all.len() + 8).next_multiple_of(64) - 8, 0);
    all.extend((data.len() as u64 * 8).to_be_bytes());
    for block in all.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..80 {
            w[i] = match i {
                0..16 => u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]),
                _ => (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1),
            };
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, w) in w.iter().enumerate() {
            let (f, k) = match i {
                0..20 => (b & c | !b & d, 0x5a827999),
                20..40 => (b ^ c ^ d, 0x6ed9eba1),
                40..60 => (b & c | b & d | c & d, 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
            (a, b, c, d, e) = (t, a, b.rotate_left(30), c, d);
        }
        for (h, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(v);
        }
    }
    let mut out = [0; 20];
    out.chunks_exact_mut(4).zip(h).for_each(|(o, v)| o.copy_from_slice(&v.to_be_bytes()));
    out
}

fn nav_list(ol: &El, base: &str, depth: u8, out: &mut Vec<Toc>) {
    for li in ol.els().filter(|e| e.name == "li") {
        let label = li.els().find(|e| e.name != "ol");
        if let Some(a) = label {
            let link = if a.name == "a" { Some(a) } else { a.find("a") };
            push(out, a.text(), link.and_then(|l| l.attr("href")), base, depth);
        }
        if let Some(sub) = li.child("ol").filter(|_| depth < 8) {
            nav_list(sub, base, depth + 1, out);
        }
    }
}

fn ncx_points(el: &El, base: &str, depth: u8, out: &mut Vec<Toc>) {
    for p in el.els().filter(|e| e.name == "navPoint") {
        let title = p.child("navLabel").map(|l| l.text()).unwrap_or_default();
        push(out, title, p.child("content").and_then(|c| c.attr("src")), base, depth);
        if depth < 8 {
            ncx_points(p, base, depth + 1, out);
        }
    }
}

fn push(out: &mut Vec<Toc>, title: String, href: Option<&str>, base: &str, depth: u8) {
    let href = href.map_or(String::new(), |h| match h.split_once('#') {
        Some(("", frag)) => format!("{base}#{}", unquote(frag)),
        Some((file, frag)) => format!("{}#{}", resolve(base, &unquote(file)), unquote(frag)),
        None => resolve(base, &unquote(h)),
    });
    if !title.is_empty() && out.len() < 5000 {
        out.push(Toc { title: title.chars().take(300).collect(), href, depth });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts() {
        let hex = |d: &[u8]| sha1(d).iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(&[b'a'; 119]), "ee971065aaa017e0632a8ca6c77bb3bf8b1dfc56");
        let e = super::super::xml::parse(
            r#"<encryption><enc:EncryptedData><enc:EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/><enc:CipherData><enc:CipherReference URI="OEBPS/a%20b.otf"/></enc:CipherData></enc:EncryptedData>
            <EncryptedData><EncryptionMethod Algorithm="http://ns.adobe.com/pdf/enc#RC"/><CipherData><CipherReference URI="OEBPS/c.ttf"/></CipherData></EncryptedData></encryption>"#,
        );
        let s = scrambled(&e, " ab c
", ["urn:uuid:00112233-4455-6677-8899-AABBCCDDEEFF".to_string()].into_iter());
        assert_eq!(s["OEBPS/a b.otf"], (1040, sha1(b"abc").to_vec()));
        assert_eq!(s["OEBPS/c.ttf"], (1024, (0..16).map(|i| i * 17).collect()));
    }
}
