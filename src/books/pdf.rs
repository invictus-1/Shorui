//! PDFs on the bookshelf. The page (ui/pdf.js) gets them as pictures with their text beside them.
//!
//! What you do to a PDF here goes into a copy that Shorui keeps (`edited/<id>.pdf`), a few seconds
//! later and when you leave. The file itself stays as it is. "Save a copy" gives you yours.

use crate::words::{fill, key, tr};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, SystemTime},
};

use serde_json::{Value, json};

use super::{
    book::{Book, Chapter, File, Kind, Meta, Source, Toc},
    library,
};
use crate::{
    render::{DocId, Edit, Link, Markup, OutlineItem, pages},
    settings::write_safely,
};

const DAMAGED: &str = key("This change can't be made.");

/// A cover is all the shelf wants from a PDF. The rest goes through [`Pdf`].
struct Cover(Option<Vec<u8>>);

impl Source for Cover {
    fn get(&self, _: &str) -> Option<File> {
        Some(File { bytes: self.0.clone()?, mime: "image/jpeg" })
    }
}

pub fn book(path: &Path) -> Result<Book, String> {
    let (count, cover) = pages::look(path)?;
    Ok(Book {
        meta: Meta::default(), // its file's name
        kind: Kind::Pdf,
        // One with a password doesn't say how many pages it has.
        spine: spine(count.max(1) as usize),
        toc: Vec::new(),
        rtl: false,
        vertical: false,
        cover: cover.is_some().then(String::new),
        source: Box::new(Cover(cover)),
    })
}

fn spine(count: usize) -> Vec<Chapter> {
    (0..count).map(|n| Chapter { href: n.to_string(), size: 1, spread: None, aside: false }).collect()
}

fn toc(outline: &[OutlineItem]) -> Vec<Toc> {
    outline.iter().filter_map(|o| Some(Toc { title: o.title.clone(), href: o.page?.to_string(), depth: o.depth })).take(5000).collect()
}

/// How long after the last change the copy is written. All of it is written each time, so a big PDF rests longer:
/// 4 seconds up to 20 MB, 30 from 200 MB. Leaving it writes at once.
fn rest(size: u64) -> Duration {
    Duration::from_millis(4000 + size.saturating_sub(20_000_000).min(180_000_000) * 26 / 180_000)
}

/// The PDF being read.
pub struct Pdf {
    pub id: String,
    doc: DocId,
    /// Of the file when it was opened.
    size: u64,
    edited: PathBuf,
    /// Counts changes, and which of them is in the copy.
    changes: AtomicU64,
    kept: AtomicU64,
    /// What the copy looked like when it was last read or written here. A second window can have the
    /// same PDF open.
    saving: Mutex<Option<(SystemTime, u64)>>,
    /// Tells the person that something couldn't be kept, once until it works again.
    tell: Box<dyn Fn(String) + Send + Sync>,
    told: AtomicBool,
}

impl Drop for Pdf {
    fn drop(&mut self) {
        pages::close(self.doc);
    }
}

impl Pdf {
    /// `Err("password")` if it needs one, or another one.
    pub fn open(id: &str, path: &Path, edited: PathBuf, password: Option<&str>, tell: impl Fn(String) + Send + Sync + 'static) -> Result<(Arc<Self>, Value), String> {
        let stamp = library::stamp(&edited);
        let file = if edited.is_file() { &edited } else { path };
        let (doc, sheets) = pages::open(file, password.map(String::from))?;
        let size = std::fs::metadata(file).map_or(0, |m| m.len());
        let me = Arc::new(Self { id: id.into(), doc, size, edited, changes: AtomicU64::new(0), kept: AtomicU64::new(0), saving: Mutex::new(stamp), tell: Box::new(tell), told: AtomicBool::new(false) });
        Ok((me.clone(), me.state(0, Some(&sheets), &[], false, false, "")))
    }

    /// `seen` comes back with a change that was made for the pages as they are now.
    fn state(&self, seen: u64, sheets: Option<&pages::Sheets>, redraw: &[u32], undo: bool, redo: bool, note: &'static str) -> Value {
        // The page has to know that one: there is nothing to undo about it.
        let code = if note == "Undone." { "undone" } else { "" };
        let mut v = json!({"seen": seen, "pages": redraw, "undo": undo, "redo": redo, "note": tr(note), "code": code, "changed": self.edited.is_file() || self.changes.load(SeqCst) > 0});
        if let Some(s) = sheets {
            (v["sizes"], v["spine"], v["toc"]) = (json!(s.sizes), json!(spine(s.sizes.len())), json!(toc(&s.outline)));
        }
        v
    }

    /// Nothing is written while this is held.
    #[cfg(test)]
    pub fn hold(&self) -> std::sync::MutexGuard<'_, Option<(SystemTime, u64)>> {
        self.saving.lock().unwrap()
    }

    /// Whether something was done that isn't in the copy yet.
    pub fn unkept(&self) -> bool {
        self.changes.load(SeqCst) != self.kept.load(SeqCst)
    }

    /// Writes the copy if there is something new. One with a password that would lose it isn't kept,
    /// and neither is one that another window has written meanwhile: its changes would be gone.
    pub fn keep(&self) -> Result<(), String> {
        let mut stamp = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.changes.load(SeqCst);
        if now == self.kept.load(SeqCst) {
            return Ok(());
        }
        let (bytes, open) = pages::bytes(self.doc).inspect_err(|_| shorui_problems::not_made())?;
        if open && pages::has_password(self.doc) {
            return Err(tr("This PDF has a password, and Shorui doesn't keep changed copies of it without one. Use \"Save a copy\" before you leave.").into());
        }
        if library::stamp(&self.edited) != *stamp {
            return Err(tr("This PDF was changed in another Shorui window, too. Use \"Save a copy\" to keep what you did in this one.").into());
        }
        if let Some(d) = self.edited.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        write_safely(&self.edited, &bytes, None).inspect_err(shorui_problems::not_saved).map_err(|e| fill("Your changes couldn't be saved: {why}", &[("why", &e)]))?;
        *stamp = library::stamp(&self.edited);
        self.kept.store(now, SeqCst);
        self.told.store(false, SeqCst);
        Ok(())
    }

    fn after(self: &Arc<Self>, (c, said): (Option<pages::Changes>, Option<String>)) -> Value {
        let Some(c) = c else { return said.map_or(Value::Null, |s| json!({"said": s})) };
        let n = self.changes.fetch_add(1, SeqCst) + 1;
        let (me, rest) = (Arc::downgrade(self), rest(self.size));
        let _ = std::thread::Builder::new().name("keep".into()).spawn(move || {
            std::thread::sleep(rest);
            // Only after the last of many.
            if let Some(me) = me.upgrade().filter(|m| m.changes.load(SeqCst) == n) {
                if let Err(e) = me.keep() && !me.told.swap(true, SeqCst) {
                    (me.tell)(e);
                }
            }
        });
        let mut v = self.state(c.seen, c.sheets.as_ref(), &c.pages, c.undo, c.redo, c.note);
        v["said"] = json!(said);
        v
    }

    /// Puts another PDF in before page `at`.
    pub fn insert(self: &Arc<Self>, path: &Path, at: u32) -> Result<Value, String> {
        Ok(self.after(pages::edit(self.doc, Edit::Insert { path: path.into(), at }, None)?))
    }

    /// As a file to save: all of it, or some pages.
    pub fn copy(&self, v: &Value) -> Result<Vec<u8>, String> {
        match v["pages"].as_array() {
            Some(_) => pages::extract(self.doc, list(&v["pages"])),
            None => pages::bytes(self.doc).map(|b| b.0),
        }
    }

    /// Back to the file itself.
    pub fn forget(&self) -> Result<(), String> {
        let mut stamp = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        self.kept.store(self.changes.load(SeqCst), SeqCst);
        // What another window did meanwhile isn't ours to throw away.
        if library::stamp(&self.edited) != *stamp {
            return Ok(());
        }
        *stamp = None;
        match std::fs::remove_file(&self.edited) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                shorui_problems::not_saved(&e);
                Err(e.to_string())
            }
            _ => Ok(()),
        }
    }

    /// "page/scale" or "page/scale/x/y/width/height", in dots.
    pub fn picture(&self, what: &str, night: bool) -> Option<Vec<u8>> {
        let p: Vec<&str> = what.split('/').collect();
        let n = |i: usize| p.get(i)?.parse::<u32>().ok();
        let part = if p.len() > 2 { Some([n(2)?, n(3)?, n(4)?, n(5)?]) } else { None };
        pages::picture(self.doc, n(0)?, p.get(1)?.parse().ok()?, part, night)
    }

    pub fn ask(self: &Arc<Self>, what: &str, v: &Value) -> Result<Value, String> {
        match what {
            "pdf-text" => {
                let t = pages::text(self.doc, num(&v["page"])).ok_or(tr("This page can't be read."))?;
                // Tenths of a point are plenty, and short.
                let short = |r: &[f32; 4]| r.map(|n| (n * 10.0).round() as i32);
                let links: Vec<_> = t.links.iter().map(|(r, l)| match l {
                    Link::Page(p) => json!({"at": short(r), "page": p}),
                    Link::Uri(u) => json!({"at": short(r), "url": u}),
                }).collect();
                Ok(json!({
                    "text": t.chars.iter().collect::<String>(),
                    "boxes": t.boxes.iter().flat_map(short).collect::<Vec<_>>(),
                    "marks": t.marks.iter().map(short).collect::<Vec<_>>(),
                    "notes": t.notes.iter().map(|(r, s)| json!({"at": short(r), "text": s})).collect::<Vec<_>>(),
                    "links": links,
                }))
            }
            "pdf-find" => {
                let (hits, next) = pages::find_from(self.doc, v["find"].as_str().unwrap_or(""), v["case"] == true, v["whole"] == true, num(&v["from"]))?;
                let hits: Vec<_> = hits.into_iter().map(|(page, f)| json!({"page": page, "rects": f.rects, "before": f.before, "matched": f.matched, "after": f.after})).collect();
                Ok(json!({"hits": hits, "next": next}))
            }
            "pdf-edit" => Ok(self.after(pages::edit(self.doc, change(v).ok_or(tr(DAMAGED))?, v["seen"].as_u64())?)),
            // Which of these have hidden edges.
            "pdf-cropped" => Ok(json!(pages::cropped(self.doc, numbers(&v["pages"]).ok_or(tr(DAMAGED))?)?)),
            "pdf-undo" => Ok(self.after(pages::history(self.doc, true)?)),
            "pdf-redo" => Ok(self.after(pages::history(self.doc, false)?)),
            "pdf-keep" => self.keep().map(|_| Value::Null),
            _ => Err("?".into()),
        }
    }
}

fn num(v: &Value) -> u32 {
    v.as_u64().unwrap_or(0).min(u32::MAX as u64) as u32
}

fn list(v: &Value) -> Vec<u32> {
    v.as_array().into_iter().flatten().map(num).collect()
}

/// A number of a page, and nothing else.
fn number(v: &Value) -> Option<u32> {
    v.as_u64()?.try_into().ok()
}

fn numbers(v: &Value) -> Option<Vec<u32>> {
    v.as_array()?.iter().map(number).collect()
}

fn point(v: &Value) -> Option<[f32; 2]> {
    let n = |i: usize| v[i].as_f64().map(|n| n as f32).filter(|n| n.is_finite());
    Some([n(0)?, n(1)?])
}

fn color(v: &Value) -> Option<[u8; 3]> {
    let n = |i: usize| v[i].as_u64().map(|n| n.min(255) as u8);
    Some([n(0)?, n(1)?, n(2)?])
}

fn change(v: &Value) -> Option<Edit> {
    let (page, pages) = (num(&v["page"]), list(&v["pages"]));
    let place = |v: &Value| (num(&v[0]), num(&v[1]));
    Some(match v["do"].as_str()? {
        "rotate" => Edit::Rotate { pages, clockwise: v["right"] == true },
        "delete" => Edit::Delete { pages },
        "move" => Edit::Move { pages, before: num(&v["before"]) },
        "crop" => {
            let ([l, t], [r, b]) = (point(&v["frame"])?, point(&json!([v["frame"][2], v["frame"][3]]))?);
            Edit::Crop { page: number(&v["page"])?, frame: [l, t, r, b], pages: numbers(&v["pages"])? }
        }
        "uncrop" => Edit::Uncrop { pages: numbers(&v["pages"])? },
        "blank" => Edit::Blank { page: number(&v["page"])?, after: v["after"] == true },
        "note" => Edit::Note { page, at: point(&v["at"])?, text: v["text"].as_str()?.into() },
        "ink" => Edit::Ink { page, points: v["points"].as_array()?.iter().map(point).collect::<Option<_>>()?, color: color(&v["color"])?, width: (v["width"].as_f64()? as f32).clamp(0.1, 60.0) },
        "erase" => Edit::RemoveAnnot { page, at: point(&v["at"])? },
        kind => Edit::Markup {
            kind: match kind {
                "highlight" => Markup::Highlight,
                "underline" => Markup::Underline,
                "strike" => Markup::Strikeout,
                _ => return None,
            },
            from: place(&v["from"]),
            to: place(&v["to"]),
            color: color(&v["color"])?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_big_pdf_is_written_less_often() {
        let s = |mb: u64| rest(mb * 1_000_000).as_secs();
        assert_eq!((s(0), s(20), s(110), s(200), s(5000)), (4, 4, 17, 30, 30));
    }

    #[test]
    fn changes() {
        let c = |v: Value| change(&v);
        assert!(matches!(c(json!({"do": "rotate", "pages": [1, 2], "right": true})), Some(Edit::Rotate { pages, clockwise: true }) if pages == [1, 2]));
        assert!(matches!(c(json!({"do": "underline", "from": [0, 3], "to": [1, 4], "color": [1, 2, 300]})), Some(Edit::Markup { kind: Markup::Underline, from: (0, 3), to: (1, 4), color: [1, 2, 255] })));
        assert!(matches!(c(json!({"do": "crop", "page": 2, "frame": [1, 2.5, 100, 200], "pages": [0, 2]})), Some(Edit::Crop { page: 2, frame: [1.0, 2.5, 100.0, 200.0], pages }) if pages == [0, 2]));
        assert!(matches!(c(json!({"do": "uncrop", "pages": [4]})), Some(Edit::Uncrop { pages }) if pages == [4]));
        assert!(matches!(c(json!({"do": "blank", "page": 3, "after": true})), Some(Edit::Blank { page: 3, after: true })));
        // A number that is missing, too large or none isn't page 1.
        for frame in [json!([1, 2, 3]), json!([1, 2, null, 4]), json!([1, 2, 1e300, 4]), json!("all"), Value::Null] {
            assert!(c(json!({"do": "crop", "page": 0, "frame": frame, "pages": [0]})).is_none(), "{frame}");
        }
        for page in [json!(-1), json!(0.5), json!("0"), json!(5e9), Value::Null] {
            assert!(c(json!({"do": "crop", "page": page, "frame": [1, 2, 100, 200], "pages": [0]})).is_none(), "{page}");
            assert!(c(json!({"do": "blank", "page": page})).is_none() && c(json!({"do": "uncrop", "pages": [0, page]})).is_none(), "{page}");
        }
        assert!(c(json!({"do": "format C:"})).is_none() && c(json!({"do": "note", "at": [1], "text": ""})).is_none() && c(Value::Null).is_none());
    }
}
