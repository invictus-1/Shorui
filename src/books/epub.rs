//! EPUB 2 and 3.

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
}

impl Source for Epub {
    fn get(&self, href: &str) -> Option<File> {
        let mime = match book::mime(href) {
            "application/octet-stream" => self.mimes.get(href).copied().unwrap_or("application/octet-stream"),
            m => m,
        };
        Some(File { bytes: self.zip.read(href)?, mime })
    }
}

pub fn open(path: &Path) -> Result<Book, String> {
    let zip = Zip::open(path).ok_or(DAMAGED)?;
    let read = |name: &str| zip.read_xml(name);
    if protected(&zip, read("META-INF/encryption.xml")) {
        return Err(PROTECTED.into());
    }
    let opf_path = read("META-INF/container.xml")
        .and_then(|c| c.find("rootfile").and_then(|r| r.attr("full-path").map(unquote)))
        .or_else(|| zip.names().find(|n| n.to_lowercase().ends_with(".opf")).map(String::from))
        .ok_or(DAMAGED)?;
    let opf = read(&opf_path).ok_or(DAMAGED)?;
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

    let rtl = spine_el.and_then(|s| s.attr("page-progression-direction")) == Some("rtl");
    Ok(Book {
        meta,
        kind: if fixed { Kind::Fixed } else { Kind::Flow },
        spine,
        toc,
        rtl,
        vertical: false,
        cover,
        source: Box::new(Epub { zip, mimes }),
    })
}

/// The picture on a page that shows little else.
pub fn first_picture(page: &El, href: &str) -> Option<String> {
    let img = page.find("img").and_then(|i| i.attr("src")).or_else(|| page.find("image").and_then(|i| i.attr("href")))?;
    Some(resolve(href, &unquote(img)))
}

/// Real protection, not just scrambled fonts, which are common in books without any.
fn protected(zip: &Zip, encryption: Option<El>) -> bool {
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
