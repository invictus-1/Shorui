//! Comics as a zip of pictures (CBZ).

use crate::words::tr;
use std::{cmp::Ordering, path::Path};

use super::{
    book::{self, Book, Chapter, DAMAGED, File, Kind, Meta, Source, Toc},
    zip::Zip,
};

struct Comic(Zip);

impl Source for Comic {
    fn get(&self, href: &str) -> Option<File> {
        Some(File { bytes: self.0.read(href)?, mime: book::mime(href) })
    }
}

pub fn open(path: &Path) -> Result<Book, String> {
    let zip = Zip::open(path).ok_or(tr(DAMAGED))?;
    let mut pages: Vec<String> = zip
        .names()
        .filter(|n| book::mime(n).starts_with("image/") && !n.ends_with(".svg"))
        // macOS adds hidden copies of every file.
        .filter(|n| !n.split('/').any(|p| p.starts_with('.') || p == "__MACOSX"))
        .map(String::from)
        .collect();
    pages.sort_by(|a, b| natural(a, b));
    let info = zip.names().find(|n| n.to_lowercase().ends_with("comicinfo.xml")).map(String::from);
    let info = info.and_then(|n| zip.read_xml(&n));
    let field = |name: &str| info.as_ref().and_then(|i| i.find(name)).map(|e| e.text()).unwrap_or_default();
    let (series, number) = (field("Series"), field("Number"));
    let title = match (field("Title"), series.is_empty()) {
        (t, _) if !t.is_empty() => t,
        (_, false) => format!("{series} {number}").trim().to_string(),
        _ => String::new(),
    };
    // Folders inside are the chapters.
    let folder = |p: &str| p.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default();
    let mut toc: Vec<Toc> = Vec::new();
    let mut last = None;
    for p in &pages {
        let f = folder(p);
        if last.as_ref() != Some(&f) {
            toc.push(Toc { title: f.rsplit('/').next().unwrap_or("").to_string(), href: p.clone(), depth: 0 });
            last = Some(f);
        }
    }
    if toc.len() < 2 {
        toc.clear();
    }
    Ok(Book {
        meta: Meta { title, author: field("Writer"), language: field("LanguageISO"), series, number: number.parse().unwrap_or(0.0) },
        kind: Kind::Images,
        cover: pages.first().cloned(),
        spine: pages.into_iter().map(|href| Chapter { href, size: 1, spread: None, aside: false }).collect(),
        toc,
        rtl: field("Manga") == "YesAndRightToLeft",
        vertical: false,
        source: Box::new(Comic(zip)),
    })
}

/// "page 2" before "page 10".
pub fn natural(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.as_str(), b.as_str());
    loop {
        let n = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
        let (nx, ny) = (n(x), n(y));
        if nx > 0 && ny > 0 {
            let (dx, dy) = (x[..nx].trim_start_matches('0'), y[..ny].trim_start_matches('0'));
            let order = dx.len().cmp(&dy.len()).then(dx.cmp(dy));
            if order.is_ne() {
                return order;
            }
            (x, y) = (&x[nx..], &y[ny..]);
            continue;
        }
        match (x.chars().next(), y.chars().next()) {
            (Some(p), Some(q)) if p == q => (x, y) = (&x[p.len_utf8()..], &y[q.len_utf8()..]),
            (p, q) => return p.cmp(&q),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_in_order() {
        let mut v = ["p10.jpg", "p2.jpg", "P1.jpg", "p002b.jpg", "表紙.jpg", "ch2/1.jpg", "ch10/1.jpg"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["ch2/1.jpg", "ch10/1.jpg", "P1.jpg", "p2.jpg", "p002b.jpg", "p10.jpg", "表紙.jpg"]);
    }
}
