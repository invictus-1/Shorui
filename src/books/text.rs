//! Plain text (with Aozora Bunko's furigana marks) and FB2, turned into pages like an EPUB's.

use crate::words::tr;
use std::{collections::HashMap, io::Read, path::Path};

use super::{
    book::{Book, Chapter, DAMAGED, File, Kind, Meta, Source, Toc, decode},
    xml::{self, El, Node, escape},
    zip::Zip,
};

/// A chapter without headings is cut about here, so turning a page never waits for a whole novel.
const CUT: usize = 40_000;
const MOST: u64 = 64 << 20;
/// Short lines grow a lot as pages, so plain text gets less.
const MOST_PLAIN: u64 = 32 << 20;
const MOST_HEADINGS: usize = 5000;

/// A book held in memory.
#[derive(Default)]
pub struct Made {
    pub files: HashMap<String, (Vec<u8>, &'static str)>,
    pub spine: Vec<Chapter>,
    pub toc: Vec<Toc>,
}

impl Source for Made {
    fn get(&self, href: &str) -> Option<File> {
        self.files.get(href).map(|(b, m)| File { bytes: b.clone(), mime: m })
    }
}

impl Made {
    pub fn add(&mut self, href: String, body: &str, lang: &str) {
        let page = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" lang=\"{0}\" xml:lang=\"{0}\"><head><title></title></head><body class=\"made\">{body}</body></html>",
            escape(lang)
        );
        self.spine.push(Chapter { href: href.clone(), size: page.len() as u64, spread: None, aside: false });
        self.files.insert(href, (page.into_bytes(), "application/xhtml+xml"));
    }

    fn into_book(mut self, meta: Meta, vertical: bool, cover: Option<String>) -> Book {
        let (spine, toc) = (std::mem::take(&mut self.spine), std::mem::take(&mut self.toc));
        Book { meta, kind: Kind::Flow, spine, toc, rtl: vertical, vertical, cover, source: Box::new(self) }
    }
}

fn read(path: &Path, most: u64) -> Result<Vec<u8>, String> {
    let mut f = super::files::open(path).map_err(|e| e.to_string())?;
    if f.metadata().map_err(|e| e.to_string())?.len() > most {
        return Err(tr("This file is too large to be a book.").into());
    }
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

// ---- plain text ---------------------------------------------------------------------------

pub fn open_txt(path: &Path) -> Result<Book, String> {
    Ok(from_txt(&decode(&read(path, MOST_PLAIN)?)))
}

/// Whether a text has the marks of Aozora Bunko: ［＃notes］, or furigana as 漢字《かんじ》. Chinese texts
/// have their titles between the same signs.
pub(crate) fn aozora(text: &str) -> bool {
    let ruby = |r: &str| {
        let n = r.chars().take(40).take_while(|c| ('\u{3041}'..='\u{30fe}').contains(c)).count();
        n > 0 && r.chars().nth(n) == Some('》')
    };
    text.contains("［＃") || text.match_indices('《').any(|(i, c)| text[..i].chars().next_back().is_some_and(char::is_alphabetic) && ruby(&text[i + c.len()..]))
}

/// Which of the first lines of such a text is the author: the last one, or the one before the translator.
pub(crate) fn author(head: &[&str]) -> usize {
    let last = head.len() - 1;
    if last > 1 && head[last].trim_end().ends_with('訳') { last - 1 } else { last }
}

fn from_txt(text: &str) -> Book {
    let aozora = aozora(text);
    let mut lines: Vec<&str> = text.lines().map(|l| l.trim_end()).collect();
    let mut meta = Meta::default();
    if text.chars().take(4000).filter(|c| ('\u{3041}'..='\u{30fe}').contains(c)).count() > 20 {
        meta.language = "ja".into();
    }
    if aozora {
        // Title and author come first, then an explanation of the marks between two rulers.
        let head: Vec<&str> = lines.iter().take_while(|l| !l.is_empty()).copied().collect();
        if (2..=6).contains(&head.len()) && head.iter().all(|l| l.chars().count() < 60) {
            meta.title = plain(head[0]);
            let author = author(&head);
            meta.author = plain(head[author]);
            // Another title or a translator stays in the text.
            lines.remove(author);
            lines.remove(0);
        }
        let ruler = |l: &&str| l.len() > 20 && l.bytes().all(|b| b == b'-');
        if let Some(a) = lines.iter().take(60).position(|l| ruler(l)) {
            if let Some(b) = lines.iter().skip(a + 1).take(60).position(|l| ruler(l)) {
                lines.drain(a..a + b + 2);
            }
        }
    }
    // Lines broken by hand at a fixed width, with empty lines between paragraphs.
    let full = lines.iter().filter(|l| (50..=85).contains(&l.chars().count())).count();
    let used = lines.iter().filter(|l| !l.is_empty()).count();
    let long = lines.iter().any(|l| l.chars().count() > 100);
    let wrapped = meta.language != "ja" && !long && used > 20 && full * 2 > used;

    let marks = |l: &str| if aozora { marks(l) } else { escape(l) };
    let mut made = Made::default();
    let (mut body, mut para, mut started) = (String::new(), String::new(), false);
    let mut blank = true;
    let flush = |body: &mut String, para: &mut String| {
        if !para.is_empty() {
            *body += &format!("<p>{para}</p>\n");
            para.clear();
        }
    };
    for line in lines {
        let clean = line.trim();
        if clean.is_empty() {
            flush(&mut body, &mut para);
            // A pause the writer left; a wrapped text has one after every paragraph.
            if !wrapped && started && !blank {
                body += "<p class=\"gap\"><br/></p>\n";
            }
            blank = true;
            continue;
        }
        let head = heading(clean, blank).filter(|_| made.toc.len() < MOST_HEADINGS);
        if head.is_some() || body.len() > CUT && (blank || !wrapped) {
            flush(&mut body, &mut para);
            if !body.trim().is_empty() {
                made.add(format!("{}.xhtml", made.spine.len()), &body, &meta.language);
                body.clear();
            }
        }
        started = true;
        if let Some(depth) = head {
            let shown = marks(clean);
            body += &format!("<h{0}>{shown}</h{0}>\n", depth + 2);
            made.toc.push(Toc { title: plain(clean).chars().take(120).collect(), href: format!("{}.xhtml", made.spine.len()), depth });
        } else if wrapped {
            if !para.is_empty() {
                para.push(' ');
            }
            para += &marks(clean);
        } else {
            let shown = marks(line);
            if !shown.trim().is_empty() {
                body += &format!("<p>{shown}</p>\n");
            }
        }
        blank = false;
    }
    flush(&mut body, &mut para);
    if !body.trim().is_empty() || made.spine.is_empty() {
        made.add(format!("{}.xhtml", made.spine.len()), &body, &meta.language);
    }
    made.into_book(meta, aozora, None)
}

/// Whether a line starts a chapter, and how deep.
fn heading(line: &str, after_blank: bool) -> Option<u8> {
    for (mark, depth) in [("大見出し", 0), ("中見出し", 1), ("小見出し", 2)] {
        if line.contains("［＃") && line.contains(mark) && !plain(line).is_empty() {
            return Some(depth);
        }
    }
    if !after_blank || line.chars().count() > 60 {
        return None;
    }
    let low = line.to_lowercase();
    let word = low.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
    if matches!(word, "chapter" | "prologue" | "epilogue" | "part" | "book") && (word.len() > 4 || low.split_whitespace().count() < 5) && !low.ends_with(',') {
        return Some(0);
    }
    let number = line.strip_prefix('第')?;
    let cut = number.find(['章', '話', '部', '巻', '回', '節'])?;
    (1..=5).contains(&number[..cut].chars().count()).then_some(0)
}

fn kanji(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}' | '々' | '〆' | '〇' | 'ヶ' | '※')
}

/// Aozora Bunko's marks as HTML: ｜漢字《かんじ》 becomes furigana, ［＃notes］ go.
fn marks(line: &str) -> String {
    let mut out = String::new();
    // Text since the last furigana, and where its base starts if ｜ said so.
    let (mut run, mut from): (Vec<char>, Option<usize>) = (Vec::new(), None);
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '［' if it.peek() == Some(&'＃') => {
                let mut deep = 1;
                for c in it.by_ref() {
                    deep += match c {
                        '［' => 1,
                        '］' => -1,
                        _ => 0,
                    };
                    if deep == 0 {
                        break;
                    }
                }
            }
            '｜' => from = Some(run.len()),
            '《' => {
                let ruby: String = it.by_ref().take_while(|c| *c != '》').collect();
                let start = from.take().unwrap_or_else(|| run.iter().rposition(|c| !kanji(*c)).map_or(0, |i| i + 1));
                let base: String = run[start..].iter().collect();
                let before: String = run[..start].iter().collect();
                out += &escape(&before);
                if base.is_empty() {
                    out += &format!("《{}》", escape(&ruby));
                } else {
                    out += &format!("<ruby>{}<rt>{}</rt></ruby>", escape(&base), escape(&ruby));
                }
                run.clear();
            }
            c => run.push(c),
        }
    }
    out + &escape(&run.iter().collect::<String>())
}

/// A line without any marks.
fn plain(line: &str) -> String {
    let x = xml::parse(&marks(line));
    let mut out = String::new();
    fn go(e: &El, out: &mut String) {
        for k in &e.kids {
            match k {
                Node::Text(t) => out.push_str(t),
                Node::El(e) if e.name != "rt" => go(e, out),
                _ => {}
            }
        }
    }
    go(&x, &mut out);
    out.trim().to_string()
}

// ---- FB2 ------------------------------------------------------------------------------------

pub fn open_fb2(path: &Path) -> Result<Book, String> {
    let bytes = if read(path, MOST)?.starts_with(b"PK") {
        let zip = Zip::open(path).ok_or(tr(DAMAGED))?;
        let name = zip.names().find(|n| n.to_lowercase().ends_with(".fb2")).map(String::from).ok_or(tr(DAMAGED))?;
        zip.read(&name).ok_or(tr(DAMAGED))?
    } else {
        read(path, MOST)?
    };
    let doc = xml::parse(&decode(&bytes));
    let fb = doc.child("FictionBook").ok_or(tr(DAMAGED))?;
    let info = fb.find("title-info");
    let get = |name: &str| info.and_then(|i| i.child(name)).map(|e| e.text()).unwrap_or_default();
    let authors = info.map(|i| i.els().filter(|e| e.name == "author").collect::<Vec<_>>()).unwrap_or_default();
    let full = |a: &El| ["first-name", "middle-name", "last-name", "nickname"].iter().filter_map(|n| a.child(n)).map(|e| e.text()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
    let seq = info.and_then(|i| i.child("sequence"));
    let meta = Meta {
        title: get("book-title"),
        author: authors.iter().map(|a| full(a)).filter(|a| !a.is_empty()).take(4).collect::<Vec<_>>().join(", "),
        language: get("lang"),
        series: seq.and_then(|s| s.attr("name")).unwrap_or("").into(),
        number: seq.and_then(|s| s.attr("number")).and_then(|n| n.parse().ok()).unwrap_or(0.0),
    };
    let mut made = Made::default();
    for b in fb.els().filter(|e| e.name == "binary") {
        let (Some(id), Some(data)) = (b.attr("id"), base64(&b.text())) else { continue };
        let mime = match &data[..data.len().min(4)] {
            [0x89, b'P', ..] => "image/png",
            [b'G', b'I', ..] => "image/gif",
            [b'R', b'I', ..] => "image/webp",
            _ => "image/jpeg",
        };
        made.files.insert(format!("img/{id}"), (data, mime));
    }
    // One page per top section. Where every id ends up comes first, for links to notes.
    let mut parts: Vec<(Vec<&Node>, Option<&El>, u8)> = Vec::new();
    // What a page is called itself, if it is a section.
    let mut own: HashMap<usize, &str> = HashMap::new();
    for body in fb.els().filter(|e| e.name == "body") {
        let notes = body.attr("name").is_some();
        let sections: Vec<&El> = body.els().filter(|e| e.name == "section").collect();
        let front: Vec<&Node> = body.kids.iter().filter(|k| matches!(k, Node::El(e) if e.name != "section")).collect();
        if notes || sections.is_empty() {
            parts.push((body.kids.iter().collect(), body.child("title"), 0));
            continue;
        }
        if !front.is_empty() {
            parts.push((front, None, 0));
        }
        for s in sections {
            parts.push((s.kids.iter().collect(), s.child("title"), 0));
            let i = parts.len() - 1;
            own.extend(s.attr("id").map(|id| (i, id)));
            // Long sections made of sections are cut again.
            let subs: Vec<&El> = s.els().filter(|e| e.name == "section").collect();
            if subs.len() > 1 {
                parts[i].0.retain(|k| !matches!(k, Node::El(e) if e.name == "section"));
                own.extend(subs.iter().enumerate().filter_map(|(n, e)| Some((i + 1 + n, e.attr("id")?))));
                parts.extend(subs.into_iter().map(|e| (e.kids.iter().collect(), e.child("title"), 1)));
            }
        }
    }
    let mut ids: HashMap<String, usize> = HashMap::new();
    for (i, (kids, ..)) in parts.iter().enumerate() {
        if let Some(id) = own.get(&i) {
            ids.entry(id.to_string()).or_insert(i);
        }
        for k in kids {
            if let Node::El(e) = k {
                note_ids(e, i, &mut ids);
            }
        }
    }
    for (i, (kids, title, depth)) in parts.iter().enumerate() {
        let mut body = own.get(&i).map_or(String::new(), |id| format!("<a id=\"{}\"></a>", escape(id)));
        for k in kids {
            fb_node(k, 2 + depth, &ids, &mut body);
        }
        let href = format!("{i}.xhtml");
        if let Some(t) = title.map(|t| t.text()).filter(|t| !t.is_empty()) {
            made.toc.push(Toc { title: t.chars().take(300).collect(), href: href.clone(), depth: *depth });
        }
        made.add(href, &body, &meta.language);
    }
    let cover = info.and_then(|i| i.child("coverpage")).and_then(|c| c.find("image")).and_then(|i| i.attr("href")).map(|h| format!("img/{}", h.trim_start_matches('#')));
    Ok(made.into_book(meta, false, cover))
}

fn note_ids(e: &El, part: usize, ids: &mut HashMap<String, usize>) {
    if let Some(id) = e.attr("id") {
        ids.entry(id.to_string()).or_insert(part);
    }
    e.els().for_each(|k| note_ids(k, part, ids));
}

fn fb_node(n: &Node, level: u8, ids: &HashMap<String, usize>, out: &mut String) {
    let e = match n {
        Node::Text(t) => return out.push_str(&escape(t)),
        Node::El(e) => e,
    };
    let target = e.attr("href").unwrap_or("");
    let (open, close) = match e.name.as_str() {
        "image" => {
            *out += &format!("<img src=\"img/{}\" alt=\"\"/>", escape(target.trim_start_matches('#')));
            return;
        }
        "empty-line" => return out.push_str("<p class=\"gap\"><br/></p>"),
        "p" => ("p".into(), "p"),
        "v" => ("p class=\"verse\"".into(), "p"),
        "emphasis" => ("em".into(), "em"),
        "strong" | "sub" | "sup" | "code" | "table" | "tr" | "td" | "th" => (e.name.clone(), e.name.as_str()),
        "strikethrough" => ("s".into(), "s"),
        "subtitle" => ("h5".into(), "h5"),
        "title" => (format!("div class=\"title h{level}\""), "div"),
        "text-author" => ("p class=\"by\"".into(), "p"),
        "cite" | "epigraph" | "annotation" => ("blockquote".into(), "blockquote"),
        "a" => {
            let href = match target.strip_prefix('#') {
                Some(id) => ids.get(id).map_or(String::new(), |p| format!("{p}.xhtml#{id}")),
                None => target.to_string(),
            };
            (format!("a href=\"{}\"", escape(&href)), "a")
        }
        _ => ("div".into(), "div"),
    };
    *out += &format!("<{open}");
    if let Some(id) = e.attr("id") {
        *out += &format!(" id=\"{}\"", escape(id));
    }
    out.push('>');
    for k in &e.kids {
        fb_node(k, if e.name == "section" { (level + 1).min(5) } else { level }, ids, out);
    }
    *out += &format!("</{close}>");
}

pub(crate) fn base64(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0);
    for b in s.bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'=') {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(b: &Book, i: usize) -> String {
        String::from_utf8(b.source.get(&b.spine[i].href).unwrap().bytes).unwrap()
    }

    #[test]
    fn furigana() {
        assert_eq!(marks("吾輩《わがはい》は｜猫で《ねこ》ある"), "<ruby>吾輩<rt>わがはい</rt></ruby>は<ruby>猫で<rt>ねこ</rt></ruby>ある");
        assert_eq!(marks("一［＃「一」は中見出し］"), "一");
        assert_eq!(marks("《a》<b>"), "《a》&lt;b&gt;");
        assert_eq!(plain("吾輩《わがはい》は猫"), "吾輩は猫");
        for bad in ["《", "｜", "｜《》", "［＃", "［＃［", "》"] {
            marks(bad);
        }
    }

    #[test]
    fn texts() {
        let b = from_txt("坊っちゃん\n夏目漱石\n\n---------------------------\n《》：ルビ\n---------------------------\n［＃７字下げ］一［＃「一」は中見出し］\n　親譲《おやゆず》りの無鉄砲で小供の時から損ばかりしている。小学校に居る時分学校の二階から飛び降りて。\n");
        assert_eq!((b.meta.title.as_str(), b.meta.author.as_str(), b.vertical), ("坊っちゃん", "夏目漱石", true));
        assert_eq!((b.toc.len(), b.spine.len()), (1, 1));
        assert!(page(&b, 0).contains("<ruby>親譲<rt>おやゆず</rt></ruby>") && !page(&b, 0).contains("ルビ"));
        let line = "It was a line of about seventy letters, as old text files have them,\n";
        let b = from_txt(&format!("CHAPTER I\n\n{}\n{}\nCHAPTER II\n\nShort.\n", line.repeat(12), line.repeat(12)));
        assert_eq!((b.toc.len(), b.spine.len()), (2, 2));
        assert_eq!(page(&b, 0).matches("<p>").count(), 2);
        assert_eq!(from_txt("").spine.len(), 1);
    }

    #[test]
    fn titles_between_the_same_signs_arent_furigana() {
        let chinese = "我读了《红楼梦》。\n他读了《西游记》。\n她喜欢《三国演义》。\n";
        let b = from_txt(chinese);
        assert!(!b.vertical && b.meta.title.is_empty() && page(&b, 0).contains("我读了《红楼梦》"));
        assert!(!aozora(chinese) && aozora("吾輩《わがはい》は猫") && aozora("一［＃「一」は中見出し］"));
        let d = crate::convert::from_text::simple::text(chinese);
        assert!(!d.vertical && format!("{:?}", d.blocks).contains("我读了《红楼梦》"));
    }

    #[test]
    fn a_translator_isnt_the_author() {
        let text = "海の本\nThe Book of the Sea\nマーラ・リンド\n山田花子訳\n\n海《うみ》は静かだった。\n";
        let b = from_txt(text);
        assert_eq!((b.meta.title.as_str(), b.meta.author.as_str()), ("海の本", "マーラ・リンド"));
        let all: String = (0..b.spine.len()).map(|i| page(&b, i)).collect();
        assert!(all.contains("The Book of the Sea") && all.contains("山田花子訳"));
        let d = crate::convert::from_text::simple::text(text);
        assert_eq!(d.meta.author, "マーラ・リンド");
        let all = format!("{:?}", d.blocks);
        assert!(all.contains("The Book of the Sea") && all.contains("山田花子訳"));
    }

    #[test]
    fn links_to_chapters() {
        let dir = std::env::temp_dir().join(format!("shorui-fb2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.fb2");
        std::fs::write(&file, "<FictionBook><body><section><p><a href=\"#c2\">Two</a><a href=\"#c3\">Three</a></p></section><section id=\"c2\"><section><p>x</p></section><section id=\"c3\"><p>y</p></section></section></body></FictionBook>").unwrap();
        let b = open_fb2(&file).unwrap();
        for (id, p) in [("c2", 1), ("c3", 3)] {
            assert!(page(&b, 0).contains(&format!("href=\"{p}.xhtml#{id}\"")) && page(&b, p).contains(&format!("id=\"{id}\"")), "{id}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn decodes_pictures() {
        assert_eq!(base64("aGV s\nbG8=").unwrap(), b"hello");
    }
}
