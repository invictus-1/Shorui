//! Copies books to a Kindle on a USB cable. Kindles don't read EPUB, so most books are written as
//! MOBI (version 6, "KF7") first: the one kind that every Kindle since 2007 opens.

use crate::words::{key, tr};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

#[cfg(windows)]
use windows::{
    Win32::{
        Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives},
        System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode},
    },
    core::HSTRING,
};

use super::{
    book::{self, Book, Kind},
    xml::{self, El, Node},
};

#[cfg(windows)]
const REMOVABLE: u32 = 2;
/// Pages in a comic are drawn no larger than on a Kindle's screen, and others neither.
const SCREEN: (u32, u32) = (1072, 1448);
const MOST_TEXT: usize = 200 << 20;

/// The Kindles that are plugged in.
#[cfg(windows)]
pub fn find() -> Vec<std::path::PathBuf> {
    // For tests: a folder that plays the Kindle.
    if cfg!(debug_assertions) {
        if let Some(d) = std::env::var_os("SHORUI_KINDLE") {
            return Some(std::path::PathBuf::from(d)).filter(|d| d.is_dir()).into_iter().collect();
        }
    }
    // Windows would ask for a disk in an empty card reader.
    unsafe {
        let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, None);
    }
    let drives = unsafe { GetLogicalDrives() };
    (2..26u8)
        .filter(|n| drives >> n & 1 == 1)
        .map(|n| format!("{}:\\", (b'A' + n) as char))
        .filter(|d| unsafe { GetDriveTypeW(&HSTRING::from(d.as_str())) } == REMOVABLE)
        .map(std::path::PathBuf::from)
        .filter(|d| d.join("documents").is_dir() && d.join("system").is_dir())
        .collect()
}

pub const FULL: &str = key("The Kindle is full.");
pub const UNPLUGGED: &str = key("The book couldn't be copied. Is the Kindle still plugged in?");

/// Puts a book on the Kindle at `to`, in `documents\Shorui`, as a file with this name. `lay` puts
/// what was changed on the shelf over it.
pub fn send(path: &Path, name: &str, to: &Path, lay: Option<&dyn Fn(&mut Book) -> Result<(), String>>) -> Result<(), String> {
    let mut b = book::open(path)?;
    let (bytes, end) = match book::format(path) {
        Some(f @ ("mobi" | "azw" | "azw3" | "prc" | "pdf")) if lay.is_none() => (std::fs::read(path).map_err(|_| tr("The book can't be read."))?, f),
        _ => {
            lay.map_or(Ok(()), |lay| lay(&mut b))?;
            (write_as(&b, name)?, "mobi")
        }
    };
    let dir = to.join("documents").join("Shorui");
    let put = || -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        // The Kindle looks at files by the end of their name, so it never sees half a book.
        let half = dir.join(format!("{name}.part"));
        let done = std::fs::File::create(&half).and_then(|mut f| {
            std::io::Write::write_all(&mut f, &bytes)?;
            f.sync_all()
        });
        let done = done.and_then(|_| std::fs::rename(&half, dir.join(format!("{name}.{end}"))));
        if done.is_err() {
            let _ = std::fs::remove_file(&half);
        }
        done
    };
    put().map_err(|e| match e.kind() {
        std::io::ErrorKind::StorageFull => tr(FULL).into(),
        _ => tr(UNPLUGGED).into(),
    })
}

pub fn file_name(title: &str, author: &str) -> String {
    let all = if author.is_empty() { title.to_string() } else { format!("{title} - {author}") };
    let clean: String = all.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { ' ' } else { c }).take(100).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean.trim_matches(['.', ' ']);
    // "CON" and the like are no names for files.
    if clean.len() < 5 { format!("Book {clean}").trim_end().to_string() } else { clean.to_string() }
}

// ---- the text ------------------------------------------------------------------------------------

/// What a book's style sheets say that a Kindle can show.
#[derive(Default, Clone, Debug)]
struct Look {
    italic: Option<bool>,
    bold: Option<bool>,
    under: bool,
    raised: bool,
    hidden: bool,
    align: Option<&'static str>,
    /// Of the first line, in points.
    indent: Option<u32>,
    /// Above, in lines.
    space: Option<u32>,
}

impl Look {
    fn read(&mut self, css: &str) {
        for (k, v) in css.split(';').filter_map(|d| d.split_once(':')) {
            let v = v.replace("!important", "").trim().to_lowercase();
            match k.trim().to_lowercase().as_str() {
                "font-style" => self.italic = Some(v == "italic" || v == "oblique"),
                "font-weight" => self.bold = Some(v == "bold" || v == "bolder" || v.parse::<u32>().is_ok_and(|n| n >= 600)),
                "text-decoration" | "text-decoration-line" => self.under = v.contains("underline"),
                "vertical-align" => self.raised = v == "super",
                "display" => self.hidden = v == "none",
                "text-align" => self.align = ["left", "right", "center", "justify"].into_iter().find(|a| *a == v),
                "text-indent" => self.indent = em(&v).map(|e| (e * 12.0) as u32),
                "margin-top" => self.space = em(&v).map(|e| e.round() as u32),
                "margin" => self.space = v.split_whitespace().next().and_then(em).map(|e| e.round() as u32),
                _ => {}
            }
        }
    }
}

fn em(v: &str) -> Option<f32> {
    let cut = v.find(|c: char| c.is_alphabetic() || c == '%').unwrap_or(v.len());
    let n: f32 = v[..cut].trim().parse().ok()?;
    let n = match &v[cut..] {
        "em" | "rem" => n,
        "px" => n / 16.0,
        "pt" => n / 12.0,
        "%" => n / 4.0,
        _ if n == 0.0 => 0.0,
        _ => return None,
    };
    n.is_finite().then(|| n.clamp(0.0, 6.0))
}

/// Rules for `p`, `.note` and `p.note`. Longer ones are left out.
#[derive(Default)]
pub(crate) struct Sheet(pub(crate) HashMap<String, String>);

impl Sheet {
    pub(crate) fn read(&mut self, css: &str) {
        let mut plain = String::new();
        let mut rest = css;
        while let Some((before, after)) = rest.split_once("/*") {
            plain.push_str(before);
            rest = after.split_once("*/").map_or("", |a| a.1);
        }
        plain.push_str(rest);
        for rule in plain.split('}') {
            let Some((names, body)) = rule.rsplit_once('{') else { continue };
            for n in names.rsplit(['{', ';']).next().unwrap_or("").split(',') {
                let n = n.trim();
                if !n.is_empty() && n.len() < 80 && self.0.len() < 20_000 && n.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c)) {
                    let all = self.0.entry(n.to_string()).or_default();
                    if all.len() < 4000 {
                        all.push_str(body);
                        all.push(';');
                    }
                }
            }
        }
    }

    fn look(&self, e: &El) -> Look {
        let mut l = Look::default();
        let classes: Vec<_> = e.attr("class").unwrap_or("").split_whitespace().take(20).collect();
        let names = std::iter::once(e.name.clone()).chain(classes.iter().map(|c| format!(".{c}"))).chain(classes.iter().map(|c| format!("{}.{c}", e.name)));
        for css in names.filter_map(|n| self.0.get(&n)) {
            l.read(css);
        }
        if let Some(css) = e.attr("style") {
            l.read(css);
        }
        l
    }
}

struct Writer<'a> {
    book: &'a Book,
    out: Vec<u8>,
    /// Where in `out` a chapter ("a.xhtml") or a place in it ("a.xhtml#b") starts.
    places: HashMap<String, usize>,
    /// Ten digits in `out` that have to become the place of something.
    links: Vec<(usize, String)>,
    pictures: Vec<String>,
    /// Furigana are in brackets on a Kindle, so each word gets them once.
    readings: HashSet<String>,
    sheets: HashMap<String, String>,
    at: String,
}

#[derive(Clone, Copy, Default)]
struct State {
    italic: bool,
    bold: bool,
    align: Option<&'static str>,
    pre: bool,
    link: bool,
}

impl Writer<'_> {
    fn raw(&mut self, s: &str) {
        self.out.extend_from_slice(s.as_bytes());
    }

    fn text(&mut self, s: &str, pre: bool) {
        // Names for letters that xml.rs doesn't know stay as they are: the Kindle does.
        let mut safe = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(i) = rest.find('&') {
            safe.push_str(&xml::escape(&rest[..i]));
            let name = rest[i + 1..].bytes().take_while(u8::is_ascii_alphanumeric).count();
            let known = (2..10).contains(&name) && rest.as_bytes().get(i + 1 + name) == Some(&b';');
            let end = if known { i + name + 2 } else { i + 1 };
            safe.push_str(if known { &rest[i..end] } else { "&amp;" });
            rest = &rest[end..];
        }
        safe.push_str(&xml::escape(rest));
        if pre {
            let lines = safe.replace('\n', "<br/>");
            return self.raw(&lines);
        }
        for c in safe.chars() {
            let space = matches!(c, ' ' | '\n' | '\r' | '\t');
            if !space {
                self.out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            } else if self.out.last() != Some(&b' ') {
                self.out.push(b' ');
            }
        }
    }

    fn link(&mut self, to: String) {
        self.raw("filepos=");
        self.links.push((self.out.len(), to));
        self.raw("0000000000");
    }

    /// What a link in this chapter means.
    fn target(&self, href: &str) -> String {
        let (file, id) = href.split_once('#').unwrap_or((href, ""));
        let file = if file.is_empty() { self.at.clone() } else { book::resolve(&self.at, &book::unquote(file)) };
        if id.is_empty() { file } else { format!("{file}#{}", book::unquote(id)) }
    }

    fn picture(&mut self, href: &str) {
        if href.is_empty() || href.starts_with("data:") || href.contains("://") {
            return;
        }
        let href = book::resolve(&self.at, &book::unquote(href));
        let n = self.number(href);
        self.raw(&format!("<img recindex=\"{n:05}\"/>"));
    }

    fn number(&mut self, href: String) -> usize {
        match self.pictures.iter().position(|p| *p == href) {
            Some(i) => i + 1,
            None => {
                self.pictures.push(href);
                self.pictures.len()
            }
        }
    }

    fn chapter(&mut self, href: &str) {
        self.places.insert(href.to_string(), self.out.len());
        self.at = href.to_string();
        let Some(f) = self.book.source.get(href) else { return };
        if f.mime.starts_with("image/") && f.mime != "image/svg+xml" {
            let n = self.number(href.to_string());
            return self.raw(&format!("<div align=\"center\"><img recindex=\"{n:05}\"/></div>"));
        }
        let page = xml::parse(&book::decode(&f.bytes));
        let mut sheet = Sheet::default();
        if let Some(head) = page.find("head") {
            for e in head.els() {
                match e.name.as_str() {
                    "style" => sheet.read(&e.kids.iter().filter_map(|k| if let Node::Text(t) = k { Some(t.as_str()) } else { None }).collect::<String>()),
                    "link" if e.attr("rel").is_some_and(|r| r.eq_ignore_ascii_case("stylesheet")) => {
                        let css = book::resolve(href, &book::unquote(e.attr("href").unwrap_or("")));
                        let source = &self.book.source;
                        let text = self.sheets.entry(css).or_insert_with_key(|css| source.get(css).map(|f| book::decode(&f.bytes)).unwrap_or_default());
                        sheet.read(text);
                    }
                    _ => {}
                }
            }
        }
        let body = page.find("body").unwrap_or(&page);
        self.element(body, &sheet, State::default());
    }

    fn inside(&mut self, e: &El, sheet: &Sheet, s: State) {
        for k in &e.kids {
            if self.out.len() > MOST_TEXT {
                return;
            }
            match k {
                Node::Text(t) => self.text(t, s.pre),
                Node::El(e) => self.element(e, sheet, s),
            }
        }
    }

    fn element(&mut self, e: &El, sheet: &Sheet, mut s: State) {
        let name = e.name.to_lowercase();
        let look = sheet.look(e);
        if let Some(id) = e.attr("id").or(e.attr("name").filter(|_| name == "a")) {
            let place = format!("{}#{id}", self.at);
            self.places.entry(place).or_insert(self.out.len());
        }
        if look.hidden {
            return;
        }
        s.align = look.align.or(s.align);
        let align = s.align.map(|a| format!(" align=\"{a}\"")).unwrap_or_default();
        let (open, close) = match name.as_str() {
            "head" | "script" | "style" | "title" | "iframe" | "audio" | "video" | "rp" | "template" | "math" => return,
            "svg" => {
                // Covers are often a picture in a drawing.
                for i in e.all("image") {
                    self.picture(i.attr("href").unwrap_or(""));
                }
                return;
            }
            "img" => {
                self.picture(e.attr("src").unwrap_or(""));
                return self.inside(e, sheet, s);
            }
            // Where a page isn't valid, what follows ends up in here.
            "br" | "hr" => {
                self.raw(if name == "br" { "<br/>" } else { "<hr/>" });
                return self.inside(e, sheet, s);
            }
            "p" => {
                let indent = look.indent.unwrap_or(0);
                let space = look.space.unwrap_or(u32::from(indent == 0));
                (format!("<p height=\"{space}em\" width=\"{indent}pt\"{align}>"), "</p>")
            }
            "h1" => (format!("<h1{align}>"), "</h1>"),
            "h2" => (format!("<h2{align}>"), "</h2>"),
            "h3" => (format!("<h3{align}>"), "</h3>"),
            "h4" | "h5" | "h6" => (format!("<h4{align}>"), "</h4>"),
            "div" | "section" | "article" | "aside" | "figure" | "figcaption" | "header" | "footer" | "nav" | "main" | "center" | "address" => (format!("<div{align}>"), "</div>"),
            "pre" => {
                s.pre = true;
                ("<div><tt>".into(), "</tt></div>")
            }
            "blockquote" => ("<blockquote>".into(), "</blockquote>"),
            "ul" => ("<ul>".into(), "</ul>"),
            "ol" => ("<ol>".into(), "</ol>"),
            "li" => ("<li>".into(), "</li>"),
            "dl" => ("<dl>".into(), "</dl>"),
            "dt" => ("<dt>".into(), "</dt>"),
            "dd" => ("<dd>".into(), "</dd>"),
            "table" => ("<table>".into(), "</table>"),
            "tr" => ("<tr>".into(), "</tr>"),
            "td" => ("<td>".into(), "</td>"),
            "th" => ("<td><b>".into(), "</b></td>"),
            "sup" => ("<sup>".into(), "</sup>"),
            "sub" => ("<sub>".into(), "</sub>"),
            "u" | "ins" => ("<u>".into(), "</u>"),
            "s" | "del" | "strike" => ("<s>".into(), "</s>"),
            "small" => ("<small>".into(), "</small>"),
            "big" => ("<big>".into(), "</big>"),
            "code" | "tt" | "kbd" | "samp" if !s.pre => ("<tt>".into(), "</tt>"),
            "ruby" => return self.ruby(e),
            "a" if !s.link => match e.attr("href") {
                Some(h) if h.starts_with("http://") || h.starts_with("https://") => {
                    s.link = true;
                    (format!("<a href=\"{}\">", xml::escape(h)), "</a>")
                }
                Some(h) if !h.contains(':') => {
                    s.link = true;
                    let to = self.target(h);
                    self.raw("<a ");
                    self.link(to);
                    (">".into(), "</a>")
                }
                _ => (String::new(), ""),
            },
            _ => (String::new(), ""),
        };
        self.raw(&open);
        let heading = name.len() == 2 && name.starts_with('h');
        let italic = look.italic.unwrap_or(matches!(name.as_str(), "i" | "em" | "cite" | "dfn" | "var")) && !s.italic;
        let bold = look.bold.unwrap_or(matches!(name.as_str(), "b" | "strong")) && !s.bold && !heading;
        let mut tags = Vec::new();
        for (on, tag) in [(italic, "i"), (bold, "b"), (look.under && name != "a", "u"), (look.raised && name != "sup", "sup")] {
            if on {
                self.raw(&format!("<{tag}>"));
                tags.push(tag);
            }
        }
        (s.italic, s.bold) = (s.italic || italic, s.bold || bold || heading);
        self.inside(e, sheet, s);
        for tag in tags.iter().rev() {
            self.raw(&format!("</{tag}>"));
        }
        self.raw(close);
    }

    fn ruby(&mut self, e: &El) {
        let (mut word, mut reading) = (String::new(), String::new());
        for k in &e.kids {
            match k {
                Node::Text(t) => word.push_str(t.trim()),
                Node::El(e) if e.name == "rt" || e.name == "rtc" => reading.push_str(&e.text()),
                Node::El(e) if e.name == "rp" => {}
                Node::El(e) => word.push_str(&e.text()),
            }
        }
        self.text(&word, false);
        if !reading.is_empty() && self.readings.insert(format!("{word}\n{reading}")) {
            self.text(&format!("（{reading}）"), false);
        }
    }
}

/// A book as a MOBI file.
pub(crate) fn write(b: &Book) -> Result<Vec<u8>, String> {
    write_as(b, "")
}

/// `name`: its file's. Two books with the same title and author have different ones, and must not be
/// the same book for the Kindle.
fn write_as(b: &Book, name: &str) -> Result<Vec<u8>, String> {
    let mut w = Writer {
        book: b,
        out: Vec::new(),
        places: HashMap::new(),
        links: Vec::new(),
        pictures: Vec::new(),
        readings: HashSet::new(),
        sheets: HashMap::new(),
        at: String::new(),
    };
    w.raw("<html><head><guide>");
    if !b.toc.is_empty() {
        w.raw("<reference type=\"toc\" title=\"Contents\" ");
        w.link("\n".into());
        w.raw(" />");
    }
    w.raw("</guide></head><body>");
    let body = w.out.len();
    for (n, c) in b.spine.iter().enumerate() {
        if n > 0 {
            w.raw("<mbp:pagebreak/>");
        }
        w.chapter(&c.href);
        if w.out.len() > MOST_TEXT {
            return Err(tr("This book is too large for a Kindle.").into());
        }
    }
    if !b.toc.is_empty() {
        w.raw("<mbp:pagebreak/>");
        w.places.insert("\n".into(), w.out.len());
        w.raw("<h2>Contents</h2>");
        w.at = String::new();
        for t in &b.toc {
            w.raw(&format!("<div>{}<a ", "&nbsp;&nbsp;&nbsp;".repeat(t.depth.min(5) as usize)));
            let to = w.target(&t.href);
            w.link(to);
            w.raw(">");
            w.text(&t.title, false);
            w.raw("</a></div>");
        }
    }
    w.raw("</body></html>");
    for (at, to) in &w.links {
        let place = w.places.get(to).or_else(|| w.places.get(to.split('#').next()?)).copied().unwrap_or(body);
        w.out[*at..at + 10].copy_from_slice(format!("{place:010}").as_bytes());
    }
    let cover = b.cover.clone().map(|c| w.number(c) - 1);
    let pictures = draw(b, &w.pictures);
    pack(b, name, &w.out, &pictures, cover)
}

// ---- pictures --------------------------------------------------------------------------------------

/// All pictures as JPEG, on every core.
fn draw(b: &Book, all: &[String]) -> Vec<Vec<u8>> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(vec![Vec::new(); all.len()]);
    // Each may take a lot of memory for a moment.
    let many = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8).min(all.len());
    std::thread::scope(|s| {
        for _ in 0..many {
            // With the name of the threads whose panics only cost the book (see THREAD).
            let _ = std::thread::Builder::new().name(super::THREAD.into()).spawn_scoped(s, || {
                while let Some((i, href)) = Some(next.fetch_add(1, Relaxed)).and_then(|i| Some((i, all.get(i)?))) {
                    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| jpeg(&b.source.get(href)?.bytes, b.kind != Kind::Flow)));
                    if let Some(j) = made.ok().flatten() {
                        done.lock().unwrap_or_else(|e| e.into_inner())[i] = j;
                    }
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    // One that can't be read, such as a drawing, becomes a dot: the others keep their numbers.
    let dot = b"GIF89a\x01\0\x01\0\x80\0\0\xff\xff\xff\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
    done.iter_mut().filter(|p| p.is_empty()).for_each(|p| p.extend_from_slice(dot));
    done
}

fn jpeg(bytes: &[u8], page: bool) -> Option<Vec<u8>> {
    let mut img = super::library::picture(bytes)?;
    // A wide page of a comic is turned, so it fills the screen.
    if page && img.width() > img.height() * 6 / 5 {
        img = img.rotate90();
    }
    if img.width() > SCREEN.0 || img.height() > SCREEN.1 {
        img = img.resize(SCREEN.0, SCREEN.1, image::imageops::FilterType::CatmullRom);
    }
    let rgb = super::library::on_paper(&img);
    let mut out = Vec::new();
    let mut pen = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
    if page { pen.encode_image(&image::DynamicImage::ImageRgb8(rgb).to_luma8()).ok()? } else { pen.encode_image(&rgb).ok()? }
    Some(out)
}

// ---- the file --------------------------------------------------------------------------------------

const PIECE: usize = 4096;

fn pack(b: &Book, file: &str, text: &[u8], pictures: &[Vec<u8>], cover: Option<usize>) -> Result<Vec<u8>, String> {
    let mut records: Vec<Vec<u8>> = vec![Vec::new()];
    for (n, piece) in text.chunks(PIECE).enumerate() {
        // A letter that is cut in two is completed behind the piece, with how many bytes that took.
        let end = n * PIECE + piece.len();
        let more = text[end..].iter().take(3).take_while(|b| **b & 0xc0 == 0x80).count();
        let mut r = squeeze(piece);
        r.extend_from_slice(&text[end..end + more]);
        r.push(more as u8);
        records.push(r);
    }
    let last_text = records.len() - 1;
    let first_picture = records.len();
    records.extend_from_slice(pictures);
    let last_content = records.len() - 1;
    let flis = records.len();
    records.push(b"FLIS\0\0\0\x08\0\x41\0\0\0\0\0\0\xff\xff\xff\xff\0\x01\0\x03\0\0\0\x03\0\0\0\x01\xff\xff\xff\xff".to_vec());
    let mut fcis = b"FCIS\0\0\0\x14\0\0\0\x10\0\0\0\x01\0\0\0\0".to_vec();
    fcis.extend((text.len() as u32).to_be_bytes());
    fcis.extend(b"\0\0\0\0\0\0\0\x20\0\0\0\x08\0\x01\0\x01\0\0\0\0");
    records.push(fcis);
    records.push(b"\xe9\x8e\r\n".to_vec());
    if records.len() > 65_000 {
        return Err(tr("This book is too large for a Kindle.").into());
    }

    // The same book always gets the same number, so a newer copy replaces the old one's place.
    let nth = if file == file_name(&b.meta.title, &b.meta.author) { "" } else { file };
    let hash = <sha2::Sha256 as sha2::Digest>::digest(format!("{}\n{}{nth}", b.meta.title, b.meta.author));
    let uid = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
    let name: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();

    let mut facts: Vec<(u32, Vec<u8>)> = vec![(503, b.meta.title.clone().into()), (113, name.clone().into()), (504, name.into()), (501, b"EBOK".to_vec())];
    if !b.meta.author.is_empty() {
        facts.push((100, b.meta.author.clone().into()));
    }
    if !b.meta.language.is_empty() {
        facts.push((524, b.meta.language.clone().into()));
    }
    if let Some(c) = cover {
        facts.extend([(201, (c as u32).to_be_bytes().to_vec()), (202, (c as u32).to_be_bytes().to_vec()), (203, vec![0; 4])]);
    }
    let mut exth = Vec::new();
    for (kind, v) in &facts {
        exth.extend(kind.to_be_bytes());
        exth.extend((v.len() as u32 + 8).to_be_bytes());
        exth.extend(v);
    }
    let pad = 4 - exth.len() % 4;
    let mut head = b"EXTH".to_vec();
    head.extend((exth.len() as u32 + 12).to_be_bytes());
    head.extend((facts.len() as u32).to_be_bytes());
    head.extend(exth);
    head.extend(std::iter::repeat_n(0, pad));

    const NONE: u32 = u32::MAX;
    let title = b.meta.title.as_bytes();
    let mut r = Vec::with_capacity(8192);
    let w16 = |r: &mut Vec<u8>, v: usize| r.extend((v as u16).to_be_bytes());
    w16(&mut r, 2); // packed the PalmDOC way
    w16(&mut r, 0);
    r.extend((text.len() as u32).to_be_bytes());
    w16(&mut r, last_text);
    w16(&mut r, PIECE);
    r.extend([0; 4]);
    r.extend(b"MOBI");
    // Its length, a book, UTF-8, its number, version 6.
    for v in [232, 2, 65001, uid, 6] {
        r.extend(u32::to_be_bytes(v));
    }
    r.extend([0xff; 40]); // no lists of any kind
    r.extend((first_picture as u32).to_be_bytes());
    r.extend((16 + 232 + head.len() as u32).to_be_bytes());
    r.extend((title.len() as u32).to_be_bytes());
    r.extend(language(&b.meta.language).to_be_bytes());
    r.extend([0; 8]);
    r.extend(6u32.to_be_bytes());
    r.extend((if pictures.is_empty() { 0 } else { first_picture as u32 }).to_be_bytes());
    r.extend([0; 16]);
    r.extend(0x50u32.to_be_bytes()); // there is an EXTH
    r.extend([0; 32]);
    r.extend(NONE.to_be_bytes());
    r.extend(NONE.to_be_bytes()); // no copy protection
    r.extend(NONE.to_be_bytes());
    r.extend([0; 16]);
    r.resize(16 + 0xb0, 0);
    w16(&mut r, 1);
    w16(&mut r, last_content);
    for v in [1, flis as u32 + 1, 1, flis as u32, 1, 0, 0, NONE, 0, NONE, NONE, 1, NONE] {
        r.extend(u32::to_be_bytes(v));
    }
    debug_assert_eq!(r.len(), 16 + 232);
    r.extend(head);
    r.extend(title);
    r.extend([0; 2048]); // room that Kindles expect
    r.resize(r.len().next_multiple_of(4), 0);
    records[0] = r;

    let mut short: Vec<u8> = b.meta.title.chars().map(|c| if c.is_ascii_alphanumeric() { c as u8 } else { b'_' }).take(31).collect();
    short.resize(32, 0);
    let mut out = short;
    out.extend([0; 4]);
    // Seconds since 1904.
    let now = (crate::settings::now() as u32).wrapping_add(2_082_844_800);
    out.extend(now.to_be_bytes());
    out.extend(now.to_be_bytes());
    out.extend([0; 16]);
    out.extend(b"BOOKMOBI");
    out.extend((records.len() as u32 * 2 - 1).to_be_bytes());
    out.extend([0; 4]);
    w16(&mut out, records.len());
    let mut at = out.len() + records.len() * 8 + 2;
    for (n, r) in records.iter().enumerate() {
        out.extend((at as u32).to_be_bytes());
        out.extend((n as u32 * 2).to_be_bytes());
        at += r.len();
    }
    if at > u32::MAX as usize {
        return Err(tr("This book is too large for a Kindle.").into());
    }
    out.extend([0; 2]);
    records.iter().for_each(|r| out.extend(r));
    Ok(out)
}

/// Windows' number for a language.
fn language(code: &str) -> u32 {
    match code.get(..2).unwrap_or("").to_lowercase().as_str() {
        "zh" => 4,
        "de" => 7,
        "en" => 9,
        "es" => 10,
        "fr" => 12,
        "it" => 16,
        "ja" => 17,
        "ko" => 18,
        "nl" => 19,
        "pl" => 21,
        "pt" => 22,
        "ru" => 25,
        "sv" => 29,
        _ => 0,
    }
}

/// PalmDOC packing: what was there in the last 2047 bytes becomes a reference to it.
fn squeeze(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut seen: HashMap<&[u8], Vec<usize>> = HashMap::new();
    let mut i = 0;
    while i < data.len() {
        let mut best = (0, 0);
        for &p in data.get(i..i + 3).and_then(|k| seen.get(k)).into_iter().flat_map(|v| v.iter().rev().take(40)) {
            if i - p > 2047 {
                break;
            }
            let len = (3..=10).take_while(|n| i + n <= data.len() && data[p..p + n] == data[i..i + n]).last().unwrap_or(0);
            if len > best.0 {
                best = (len, i - p);
            }
            if len == 10 {
                break;
            }
        }
        let start = i;
        if best.0 >= 3 {
            out.extend((0x8000 | (best.1 << 3 | (best.0 - 3)) as u16).to_be_bytes());
            i += best.0;
        } else if data[i] == b' ' && data.get(i + 1).is_some_and(|c| (0x40..0x80).contains(c)) {
            out.push(data[i + 1] ^ 0x80);
            i += 2;
        } else if data[i] == 0 || (9..0x80).contains(&data[i]) {
            out.push(data[i]);
            i += 1;
        } else {
            let odd = data[i..].iter().take(8).take_while(|c| (1..9).contains(*c) || **c >= 0x80).count();
            out.push(odd as u8);
            out.extend_from_slice(&data[i..i + odd]);
            i += odd;
        }
        for p in start..i {
            if let Some(k) = data.get(p..p + 3) {
                seen.entry(k).or_default().push(p);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::books::book::{Chapter, File, Meta, Source, Toc};

    struct Files(Vec<(&'static str, Vec<u8>)>);
    impl Source for Files {
        fn get(&self, href: &str) -> Option<File> {
            self.0.iter().find(|f| f.0 == href).map(|f| File { bytes: f.1.clone(), mime: book::mime(href) })
        }
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 60, 255])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn goes_there_and_back() {
        let long = "猫と犬, été and ships. ".repeat(3000);
        let a = format!(
            "<html><head><link rel='stylesheet' href='s.css'/></head><body><h1>One</h1><p class='first'>A <span class='it'>slanted</span> &agrave; R&amp;D <a href='b.xhtml#n'>note</a></p><p>{long}</p><img src='p.png'/><img src='gone.svg'/></body></html>"
        );
        let b = "<html><body><p>Before</p><p id='n'>The <b>note</b> <ruby>漢字<rt>かんじ</rt></ruby> <ruby>漢字<rt>かんじ</rt></ruby></p><script>bad()</script></body></html>";
        let files = Files(vec![
            ("t/a.xhtml", a.into()),
            ("t/b.xhtml", b.into()),
            ("t/s.css", b"/* .it {} */ .it { font-style: italic } @media x { p.first { text-indent: 1.5em; text-align: center } }".to_vec()),
            ("t/p.png", png(2000, 900)),
        ]);
        let chapter = |h: &str| Chapter { href: h.into(), size: 1, spread: None, aside: false };
        let book = Book {
            meta: Meta { title: "Ships: 船?".into(), author: "Mara".into(), language: "en".into(), ..Default::default() },
            kind: Kind::Flow,
            spine: vec![chapter("t/a.xhtml"), chapter("t/b.xhtml")],
            toc: vec![Toc { title: "One".into(), href: "t/a.xhtml".into(), depth: 0 }, Toc { title: "Two".into(), href: "t/b.xhtml#n".into(), depth: 1 }],
            rtl: false,
            vertical: false,
            cover: Some("t/p.png".into()),
            source: Box::new(files),
        };
        let dir = std::env::temp_dir().join(format!("shorui-kindle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("x.mobi");
        std::fs::write(&file, write(&book).unwrap()).unwrap();
        let back = book::open(&file);
        let _ = std::fs::remove_dir_all(&dir);
        let back = back.unwrap();
        assert_eq!((back.meta.title.as_str(), back.meta.author.as_str()), ("Ships: 船?", "Mara"));
        let all: String = back.spine.iter().map(|c| String::from_utf8(back.source.get(&c.href).unwrap().bytes).unwrap()).collect();
        for t in ["<i>slanted</i>", "R&amp;D", "漢字（かんじ） 漢字</p>", "align=\"center\"", &long[..long.len() - 1]] {
            assert!(all.contains(t), "{t}");
        }
        assert!(!all.contains("bad()") && !all.contains('\u{fffd}'));
        assert!(back.toc.iter().any(|t| t.title == "Two"), "{:?}", back.toc);
        let cover = super::super::library::picture(&back.source.get(&back.cover.unwrap()).unwrap().bytes).unwrap();
        assert_eq!((cover.width(), cover.height()), (1072, 482));
    }

    #[test]
    fn names() {
        assert_eq!(file_name("A/B: \"C\"?", "D."), "A B C - D");
        assert_eq!(file_name("con", ""), "Book con");
        assert_eq!(file_name("...", ""), "Book");
    }
}
