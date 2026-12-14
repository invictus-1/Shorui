//! Changes to books and comics, for people who translate or correct them.
//!
//! The file itself stays as it is. What changed is kept beside it (`edited/<id>.json`) and laid
//! over the book whenever it opens. "Save a copy" makes a file with everything in it.

use std::{
    collections::HashMap,
    fs::File as Disk,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shorui_problems::{notes_damaged, notes_unread};

use super::{
    book::{self, Book, File, Kind, Source},
    xml,
    zip::Zip,
};
use crate::{
    convert::{from_book, to_book},
    settings::write_safely,
};

const MOVED: &str = "This part of the book can't be edited.";
/// How much the steps back may hold.
const MOST_STEPS: usize = 24 << 20;
const MOST_BOXES: usize = 200;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Work {
    /// Chapters that were changed, as they are now.
    files: HashMap<String, String>,
    /// The pages of a comic, if some were moved or taken out.
    order: Option<Vec<String>>,
    /// Text put over the pages of a comic.
    boxes: HashMap<String, Vec<Value>>,
}

/// How something was before a change.
enum Step {
    File(String, Option<String>),
    Order(Option<Vec<String>>),
    Boxes(String, Vec<Value>),
}

impl Step {
    fn size(&self) -> usize {
        match self {
            Self::File(_, t) => t.as_ref().map_or(0, String::len),
            Self::Order(o) => o.iter().flatten().map(String::len).sum(),
            Self::Boxes(_, b) => b.len() * 200,
        }
    }
}

#[derive(Default)]
struct State {
    work: Work,
    past: Vec<Step>,
    ahead: Vec<Step>,
}

impl State {
    /// Does a step, and returns the one that takes it back.
    fn swap(&mut self, s: Step) -> Step {
        fn put<T>(m: &mut HashMap<String, T>, k: &str, v: Option<T>) -> Option<T> {
            match v {
                Some(v) => m.insert(k.into(), v),
                None => m.remove(k),
            }
        }
        match s {
            Step::File(k, v) => {
                let was = put(&mut self.work.files, &k, v);
                Step::File(k, was)
            }
            Step::Order(o) => Step::Order(std::mem::replace(&mut self.work.order, o)),
            Step::Boxes(k, v) => {
                let was = put(&mut self.work.boxes, &k, Some(v).filter(|v| !v.is_empty())).unwrap_or_default();
                Step::Boxes(k, was)
            }
        }
    }
}

/// The changes to one book.
pub struct Edits {
    file: PathBuf,
    state: Mutex<State>,
}

/// A book with its changes laid over it.
struct Over(Box<dyn Source>, Arc<Edits>);

impl Source for Over {
    fn get(&self, href: &str) -> Option<File> {
        let changed = self.1.lock().work.files.get(href).cloned();
        match changed {
            Some(t) => Some(File { bytes: t.into_bytes(), mime: self.0.get(href)?.mime }),
            None => self.0.get(href),
        }
    }
}

impl Edits {
    /// Lays what was changed over a book that was just opened. An error if there are changes that
    /// can't be read right now: taking that for none would lose them.
    pub fn lay(file: PathBuf, b: &mut Book) -> Result<Arc<Self>, String> {
        let work: Work = match std::fs::read(&file) {
            Ok(t) => serde_json::from_slice(&t).unwrap_or_else(|_| {
                let _ = std::fs::rename(&file, file.with_extension("damaged.json"));
                notes_damaged();
                Work::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Work::default(),
            Err(e) => {
                notes_unread();
                return Err(format!("Your changes to this book can't be read: {e}"));
            }
        };
        let me = Arc::new(Self { file, state: Mutex::new(State { work, ..Default::default() }) });
        struct Nothing;
        impl Source for Nothing {
            fn get(&self, _: &str) -> Option<File> {
                None
            }
        }
        let source = std::mem::replace(&mut b.source, Box::new(Nothing));
        b.source = Box::new(Over(source, me.clone()));
        Ok(me)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What the page needs to know. The order of a comic comes as places in the file's own.
    pub fn now(&self, b: &Book) -> Value {
        let s = self.lock();
        let w = &s.work;
        let place: HashMap<&str, usize> = b.spine.iter().enumerate().map(|(i, c)| (c.href.as_str(), i)).collect();
        let order = w.order.as_ref().map(|o| o.iter().filter_map(|h| place.get(h.as_str())).collect::<Vec<_>>());
        json!({
            "changed": !w.files.is_empty() || w.order.is_some() || !w.boxes.is_empty(),
            "undo": !s.past.is_empty(), "redo": !s.ahead.is_empty(), "order": order, "boxes": w.boxes,
        })
    }

    fn keep(&self, s: &State) -> Result<(), String> {
        if let Some(d) = self.file.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let t = serde_json::to_vec(&s.work).map_err(|e| e.to_string())?;
        write_safely(&self.file, &t, None).inspect_err(shorui_problems::not_saved).map_err(|e| format!("Your change couldn't be saved: {e}"))
    }

    fn act(&self, step: Step) -> Result<(), String> {
        let s = &mut *self.lock();
        let back = s.swap(step);
        if let Err(e) = self.keep(s) {
            s.swap(back);
            return Err(e);
        }
        s.past.push(back);
        s.ahead.clear();
        while s.past.len() > 1 && s.past.iter().map(Step::size).sum::<usize>() > MOST_STEPS {
            s.past.remove(0);
        }
        Ok(())
    }

    /// One step back or forward. The answer says which chapter it was in.
    fn step(&self, undo: bool) -> Result<Value, String> {
        let s = &mut *self.lock();
        let Some(step) = (if undo { &mut s.past } else { &mut s.ahead }).pop() else { return Ok(Value::Null) };
        let href = match &step {
            Step::File(h, _) | Step::Boxes(h, _) => Some(h.clone()),
            Step::Order(_) => None,
        };
        let back = s.swap(step);
        if undo { &mut s.ahead } else { &mut s.past }.push(back);
        self.keep(s)?;
        Ok(json!(href))
    }

    /// Back to the file itself.
    pub fn forget(&self) -> Result<(), String> {
        let s = &mut *self.lock();
        match std::fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                shorui_problems::not_saved(&e);
                return Err(e.to_string());
            }
            _ => *s = State::default(),
        }
        Ok(())
    }

    /// `get`: the inside of a paragraph as it is in the file. `text`, `order`, `boxes`, `undo`
    /// and `redo` change something and answer with how things are now.
    pub fn ask(&self, b: &Book, v: &Value) -> Result<Value, String> {
        let href = v["href"].as_str().unwrap_or("");
        let mut at = json!(href);
        match v["do"].as_str().unwrap_or("") {
            what @ ("get" | "text") => {
                if b.kind != Kind::Flow || !b.spine.iter().any(|c| c.href == href) {
                    return Err(MOVED.into());
                }
                let f = b.source.get(href).ok_or(MOVED)?;
                let text = book::decode(&f.bytes);
                let p = find(&text, v["tag"].as_str().unwrap_or(""), v["n"].as_u64().unwrap_or(u64::MAX) as usize).ok_or(MOVED)?;
                // The page must mean the same words.
                if letters(&plain(&text[p.inside.clone()])) != letters(v["old"].as_str().unwrap_or("")) {
                    return Err(MOVED.into());
                }
                if what == "get" {
                    return Ok(json!({"inside": &text[p.inside], "xml": f.mime.contains("xhtml")}));
                }
                let new = v["new"].as_str().unwrap_or("");
                let out = match v["how"].as_str().unwrap_or("") {
                    "remove" => [&text[..p.all.start], &text[p.all.end..]].concat(),
                    "after" => {
                        let (open, name) = twin(&text[p.all.start..p.inside.start]);
                        [&text[..p.all.end], "\n", &open, new, "</", &name, ">", &text[p.all.end..]].concat()
                    }
                    _ if p.inside.is_empty() && p.inside.end == p.all.end => return Err(MOVED.into()), // <p/>
                    _ => [&text[..p.inside.start], new, &text[p.inside.end..]].concat(),
                };
                self.act(Step::File(href.into(), Some(in_utf8(out))))?;
            }
            "order" if b.kind == Kind::Images => {
                let mut left: Vec<_> = b.spine.iter().map(|c| Some(&c.href)).collect();
                let order: Vec<String> = v["order"].as_array().into_iter().flatten().filter_map(|n| left.get_mut(n.as_u64()? as usize)?.take().cloned()).collect();
                if order.is_empty() {
                    return Err("A comic can't be without pages.".into());
                }
                let same = order.len() == b.spine.len() && order.iter().zip(&b.spine).all(|(a, b)| *a == b.href);
                self.act(Step::Order((!same).then_some(order)))?;
            }
            "boxes" if b.kind == Kind::Images && b.spine.iter().any(|c| c.href == href) => {
                let boxes = v["boxes"].as_array().cloned().unwrap_or_default();
                if boxes.len() > MOST_BOXES {
                    return Err("There is too much text on this page.".into());
                }
                self.act(Step::Boxes(href.into(), boxes))?;
            }
            "undo" => at = self.step(true)?,
            "redo" => at = self.step(false)?,
            _ => return Err(MOVED.into()),
        }
        let mut now = self.now(b);
        now["at"] = at;
        Ok(now)
    }

    /// The whole book with its changes, as a new file. Pages of a comic that text was put on come
    /// from the folder `drawn`, named after their place in the file. Says what kind of file it is.
    pub fn save(&self, b: &Book, path: &Path, format: &str, drawn: &Path, to: &Path) -> Result<&'static str, String> {
        let full = |e: std::io::Error| format!("There is no room for the copy: {e}");
        let work = self.lock().work.clone();
        let mut out = BufWriter::new(Disk::create(to).map_err(full)?);
        if b.kind == Kind::Images {
            let mut zip = to_book::Pack::new(out);
            let place: HashMap<&str, usize> = b.spine.iter().enumerate().map(|(i, c)| (c.href.as_str(), i)).collect();
            let order = work.order.unwrap_or_else(|| b.spine.iter().map(|c| c.href.clone()).collect());
            for (n, href) in order.iter().enumerate() {
                let Some(i) = place.get(href.as_str()) else { continue };
                let own = work.boxes.contains_key(href).then(|| std::fs::read(drawn.join(i.to_string()))).transpose().map_err(|_| "A page with your text is missing. Try again.")?;
                let ending = if own.is_some() { "jpg" } else { href.rsplit('.').next().filter(|e| e.len() < 5).unwrap_or("jpg") };
                let Some(bytes) = own.or_else(|| Some(b.source.get(href)?.bytes)) else { continue };
                zip.add(&format!("{:05}.{ending}", n + 1), &bytes, false)?;
            }
            // Its title, and which way it is read.
            if let Some(info) = Zip::open(path).and_then(|z| z.read(&z.names().find(|n| n.to_lowercase().ends_with("comicinfo.xml"))?.to_string())) {
                zip.add("ComicInfo.xml", &info, true)?;
            }
            zip.finish()?;
            return Ok("cbz");
        }
        if let Some(z) = (format == "epub").then(|| Zip::open(path)).flatten() {
            // The same file again, with the changed chapters in their places.
            let mut zip = to_book::Pack::new(out);
            zip.add("mimetype", b"application/epub+zip", false)?;
            for n in z.names().filter(|n| *n != "mimetype" && !n.ends_with('/')) {
                let bytes = match work.files.get(n) {
                    Some(t) => t.clone().into_bytes(),
                    None => z.read(n).ok_or(book::DAMAGED)?,
                };
                let picture = book::mime(n).starts_with("image/") && !n.ends_with(".svg");
                zip.add(n, &bytes, !picture)?;
            }
            zip.finish()?;
            return Ok("epub");
        }
        let epub = to_book::epub(&from_book::doc(b)?)?;
        out.write_all(&epub).and_then(|_| out.flush()).map_err(full)?;
        Ok("epub")
    }
}

struct Place {
    all: std::ops::Range<usize>,
    inside: std::ops::Range<usize>,
}

/// The `n`th element called `tag`, counted the way a browser does.
fn find(text: &str, tag: &str, n: usize) -> Option<Place> {
    let b = text.as_bytes();
    let after = |from: usize, what: &str| text[from..].find(what).map(|i| from + i + what.len());
    let (mut at, mut seen, mut depth) = (0, 0, 0);
    let mut found: Option<(usize, usize)> = None;
    if tag.is_empty() {
        return None;
    }
    while let Some(i) = text[at..].find('<').map(|i| at + i) {
        let rest = &text[i..];
        if rest.starts_with("<!--") {
            at = after(i + 4, "-->")?;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            at = after(i, "]]>")?;
            continue;
        }
        // The end of the tag, past anything in quotation marks.
        let (mut end, mut quote) = (i + 1, 0);
        loop {
            match *b.get(end)? {
                c if quote != 0 => quote = if c == quote { 0 } else { quote },
                c @ (b'"' | b'\'') if rest.as_bytes().get(1) != Some(&b'!') => quote = c,
                b'>' => break,
                _ => {}
            }
            end += 1;
        }
        let end = end + 1;
        at = end;
        let closes = rest.starts_with("</");
        let name = &text[i + 1 + closes as usize..end];
        let name = &name[..name.find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(name.len())];
        let local = name.rsplit(':').next().unwrap_or(name);
        let empty = text[..end].ends_with("/>");
        if !closes && !empty && ["script", "style", "title", "textarea"].iter().any(|s| local.eq_ignore_ascii_case(s)) {
            // What is in these only looks like tags.
            let close = format!("</{}", name.to_lowercase());
            at = end + text[end..].to_ascii_lowercase().find(&close)?;
        }
        if !local.eq_ignore_ascii_case(tag) {
            continue;
        }
        match found {
            None if closes => {}
            None => {
                if seen == n {
                    if empty {
                        return Some(Place { all: i..end, inside: end..end });
                    }
                    found = Some((i, end));
                    depth = 1;
                }
                seen += 1;
            }
            Some((start, inside)) => {
                depth = if closes { depth - 1 } else { depth + !empty as usize };
                if depth == 0 {
                    return Some(Place { all: start..end, inside: inside..i });
                }
            }
        }
    }
    None
}

/// A start tag for another element like this one, and its name. An id is there only once.
fn twin(open: &str) -> (String, String) {
    let name: String = open[1..].chars().take_while(|c| !c.is_whitespace() && *c != '/' && *c != '>').collect();
    let el = xml::parse(&format!("{}/>", open.trim_end_matches('>').trim_end_matches('/')));
    let class = el.els().next().and_then(|e| e.attr("class")).map(|c| format!(" class=\"{}\"", xml::escape(c))).unwrap_or_default();
    (format!("<{name}{class}>"), name)
}

/// The words in a piece of a page.
fn plain(inside: &str) -> String {
    let (mut out, mut rest) = (String::new(), inside);
    while let Some(i) = rest.find('<') {
        out += &rest[..i];
        let end = if rest[i..].starts_with("<!--") { "-->" } else { ">" };
        rest = rest[i..].find(end).map_or("", |e| &rest[i + e + end.len()..]);
    }
    xml::unescape(&(out + rest))
}

fn letters(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '\u{feff}').collect()
}

/// It is kept in UTF-8, so it must not say anything else.
fn in_utf8(mut t: String) -> String {
    for word in ["encoding=", "charset="] {
        let head = t.floor_char_boundary(3000);
        let Some(i) = t[..head].to_ascii_lowercase().find(word).map(|i| i + word.len()) else { continue };
        let i = i + t[i..].starts_with(['"', '\'']) as usize;
        let len = t[i..].find(|c: char| !c.is_ascii_alphanumeric() && !"-_.:".contains(c)).unwrap_or(0);
        t.replace_range(i..i + len, "utf-8");
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<?xml version='1.0' encoding=\"Shift_JIS\"?><html><head><title><p></title><style>p > a{}</style></head><body><!-- <p>no</p> --><p class=\"a\" id=\"x\" title=\"a>b\">One <b>two</b>&amp;</p><div><p/><P>Three</P></div></body></html>";

    #[test]
    fn paragraphs_are_found() {
        let inside = |n| find(PAGE, "p", n).map(|p| &PAGE[p.inside]);
        assert_eq!([inside(0), inside(1), inside(2), inside(3)], [Some("One <b>two</b>&amp;"), Some(""), Some("Three"), None]);
        assert_eq!(find(PAGE, "div", 0).map(|p| &PAGE[p.inside]), Some("<p/><P>Three</P>"));
        assert!(find("<p", "p", 0).is_none() && find("<p>a", "p", 0).is_none() && find("", "", 0).is_none());
        assert_eq!(find("<div>a<div>b</div>c</div>", "div", 0).map(|p| p.inside), Some(5..19));
        assert_eq!(letters(&plain("One <b>two</b>&amp; <!-- x>y -->")), "Onetwo&");
        assert_eq!(twin("<p class=\"a\" id=\"x\">"), ("<p class=\"a\">".into(), "p".into()));
        assert!(in_utf8(PAGE.into()).starts_with("<?xml version='1.0' encoding=\"utf-8\"?><html>"));
    }

    struct One;
    impl Source for One {
        fn get(&self, _: &str) -> Option<File> {
            Some(File { bytes: PAGE.into(), mime: "application/xhtml+xml" })
        }
    }

    fn sample(kind: Kind) -> Book {
        let spine = ["a", "b", "c"].map(|h| book::Chapter { href: h.into(), size: 1, spread: None, aside: false }).into();
        Book { meta: Default::default(), kind, spine, toc: Vec::new(), rtl: false, vertical: false, cover: None, source: Box::new(One) }
    }

    #[test]
    fn changes_are_kept_and_taken_back() {
        let dir = std::env::temp_dir().join(format!("shorui-edit-{}", std::process::id()));
        let file = dir.join("x.json");
        let text = |b: &Book| String::from_utf8(b.source.get("a").unwrap().bytes).unwrap();
        let mut b = sample(Kind::Flow);
        let e = Edits::lay(file.clone(), &mut b).unwrap();
        let p = |how: &str, old: &str| json!({"do": "text", "href": "a", "tag": "p", "n": 0, "old": old, "how": how, "new": "Eins"});
        assert!(e.ask(&b, &p("", "something else")).is_err());
        assert_eq!(e.ask(&b, &p("", "One two&")).unwrap()["undo"], true);
        assert!(text(&b).contains("title=\"a>b\">Eins</p>"));
        e.ask(&b, &p("after", "Eins")).unwrap();
        assert!(text(&b).contains(">Eins</p>\n<p class=\"a\">Eins</p>"));
        e.ask(&b, &p("remove", "Eins")).unwrap();
        // Still there the next time
        let mut again = sample(Kind::Flow);
        Edits::lay(file.clone(), &mut again).unwrap();
        assert_eq!(text(&again), text(&b));
        for _ in 0..3 {
            e.ask(&b, &json!({"do": "undo"})).unwrap();
        }
        assert_eq!(text(&b), PAGE);
        assert_eq!(e.ask(&b, &json!({"do": "redo"})).unwrap()["changed"], true);
        e.forget().unwrap();
        assert!(text(&b) == PAGE && !file.exists());

        let mut c = sample(Kind::Images);
        let e = Edits::lay(file, &mut c).unwrap();
        assert!(e.ask(&c, &p("", "One two&")).is_err() && e.ask(&c, &json!({"do": "order", "order": []})).is_err());
        assert_eq!(e.ask(&c, &json!({"do": "order", "order": [2, 0, 0, 9]})).unwrap()["order"], json!([2, 0]));
        assert_eq!(e.ask(&c, &json!({"do": "order", "order": [0, 1, 2]})).unwrap()["order"], Value::Null);
        assert_eq!(e.ask(&c, &json!({"do": "boxes", "href": "b", "boxes": [{"text": "Hm"}]})).unwrap()["boxes"]["b"][0]["text"], "Hm");
        let _ = std::fs::remove_dir_all(dir);
    }
}
