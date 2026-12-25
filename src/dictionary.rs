//! The Japanese dictionary: a word that is selected on a page or in a book, with its readings and what it means.
//!
//! The word list is JMdict, made into a pack of our own (`tools/dictionary-pack.py`). It isn't shipped with Shorui: like
//! the text recognition it is downloaded once from this project's releases after a click (`neural::install_dictionary`),
//! and lies in a folder of its own. A newer Shorui can know a newer one: the one that is there goes on working, and the
//! settings offer the other (`neural::DICTIONARIES`). The first look reads it, checks it against its checksum and keeps it, packed as it
//! is. Nothing that is looked up is sent anywhere or written down.

mod endings;
mod pack;

use crate::{
    neural::{self, Edition},
    words::{key, tr},
};
use pack::{Entry, Form, Pack, Reader, folded};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
    },
};

/// Of a long selection only the beginning can be a word.
const LOOKED_AT: usize = 60;
/// Entries in the card.
const SHOWN: usize = 6;

/// Where the packs are, and once one was needed, that one.
pub struct Shelf {
    dir: PathBuf,
    /// Those there can be, the newest first.
    editions: &'static [Edition],
    open: Mutex<Option<Arc<Pack>>>,
}

/// The only one, for the window and for the page with the books.
pub fn shelf() -> &'static Arc<Shelf> {
    static SHELF: OnceLock<Arc<Shelf>> = OnceLock::new();
    #[cfg(not(test))]
    let dir = crate::ocr::data_dir;
    #[cfg(test)]
    let dir = crate::testing::folder;
    SHELF.get_or_init(|| Arc::new(Shelf::new(dir().join("dictionary"), neural::DICTIONARIES)))
}

/// Why nothing can be looked up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum No {
    /// It isn't downloaded.
    Dictionary,
    Damaged,
}

impl No {
    pub fn why(self) -> &'static str {
        match self {
            No::Dictionary => tr("The Japanese dictionary isn't downloaded yet. You can get it in Settings."),
            No::Damaged => tr("The Japanese dictionary is damaged. Download it again in Settings."),
        }
    }
}

impl Shelf {
    pub fn new(dir: PathBuf, editions: &'static [Edition]) -> Self {
        Self { dir, editions, open: Mutex::new(None) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The one to download.
    pub fn newest(&self) -> &'static Edition {
        &self.editions[0]
    }

    /// The newest that is there and, as far as is known, whole. Quick enough to ask while a window is drawn.
    pub fn has(&self) -> Option<&'static Edition> {
        self.editions.iter().find(|e| neural::pack_whole(&self.dir, &e.pack))
    }

    /// There is none to use, as it was found damaged.
    pub fn damaged(&self) -> bool {
        self.has().is_none() && self.any_damaged()
    }

    fn any_damaged(&self) -> bool {
        self.editions.iter().any(|e| neural::is_damaged(&self.dir, &e.pack))
    }

    /// Another file lies there now, or none: lets go of the one it has.
    pub fn renew(&self) {
        *self.open.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Takes them all away. False if something had to stay.
    pub fn remove(&self) -> bool {
        let whole = neural::remove_dictionary(&self.dir);
        self.editions.iter().for_each(|e| neural::set_damaged(&self.dir, &e.pack, false));
        self.renew();
        whole
    }

    /// Reads the newest one the first time, which takes a moment. If that one is damaged, an older one does. Older ones
    /// go once the newest is in use.
    pub fn open(&self) -> Result<Arc<Pack>, No> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = &*open {
            return Ok(p.clone());
        }
        while let Some(e) = self.has() {
            let Some(p) = self.read(e).and_then(Pack::of) else {
                neural::set_damaged(&self.dir, &e.pack, true);
                continue;
            };
            if std::ptr::eq(e, self.newest()) {
                for old in self.editions[1..].iter().filter(|e| self.dir.join(format!("{}.ok", e.pack.file)).exists()) {
                    crate::cache_guard::retire(&self.dir, old.pack.file);
                }
            }
            return Ok(open.insert(Arc::new(p)).clone());
        }
        Err(if self.any_damaged() { No::Damaged } else { No::Dictionary })
    }

    fn read(&self, e: &Edition) -> Option<Vec<u8>> {
        use std::io::Read;
        let (.., len, sum) = crate::cache_guard::models().find(|m| m.0 == e.pack.file && m.1 == e.file)?;
        // One more, or it would grow at the end to twice as much.
        let mut data = Vec::with_capacity(len.min(pack::MOST) as usize + 1);
        std::fs::File::open(self.dir.join(e.file)).ok()?.take(len.min(pack::MOST) + 1).read_to_end(&mut data).ok()?;
        (format!("{:x}", Sha256::digest(&data)) == sum).then_some(data)
    }

    /// Looks up the longest word this text begins with.
    pub fn look(&self, text: &str) -> Result<Found, No> {
        find(&*self.open()?, text).ok_or(No::Damaged)
    }

    /// The same for the page with the books.
    pub fn answer(&self, text: &str) -> Value {
        match self.look(text) {
            Ok(f) => f.json(),
            Err(no) => json!({ "why": no.why() }),
        }
    }
}

/// What the card shows.
pub struct Found {
    /// The word as it stands in the text, or what was looked for if nothing was found.
    pub word: String,
    pub entries: Vec<Shown>,
}

pub struct Shown {
    /// How it is written, the way in the text first; its readings if it has no other way.
    pub words: Vec<String>,
    pub readings: Vec<String>,
    /// Whether the text has a form of it, like 食べた.
    pub bent: bool,
    pub meanings: Vec<Meant>,
}

pub struct Meant {
    /// The kinds of word, as keys of `words` or in English. Empty if they are those of the meaning before.
    pub kinds: Vec<Cow<'static, str>>,
    /// "archaism", "computing" and the like, in English as all of what follows.
    pub notes: String,
    pub text: String,
}

impl Meant {
    /// "Noun, verb with する", in the reader's language.
    pub fn kinds(&self) -> String {
        let all: Vec<&str> = self.kinds.iter().map(|k| if let Cow::Borrowed(k) = k { tr(k) } else { k }).collect();
        all.join(", ")
    }
}

impl Shown {
    /// "食べる、喰べる"
    pub fn heading(&self) -> String {
        self.words.join("、")
    }

    pub fn reading(&self) -> String {
        self.readings.join("、")
    }
}

impl Found {
    fn json(&self) -> Value {
        let entry = |e: &Shown| {
            let meanings: Vec<_> = e.meanings.iter().map(|m| json!({ "kinds": m.kinds(), "notes": m.notes, "text": m.text })).collect();
            json!({ "word": e.heading(), "reading": e.reading(), "bent": e.bent, "meanings": meanings })
        };
        json!({ "word": self.word, "entries": self.entries.iter().map(entry).collect::<Vec<_>>() })
    }
}

/// Kana, or characters that Japanese has too.
fn japanese(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{309d}'..='\u{309f}' | '\u{30a1}'..='\u{30fa}' | '\u{30fc}'..='\u{30ff}' | '々' | '〆' | '〇' | '\u{ff66}'..='\u{ff9f}')
        || matches!(c, '\u{2e80}'..='\u{2fdf}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

/// What there is to look up in selected text: from its first letter on, without line breaks and spaces. None if that
/// isn't Japanese, or could only be Chinese or Korean.
pub fn wanted(text: impl Iterator<Item = char>) -> Option<String> {
    let mut letters = text.skip_while(|c| !c.is_alphanumeric());
    // Ｔシャツ and 3日 are words too.
    let mut all = String::new();
    for k in 0..4 {
        let c = letters.next()?;
        all.push(c);
        if japanese(c) {
            break;
        }
        if k == 3 || !(c.is_ascii_alphanumeric() || matches!(c, '０'..='９' | 'Ａ'..='Ｚ' | 'ａ'..='ｚ')) {
            return None;
        }
    }
    let nothing = |c: &char| c.is_whitespace() || c.is_control() || matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{fffe}' | '\u{ffff}');
    let more = LOOKED_AT - all.chars().count();
    all.extend(letters.filter(|c| !nothing(c)).take(more));
    Some(all)
}

/// None: the pack is damaged.
fn find(pack: &Pack, text: &str) -> Option<Found> {
    let plain: Vec<char> = pack::plain(text).chars().filter(|c| !c.is_whitespace()).take(LOOKED_AT).collect();
    let low: Vec<char> = plain.iter().map(|c| folded(*c)).collect();
    let mut reader = Reader::of(pack);
    // An ending adds a few letters to the longest word there is.
    for n in (1..=plain.len().min(pack.longest + 12)).rev() {
        let word: String = low[..n].iter().collect();
        let mut hits: Vec<(usize, String, endings::Kinds, bool)> = Vec::new();
        for (i, (base, kinds)) in endings::bases(&word).into_iter().enumerate() {
            for id in reader.find(&base)? {
                hits.push((id, base.clone(), kinds, i > 0));
            }
        }
        // The word as it is comes before its forms.
        hits.sort_by_key(|h| (h.0, h.3));
        let mut ids: Vec<_> = hits.iter().map(|h| h.0).collect();
        ids.dedup();
        let entries = reader.entries(&ids)?;
        let written: String = plain[..n].iter().collect();
        let mut found: Vec<(i32, Shown)> = Vec::new();
        for (id, e) in ids.iter().zip(&entries) {
            let hit = hits.iter().filter(|h| h.0 == *id).find(|h| !h.3 || kinds_of(pack, e) & h.2 != 0);
            found.extend(hit.and_then(|h| shown(pack, e, &h.1, &written, h.3)));
        }
        if !found.is_empty() {
            found.sort_by_key(|f| -f.0);
            return Some(Found { word: written, entries: found.into_iter().take(SHOWN).map(|f| f.1).collect() });
        }
    }
    Some(Found { word: plain.iter().take(12).collect(), entries: Vec::new() })
}

fn kinds_of(pack: &Pack, e: &Entry) -> endings::Kinds {
    e.meanings.iter().flat_map(|m| &m.kinds).fold(0, |all, k| all | endings::kinds(&pack.names[*k].0))
}

/// An entry found by `base`, and how much it is likely to be meant. `text`: how it stands in the text.
fn shown(pack: &Pack, e: &Entry, base: &str, text: &str, bent: bool) -> Option<(i32, Shown)> {
    let low = |f: &Form| pack::plain(&f.text).chars().filter(|c| !c.is_whitespace()).map(folded).collect::<String>();
    // Of コーヒー and こーひー, the one that begins like the text.
    let like = |f: &Form| f.text.chars().next() == text.chars().next();
    let of = |all: &[Form]| all.iter().enumerate().filter(|(_, f)| low(f) == base).max_by_key(|(_, f)| (like(f), f.common)).map(|(i, _)| i);
    let (written, said) = (of(&e.written), of(&e.said));
    let form = written.map(|i| &e.written[i]).or(said.map(|i| &e.said[i]))?;

    // The readings that go with what stands there, and the ways to write what is said there.
    let fits = |r: &Form, k: usize| !r.alone && (r.only.is_empty() || r.only.contains(&k));
    let mut readings: Vec<&Form> = e.said.iter().filter(|r| !r.hidden && written.is_none_or(|k| fits(r, k))).collect();
    let mut words: Vec<&Form> = e.written.iter().enumerate().filter(|(k, w)| !w.hidden && (written.is_some() || said.is_none_or(|s| fits(&e.said[s], *k)))).map(|(_, w)| w).collect();
    // First the one in the text, then the usual ones.
    words.sort_by_key(|w| (!std::ptr::eq(*w, form), w.odd));
    readings.sort_by_key(|r| (!std::ptr::eq(*r, form), r.odd));
    let texts = |all: Vec<&Form>| all.into_iter().take(5).map(|f| f.text.clone()).collect::<Vec<_>>();
    let (mut words, mut readings) = (texts(words), texts(readings));
    if let Some(k) = written.filter(|k| e.written[*k].hidden) {
        // A spelling that is only there to be found: still the one that stands there.
        words.insert(0, e.written[k].text.clone());
    }
    let note = |n: &usize| pack.names[*n].0.as_str();
    let first = e.meanings.first()?;
    let kana = e.written.iter().all(|w| w.hidden) || first.notes.iter().any(|n| note(n) == "uk");
    // する is hardly ever written 為る: that comes behind it.
    if words.is_empty() || (kana && written.is_none()) {
        (words, readings) = (readings, words);
    }

    let mut meanings = Vec::new();
    let mut before: &[usize] = &[];
    for m in &e.meanings {
        let here = |only: &[usize], at: Option<usize>| only.is_empty() || at.is_none_or(|i| only.contains(&i));
        if !here(&m.written, written) || !here(&m.said, said) {
            continue;
        }
        let kinds = if m.kinds == before { Vec::new() } else { m.kinds.iter().map(|k| kind(&pack.names[*k])).fold(Vec::new(), |mut all, k| {
            if !all.contains(&k) {
                all.push(k);
            }
            all
        }) };
        before = &m.kinds;
        let notes = m.notes.iter().map(|n| pack.names[*n].1.as_str()).chain((!m.remark.is_empty()).then_some(m.remark.as_str()));
        meanings.push(Meant { kinds, notes: notes.collect::<Vec<_>>().join(", "), text: m.text.join("; ") });
    }
    let old = first.notes.iter().any(|n| matches!(note(n), "arch" | "obs" | "rare"));
    // A common way to write or say it counts, and for kana that it's usually written so.
    let common = i32::from(form.common).max(if written.is_none() { e.written.iter().map(|w| i32::from(w.common)).max().unwrap_or(0) / 2 } else { 0 });
    // The words used most have the most meanings: 行く before 行う, 居る before 要る.
    let score = common + 4 * e.meanings.len().min(10) as i32 + if written.is_none() && kana { 60 } else { 0 } + if like(form) { 25 } else { 0 } - if bent { 20 } else { 0 } - if form.odd || form.hidden { 40 } else { 0 } - if old { 50 } else { 0 };
    (!meanings.is_empty()).then_some((score, Shown { words, readings, bent, meanings }))
}

/// The kind of a word in plain terms. Those only grammars have a name for stay as the list has them.
fn kind((short, long): &(String, String)) -> Cow<'static, str> {
    Cow::Borrowed(match short.as_str() {
        "n" => key("Noun"),
        "n-pref" => key("Noun, used in front of another"),
        "n-suf" => key("Noun, used behind another"),
        "pn" => key("Pronoun"),
        "num" => key("Number||kind of word"),
        "ctr" => key("Word for counting"),
        "adj-i" | "adj-ix" => key("い-adjective"),
        "adj-na" => key("な-adjective"),
        "adj-no" => key("With の before a noun"),
        "adj-pn" | "adj-f" => key("Only before a noun"),
        "adj-t" => key("With たる before a noun"),
        "adv" => key("Adverb"),
        "adv-to" => key("Adverb, with と"),
        "vs" => key("With する a verb"),
        "vs-i" | "vs-s" | "vk" | "vz" => key("Irregular verb"),
        "vt" => key("Transitive||kind of verb"),
        "vi" => key("Intransitive||kind of verb"),
        s if s.starts_with("v1") => key("る-verb||kind of verb, ichidan"),
        s if s.starts_with("v5") => key("う-verb||kind of verb, godan"),
        "exp" => key("Expression"),
        "int" => key("Interjection"),
        "conj" => key("Conjunction"),
        "prt" => key("Particle"),
        "pref" => key("Prefix"),
        "suf" => key("Suffix"),
        "aux" | "aux-v" | "aux-adj" | "cop" => key("Auxiliary word"),
        _ => return Cow::Owned(long.clone()),
    })
}

/// A small dictionary of made-up entries, for tests.
#[cfg(test)]
pub mod made {
    use super::*;
    use std::collections::BTreeMap;

    fn number(mut n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while n > 127 {
            out.push(n as u8 & 127 | 128);
            n >>= 7;
        }
        out.push(n as u8);
        out
    }

    fn text(s: &str) -> Vec<u8> {
        [number(s.len()), s.as_bytes().to_vec()].concat()
    }

    /// Written forms and readings (with a `!` common, with a `?` only to be found), and meanings: kind, note, text.
    pub type Line<'a> = (&'a [&'a str], &'a [&'a str], &'a [(&'a str, &'a str, &'a str)]);

    pub const WORDS: &[Line] = &[
        (&["食べる!", "喰べる"], &["たべる!"], &[("v1", "", "to eat"), ("v1", "", "to live on\nto subsist on")]),
        (&["食"], &["しょく"], &[("n", "", "meal")]),
        (&["食べ物!"], &["たべもの!"], &[("n", "", "food")]),
        (&["為る?"], &["する!"], &[("vs-i", "uk", "to do")]),
        (&["刷る"], &["する"], &[("v5r", "", "to print")]),
        (&["下!"], &["した!"], &[("n", "", "below")]),
        (&["読む!"], &["よむ!"], &[("v5m", "", "to read")]),
        (&["高い!"], &["たかい!"], &[("adj-i", "", "high\ntall")]),
        (&["帰る!"], &["かえる!"], &[("v5r", "", "to go home")]),
        (&["変える!"], &["かえる!"], &[("v1", "", "to change")]),
        (&["蛙"], &["かえる", "カエル"], &[("n", "uk", "frog")]),
        (&["本!"], &["ほん!"], &[("n", "", "book")]),
        (&["日本!"], &["にほん!", "にっぽん!"], &[("n", "", "Japan")]),
        (&["日本語!"], &["にほんご!"], &[("n", "", "Japanese (language)")]),
        (&[], &["コーヒー!"], &[("n", "food", "coffee")]),
        (&["書類!"], &["しょるい!"], &[("n", "", "documents\npapers")]),
    ];

    pub fn pack(words: &[Line]) -> Vec<u8> {
        let names = ["v1", "v5r", "v5m", "vs-i", "n", "adj-i", "uk", "food"];
        let place = |n: &str| names.iter().position(|x| *x == n).unwrap();
        let bare = |f: &str| f.trim_end_matches(['!', '?']).to_string();
        let mut keys: BTreeMap<Vec<u8>, Vec<usize>> = BTreeMap::new();
        let mut entries = Vec::new();
        for (n, (written, said, meanings)) in words.iter().enumerate() {
            let form = |f: &str| [vec![f.ends_with('?') as u8, if f.ends_with('!') { 80 } else { 0 }], text(&bare(f))].concat();
            let mut e = number(written.len());
            written.iter().for_each(|f| e.extend(form(f)));
            e.extend(number(said.len()));
            said.iter().for_each(|f| e.extend([form(f), number(0)].concat()));
            e.extend(number(meanings.len()));
            for (kind, note, what) in *meanings {
                e.extend([number(1), number(place(kind))].concat());
                e.extend(if note.is_empty() { number(0) } else { [number(1), number(place(note))].concat() });
                e.extend([number(0), number(0), text(""), text(what)].concat());
            }
            entries.extend([number(e.len()), e].concat());
            for f in written.iter().chain(*said) {
                let k: String = bare(f).chars().map(folded).collect();
                let ids = keys.entry(k.into_bytes()).or_default();
                if !ids.contains(&n) {
                    ids.push(n);
                }
            }
        }
        let mut block = Vec::new();
        for (k, ids) in &keys {
            block.extend([number(0), number(k.len()), k.clone(), number(ids.len())].concat());
            let mut before = 0;
            ids.iter().for_each(|i| block.extend(number(i - std::mem::replace(&mut before, *i))));
        }
        let [entries, block] = [entries, block].map(|b| miniz_oxide::deflate::compress_to_vec(&b, 6));
        let u32s = |all: &[usize]| all.iter().flat_map(|n| (*n as u32).to_le_bytes()).collect::<Vec<_>>();
        let head = [b"SHJMD01\n2026-01-01\0\0".to_vec(), u32s(&[8, names.len(), words.len(), 256, 1, 1])].concat();
        let list: Vec<u8> = names.iter().flat_map(|n| [text(n), text(if *n == "food" { "food, cooking" } else { "long name" })].concat()).collect();
        let first = keys.keys().next().unwrap();
        [head, list, number(first.len()), first.clone(), u32s(&[0, entries.len()]), u32s(&[0, block.len()]), entries, block].concat()
    }

    /// A pack of its own with this in it, known like a real one. Every name only for one content.
    pub fn edition(name: &str, made: &'static str, data: &[u8]) -> Edition {
        let leak = |s: String| -> &'static str { s.leak() };
        let sum = |b: &[u8]| -> &'static str { format!("{:x}", Sha256::digest(b)).leak() };
        let (file, zip) = (leak(format!("jmdict-{name}.bin")), leak(format!("dictionary-{name}.zip")));
        let packed = packed(file, data);
        let pack = neural::Pack { file: zip, sha256: sum(&packed), bytes: packed.len() as u64, release: "made-up" };
        let mut all = crate::cache_guard::MADE_UP.lock().unwrap();
        if !all.0.iter().any(|m| m.1 == file) {
            all.0.push((zip, file, data.len() as u64, sum(data)));
            all.1.push((leak(format!("{zip}.ok")), pack.sha256));
        }
        Edition { pack, file, made }
    }

    /// A zip archive with one file, nothing packed.
    pub fn packed(name: &str, data: &[u8]) -> Vec<u8> {
        let size = (data.len() as u32).to_le_bytes();
        let head = [&[20, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0][..], &size, &size, &(name.len() as u16).to_le_bytes(), &[0, 0]].concat();
        let mut out = [b"PK\x03\x04", &head[..], name.as_bytes(), data].concat();
        let (at, dir) = (out.len() as u32, [b"PK\x01\x02\x14\0", &head[..], &[0; 14], name.as_bytes()].concat());
        out.extend(&dir);
        out.extend([b"PK\x05\x06\0\0\0\0\x01\0\x01\0", &(dir.len() as u32).to_le_bytes()[..], &at.to_le_bytes(), &[0, 0]].concat());
        out
    }

    /// Lays it on the shelf, with this in it in place of what belongs there.
    pub fn lay(dir: &Path, e: &Edition, file: &[u8]) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(e.file), file).unwrap();
        std::fs::write(dir.join(format!("{}.ok", e.pack.file)), e.pack.sha256).unwrap();
    }

    /// A shelf in a new folder with this file on it, which counts as whole if it is like `right`.
    pub fn shelf(name: &str, file: &[u8], right: &[u8]) -> Arc<Shelf> {
        let dir = crate::testing::folder().join(format!("dictionary-{name}"));
        let e = edition(name, "2026-01-01", right);
        lay(&dir, &e, file);
        Arc::new(Shelf::new(dir, vec![e].leak()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn small() -> Pack {
        Pack::of(made::pack(made::WORDS)).unwrap()
    }

    /// The word found, and the first way each entry is written.
    fn look(p: &Pack, text: &str) -> (String, Vec<String>) {
        let f = find(p, text).unwrap();
        (f.word, f.entries.iter().map(|e| e.words[0].clone()).collect())
    }

    #[test]
    fn the_longest_word_at_the_beginning_wins() {
        let p = small();
        for (text, word, first) in [
            ("日本語を読む", "日本語", "日本語"),
            ("日本の本", "日本", "日本"),
            ("食べ物が好き", "食べ物", "食べ物"),
            ("食べたものは", "食べた", "食べる"),
            ("食べませんでした。", "食べませんでした", "食べる"),
            ("食事", "食", "食"),
            ("高くないです", "高くない", "高い"),
            ("読めば分かる", "読めば", "読む"),
            ("していました", "していました", "する"),
            ("帰った人", "帰った", "帰る"),
            ("珈琲コーヒー", "珈琲コーヒー", ""),
            ("ｺｰﾋｰを", "コーヒー", "コーヒー"),
            ("こーひー", "こーひー", "コーヒー"),
            ("書類と本", "書類", "書類"),
            // Look-alikes of 日 and 高 that some PDFs have, and a が in two pieces.
            ("\u{2f47}本", "日本", "日本"),
        ] {
            let (w, all) = look(&p, text);
            assert_eq!((w.as_str(), all.first().map_or("", |s| s.as_str())), (word, first), "{text}: {all:?}");
        }
        // 帰た is no form of 帰る, so only 帰 is left, which this one doesn't have.
        assert!(look(&p, "帰た").1.is_empty());
    }

    #[test]
    fn what_is_likely_meant_comes_first() {
        let p = small();
        assert_eq!(look(&p, "かえる").1, ["帰る", "変える", "かえる"]);
        assert_eq!(look(&p, "カエル").1[0], "カエル");
        // It is below, and the past of する too.
        let f = find(&p, "した").unwrap();
        let all: Vec<_> = f.entries.iter().map(|e| (e.heading(), e.bent)).collect();
        assert!(all.contains(&("する".into(), true)) && all.contains(&("下".into(), false)), "{all:?}");
        // かえた is only 変える, かえった only 帰る.
        assert_eq!((look(&p, "かえた").1, look(&p, "かえった").1), (vec!["変える".to_string()], vec!["帰る".to_string()]));
    }

    #[test]
    fn an_entry_is_shown_whole() {
        let f = find(&small(), "食べた").unwrap();
        let e = &f.entries[0];
        assert_eq!((e.heading().as_str(), e.reading().as_str(), e.bent), ("食べる、喰べる", "たべる", true));
        let all: Vec<_> = e.meanings.iter().map(|m| (m.kinds(), m.text.as_str())).collect();
        assert_eq!(all, [("る-verb".to_string(), "to eat"), (String::new(), "to live on; to subsist on")]);
        let f = find(&small(), "コーヒー").unwrap();
        assert_eq!((f.entries[0].reading().as_str(), f.entries[0].meanings[0].notes.as_str()), ("", "food, cooking"));
        // A spelling that is only there to be found isn't shown by itself.
        let f = find(&small(), "する").unwrap();
        assert_eq!((f.entries[0].heading().as_str(), f.entries[0].reading().as_str()), ("する", ""));
        // What is usually written in kana is shown so, with the other way behind it.
        let f = find(&small(), "カエル").unwrap();
        assert_eq!((f.entries[0].heading().as_str(), f.entries[0].reading().as_str()), ("カエル、かえる", "蛙"));
        let v = made::shelf("json", &made::pack(made::WORDS), &made::pack(made::WORDS)).answer("食べた");
        assert_eq!((&v["word"], &v["entries"][0]["reading"], &v["entries"][0]["meanings"][0]["text"]), (&json!("食べた"), &json!("たべる"), &json!("to eat")));
    }

    #[test]
    fn only_japanese_is_looked_up() {
        let of = |s: &str| wanted(s.chars());
        assert_eq!(of("「食べ\r\nた」と\u{fffe}").as_deref(), Some("食べた」と"));
        assert_eq!(of("Ｔシャツ").as_deref(), Some("Ｔシャツ"));
        for no in ["", "word", "  ...", "слово", "단어", "one 本", "\u{202e}"] {
            assert_eq!(of(no), None, "{no}");
        }
        assert_eq!(of(&"本".repeat(5_000)).unwrap().chars().count(), LOOKED_AT);
    }

    #[test]
    fn one_that_is_missing_or_damaged_says_so() {
        let good = made::pack(made::WORDS);
        let s = made::shelf("whole", &good, &good);
        assert!(s.has().is_some() && s.look("食べる").is_ok());
        // Taken away under it: it goes on with what it has until it is told.
        std::fs::remove_file(s.dir().join(s.newest().file)).unwrap();
        assert!(s.look("食べる").is_ok() && s.has().is_none());
        s.renew();
        assert_eq!(s.look("食べる").err(), Some(No::Dictionary));
        // Cut short.
        assert_eq!(made::shelf("short", &good[..good.len() - 1], &good).look("食べる").err(), Some(No::Dictionary));
    }

    fn fetch(s: &Shelf, from: &Path) -> Result<(), String> {
        let from = format!("file:///{}/", from.display().to_string().replace('\\', "/"));
        neural::dictionary_into(s, Some(&from), &std::sync::mpsc::channel().0, &egui::Context::default())
    }

    /// Where these can be fetched.
    fn server(name: &str, all: &[(&Edition, &[u8])]) -> PathBuf {
        let from = crate::testing::folder().join(format!("dictionary-server-{name}"));
        std::fs::create_dir_all(&from).unwrap();
        all.iter().for_each(|(e, data)| std::fs::write(from.join(e.pack.file), made::packed(e.file, data)).unwrap());
        from
    }

    fn left(s: &Shelf) -> usize {
        std::fs::read_dir(s.dir()).unwrap().count()
    }

    /// One byte is another one: found out by the first look, and fetched again. Taken away it is gone, too.
    #[test]
    fn a_damaged_one_is_fetched_again() {
        let good = made::pack(made::WORDS);
        let mut bad = good.clone();
        bad[good.len() / 2] ^= 1;
        let s = made::shelf("damaged", &bad, &good);
        assert!(s.has().is_some());
        assert_eq!(s.look("食べる").err(), Some(No::Damaged));
        assert!(s.has().is_none() && s.damaged() && s.answer("食べる")["why"].as_str().unwrap().contains("damaged"));
        // No net: it stays as it is.
        assert!(fetch(&s, Path::new("C:/nowhere-at-all")).is_err() && s.damaged());
        let from = server("damaged", &[(s.newest(), &good)]);
        fetch(&s, &from).unwrap();
        assert!(s.has().is_some() && !s.damaged() && s.look("食べる").is_ok());
        // Damaged again, and its mark with it, before anybody looked.
        made::lay(s.dir(), s.newest(), &bad);
        std::fs::write(s.dir().join(format!("{}.ok", s.newest().pack.file)), "0".repeat(64)).unwrap();
        fetch(&s, &from).unwrap();
        assert!(s.look("食べる").is_ok());
        made::lay(s.dir(), s.newest(), &bad);
        assert!(s.remove() && left(&s) == 0 && !s.damaged());
        assert_eq!(s.look("食べる").err(), Some(No::Dictionary));
    }

    /// A newer Shorui knows a newer one: the older goes on until that one is there, whole, and used.
    #[test]
    fn a_newer_one_takes_the_place_of_the_older() {
        let (first, second) = (made::pack(&made::WORDS[..3]), made::pack(made::WORDS));
        let all: &'static [Edition] = vec![made::edition("two", "2027-02-02", &second), made::edition("one", "2027-01-01", &first)].leak();
        let s = Shelf::new(crate::testing::folder().join("dictionary-newer"), all);
        assert!(s.has().is_none());
        made::lay(s.dir(), &all[1], &first);
        let found = |word: &str| !s.look(word).unwrap().entries.is_empty();
        assert!(s.has().unwrap().made == "2027-01-01" && found("食べる") && !found("日本語"));
        // It can't be had, or comes damaged: nothing changes.
        assert!(fetch(&s, Path::new("C:/nowhere-at-all")).is_err());
        let mut bad = made::packed(all[0].file, &second);
        *bad.last_mut().unwrap() ^= 1;
        let from = server("newer", &[]);
        std::fs::write(from.join(all[0].pack.file), bad).unwrap();
        assert!(fetch(&s, &from).is_err());
        assert!(s.has().unwrap().made == "2027-01-01" && found("食べる") && left(&s) == 2);
        // It is there, but damaged on the way to the disk: the older one still does, also in the next Shorui.
        let mut bad = second.clone();
        bad[second.len() / 2] ^= 1;
        made::lay(s.dir(), &all[0], &bad);
        s.renew();
        assert!(found("食べる") && s.has().unwrap().made == "2027-01-01" && !s.damaged() && left(&s) == 4);
        // And now whole. Only then the older one goes.
        fetch(&s, &server("newer", &[(&all[0], &second)])).unwrap();
        assert!(found("日本語") && s.has().unwrap().made == "2027-02-02");
        assert_eq!(left(&s), 2);
        assert!(s.dir().join(all[0].file).exists());
        // Not there, but on the shelf by name: files of somebody else stay.
        std::fs::write(s.dir().join(all[1].file), "mine").unwrap();
        s.renew();
        assert!(found("日本語") && left(&s) == 3);
    }

    /// Damaged at random, past its checksum: an answer or a no, never a panic, and never much memory.
    #[test]
    fn a_damaged_pack_never_breaks_anything() {
        let good = made::pack(made::WORDS);
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |most: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % most as u64) as usize
        };
        let (mut opened, mut refused) = (0, 0);
        for n in 0..4_000 {
            let mut b = good.clone();
            for _ in 0..1 + next(3) {
                let at = if n % 2 == 0 { next(120.min(b.len())) } else { next(b.len()) };
                b[at] = [0, 1, 127, 128, 255, next(256) as u8][next(6)];
            }
            if n % 5 == 0 {
                b.truncate(next(b.len()));
            }
            match Pack::of(b) {
                Some(p) => {
                    opened += 1;
                    for t in ["食べた", "した", "日本語", "かえる"] {
                        refused += usize::from(find(&p, t).is_none());
                    }
                }
                None => refused += 1,
            }
        }
        assert!(opened > 200 && refused > 1_000, "{opened} {refused}");
        // The same with what is inside the blocks.
        for n in 0..good.len() {
            assert!(Pack::of(good[..n].to_vec()).is_none());
        }
    }

    #[test]
    fn a_block_has_a_limit() {
        // 8 MB of the same word in a few kilobytes.
        let many = vec![b'a'; 8 << 20];
        let mut b = made::pack(&made::WORDS[..1]);
        let p = Pack::of(b.clone()).unwrap();
        assert_eq!(look(&p, "食べる").1, ["食べる"]);
        let packed = miniz_oxide::deflate::compress_to_vec(&many, 9);
        // In place of the words, which come last: their end is the last number before the blocks.
        let word_block = made::pack(&made::WORDS[..1]).len() - p_words(&b);
        let end = word_block - p_entries(&b) - 4;
        b.truncate(word_block);
        b[end..end + 4].copy_from_slice(&(packed.len() as u32).to_le_bytes());
        b.extend(packed);
        assert!(find(&Pack::of(b).unwrap(), "食べる").is_none());
        // And one larger than any real one.
        assert!(Pack::of(vec![0; pack::MOST as usize + 1]).is_none());
    }

    /// How long the packed words and entries of a pack with one block of each are.
    fn p_words(b: &[u8]) -> usize {
        let (_, words) = Pack::of(b.to_vec()).unwrap().lengths();
        words
    }
    fn p_entries(b: &[u8]) -> usize {
        Pack::of(b.to_vec()).unwrap().lengths().0
    }

    /// Not a test by itself: with the real pack, in the folder SHORUI_PACKS. Says how long it takes.
    #[test]
    #[ignore = "needs the pack"]
    fn the_real_one() {
        let dir = PathBuf::from(std::env::var("SHORUI_PACKS").unwrap());
        let s = Shelf::new(crate::testing::folder().join("dictionary-real"), neural::DICTIONARIES);
        fetch(&s, &dir).unwrap();
        let from = Instant::now();
        s.look("本").unwrap();
        println!("first look {:?}, in memory {} KB", from.elapsed(), s.open().unwrap().size() >> 10);
        let mut slowest = (std::time::Duration::ZERO, "");
        let mut wrong = Vec::new();
        for (text, first) in [
            ("食べた", "食べる"), ("していました", "する"), ("高くない", "高い"), ("読めば", "読む"), ("日本語を勉強しています", "日本語"), ("勉強しています", "勉強"), ("書類", "書類"), ("コーヒー", "コーヒー"), ("猫", "猫"), ("東京", "東京"),
            ("食べさせられていました", "食べる"), ("行ってしまった", "行く"), ("来なかった", "来る"), ("分かりません", "分かる"), ("ありがとうございます", "有り難うございます"), ("くださいませんか", "下さる"), ("美しかった", "美しい"), ("静かな", "静か"), ("こんにちは", "今日は"),
            ("いる", "居る"), ("という", "と言う"), ("こと", "事"), ("ところ", "所"), ("ない", "無い"), ("見つけた", "見つける"), ("持って", "持つ"), ("言った", "言う"), ("思います", "思う"), ("新しく", "新しい"), ("かん", ""), ("し", ""), ("こう", ""), ("人々", "人々"), ("Ｔシャツ", "Ｔシャツ"), ("ﾃﾚﾋﾞ", "テレビ"),
        ] {
            let from = Instant::now();
            let f = s.look(text).unwrap();
            let took = from.elapsed();
            slowest = slowest.max((took, text));
            let all: Vec<_> = f.entries.iter().map(|e| format!("{} [{}]{}", e.heading(), e.reading(), if e.bent { "*" } else { "" })).collect();
            println!("{text}: {} -> {all:?} {:?}", f.word, took);
            let m = &f.entries[0].meanings[0];
            println!("      {} | {} | {}", m.kinds(), m.notes, m.text);
            if !first.is_empty() && !f.entries.iter().take(3).any(|e| e.words.iter().chain(&e.readings).any(|w| w == first)) {
                wrong.push(text);
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
        println!("slowest {slowest:?}");
        assert!(s.remove() && left(&s) == 0);
    }
}
