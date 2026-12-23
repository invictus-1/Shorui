//! What Shorui says, in the language of whoever reads it. The English text is the key; a missing translation
//! stays English. `lang/*.json` hold the rest, `src/words_list.rs` finds every key and checks them.
//!
//! In a key, `{n}` is a place to fill, and what follows `||` is a hint for translators that nobody sees.

// Shorui, its setup and the phone use the same file, each its own part of it.
#![allow(dead_code)]

use std::{
    collections::HashMap,
    fmt::Display,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering::Relaxed},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    De,
    Es,
    Ru,
    Zh,
    Ja,
    Ko,
    /// Made up, for tests of the room: every text 40 % longer.
    #[cfg(test)]
    Long,
}

impl Lang {
    /// As Settings lists them.
    pub const ALL: [Self; 7] = [Self::En, Self::De, Self::Es, Self::Ru, Self::Zh, Self::Ja, Self::Ko];

    pub fn tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::De => "de",
            Self::Es => "es",
            Self::Ru => "ru",
            Self::Zh => "zh",
            Self::Ja => "ja",
            Self::Ko => "ko",
            #[cfg(test)]
            Self::Long => "long",
        }
    }

    /// Its own name, the same in every language.
    pub fn name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::De => "Deutsch",
            Self::Es => "Español",
            Self::Ru => "Русский",
            Self::Zh => "中文",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
            #[cfg(test)]
            Self::Long => "Long",
        }
    }

    /// `de`, `de-AT` or `zh_Hans_CN`. None if Shorui doesn't speak it.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let first = tag.split(['-', '_', '.']).next().unwrap_or("");
        Self::ALL.into_iter().find(|l| l.tag().eq_ignore_ascii_case(first))
    }

    /// The language Windows itself is shown in.
    #[cfg(windows)]
    pub fn from_windows() -> Self {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            safe fn GetUserDefaultUILanguage() -> u16;
        }
        Self::from_id(GetUserDefaultUILanguage())
    }

    fn from_id(id: u16) -> Self {
        // The lower ten bits are the language, the others where it's spoken.
        match id & 0x3ff {
            0x07 => Self::De,
            0x0a => Self::Es,
            0x19 => Self::Ru,
            0x04 => Self::Zh,
            0x11 => Self::Ja,
            0x12 => Self::Ko,
            _ => Self::En,
        }
    }

    fn of(n: u8) -> Self {
        Self::ALL.into_iter().find(|l| *l as u8 == n).unwrap_or(Self::En)
    }

    /// The file with its texts, and of English the one with its two forms for counting.
    fn file(self) -> &'static str {
        match self {
            Self::En => include_str!("../lang/en.json"),
            Self::De => include_str!("../lang/de.json"),
            Self::Es => include_str!("../lang/es.json"),
            Self::Ru => include_str!("../lang/ru.json"),
            Self::Zh => include_str!("../lang/zh.json"),
            Self::Ja => include_str!("../lang/ja.json"),
            Self::Ko => include_str!("../lang/ko.json"),
            #[cfg(test)]
            Self::Long => "{}",
        }
    }

    /// How many forms a counted thing has, and which one belongs to `n`.
    pub fn forms(self) -> usize {
        match self {
            Self::Ru => 3,
            Self::Zh | Self::Ja | Self::Ko => 1,
            _ => 2,
        }
    }

    fn form(self, n: u64) -> usize {
        match self {
            Self::Ru if n % 10 == 1 && n % 100 != 11 => 0,
            Self::Ru if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) => 1,
            Self::Ru => 2,
            Self::Zh | Self::Ja | Self::Ko => 0,
            _ => (n != 1) as usize,
        }
    }
}

#[cfg(not(test))]
mod now {
    use super::{AtomicU8, Lang, Relaxed};

    static NOW: AtomicU8 = AtomicU8::new(0);

    pub fn set(l: Lang) {
        NOW.store(l as u8, Relaxed);
    }

    pub fn lang() -> Lang {
        Lang::of(NOW.load(Relaxed))
    }
}

/// Tests run side by side, so each has its own.
#[cfg(test)]
mod now {
    use super::Lang;
    use std::cell::Cell;

    thread_local!(static NOW: Cell<Lang> = const { Cell::new(Lang::En) });

    pub fn set(l: Lang) {
        NOW.set(l);
    }

    pub fn lang() -> Lang {
        NOW.get()
    }
}

pub use now::{lang, set};

/// What the phone speaks. Only Android's own side can know (`Native.words`).
static PHONE: AtomicU8 = AtomicU8::new(0);

pub fn phone_speaks(tag: &str) {
    PHONE.store(Lang::from_tag(tag).unwrap_or(Lang::En) as u8, Relaxed);
}

/// The language that was chosen, or else the one of the system.
pub fn speak(chosen: Option<Lang>) {
    #[cfg(windows)]
    let system = Lang::from_windows;
    #[cfg(not(windows))]
    let system = || Lang::of(PHONE.load(Relaxed));
    set(chosen.unwrap_or_else(system));
}

enum Said {
    One(&'static str),
    Counted(Vec<&'static str>),
}

type Table = HashMap<&'static str, Said>;

/// Each read once, when its language is first used, and then kept.
static TABLES: [OnceLock<Table>; Lang::ALL.len()] = [const { OnceLock::new() }; Lang::ALL.len()];

fn table(l: Lang) -> &'static Table {
    TABLES[l as usize].get_or_init(|| parse(l.file()))
}

fn parse(file: &str) -> Table {
    let keep = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let all: serde_json::Map<String, serde_json::Value> = serde_json::from_str(file).unwrap_or_default();
    let said = |v| match v {
        serde_json::Value::String(s) => Some(Said::One(keep(s))),
        serde_json::Value::Array(a) => {
            let forms: Vec<_> = a.into_iter().filter_map(|f| f.as_str().map(|f| keep(f.into()))).collect();
            (!forms.is_empty()).then_some(Said::Counted(forms))
        }
        _ => None,
    };
    all.into_iter().filter_map(|(k, v)| Some((keep(k), said(v)?))).collect()
}

/// What is shown of a key in English.
fn plain(key: &str) -> &str {
    key.split_once("||").map_or(key, |(text, _)| text)
}

/// Marks a text that is translated later, where it's shown. So the list of all of them has it.
pub const fn key(text: &'static str) -> &'static str {
    text
}

pub fn tr(key: &'static str) -> &'static str {
    tr_in(lang(), key)
}

fn tr_in(l: Lang, key: &'static str) -> &'static str {
    #[cfg(test)]
    if l == Lang::Long {
        return long(plain(key));
    }
    if l == Lang::En {
        return plain(key);
    }
    match table(l).get(key) {
        Some(Said::One(text)) => text,
        _ => plain(key),
    }
}

/// `fill("Couldn't save {file}", &[("file", &name)])`
pub fn fill(key: &'static str, with: &[(&str, &dyn Display)]) -> String {
    put(tr(key), with)
}

/// `count("{n} pages", 3, &[])`: `{n}` is the number, and the form fits it.
pub fn count(key: &'static str, n: usize, with: &[(&str, &dyn Display)]) -> String {
    let l = lang();
    let from = |l| match table(l).get(key) {
        Some(Said::Counted(forms)) => forms.get(l.form(n as u64)).or(forms.last()).copied(),
        Some(Said::One(text)) => Some(*text),
        None => None,
    };
    let english = || from(Lang::En).unwrap_or_else(|| plain(key));
    #[cfg(test)]
    let from = |l| if l == Lang::Long { Some(long(english())) } else { from(l) };
    let text = from(l).unwrap_or_else(english);
    // One given by hand comes first, a number with its own way to be written for example.
    let mut all = with.to_vec();
    all.push(("n", &n));
    put(text, &all)
}

/// Fills the places of a text. What is put in is never looked at again, a file may be called `{n}`.
fn put(text: &str, with: &[(&str, &dyn Display)]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let place = rest.find('}').and_then(|end| Some((end, with.iter().find(|w| w.0 == &rest[1..end])?)));
        match place {
            Some((end, w)) => {
                let _ = write!(out, "{}", w.1);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether this text was made from that key, in any language used since the start: for code that has to know
/// what it was told. What stands in the places doesn't matter.
pub fn is(said: &str, key: &'static str) -> bool {
    let used = |l: &Lang| *l == Lang::En || TABLES[*l as usize].get().is_some();
    Lang::ALL.into_iter().filter(used).any(|l| fits(said, tr_in(l, key)))
}

fn fits(said: &str, text: &str) -> bool {
    // The pieces between the places, in their order.
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('{')
        && let Some((_, after)) = after.split_once('}')
    {
        pieces.push(before);
        rest = after;
    }
    let Some((first, middle)) = pieces.split_first() else { return said == text };
    let Some(mut left) = said.strip_prefix(first).and_then(|s| s.strip_suffix(rest)) else { return false };
    middle.iter().all(|p| match left.split_once(p) {
        Some((_, after)) => {
            left = after;
            true
        }
        None => false,
    })
}

/// For the page and for Android's own windows: the language, its texts, and English's forms for counting, as JSON
/// that can stand in a page.
pub fn json(l: Lang) -> String {
    let table = if l == Lang::En { "{}" } else { l.file() };
    // `<` is only ever in a text there, where JSON may write it like this. So no text can end the script it's in.
    format!(r#"{{"lang":"{}","table":{},"en":{}}}"#, l.tag(), table.trim(), Lang::En.file().trim()).replace('<', "\\u003c")
}

/// A shortcut as the keys are called on that language's keyboard: Strg+S.
pub fn keys(shortcut: &str) -> String {
    let named = shortcut.replace("Ctrl", tr("Ctrl||key")).replace("Shift", tr("Shift||key")).replace("Enter", tr("Enter||key"));
    if named == "Del" { tr("Del||key").into() } else { named }
}

/// Whole sentences, one after the other. Those left empty don't count.
pub fn sentences(all: &[&str]) -> String {
    let all: Vec<_> = all.iter().copied().filter(|s| !s.is_empty()).collect();
    all.join(if matches!(lang(), Lang::Zh | Lang::Ja) { "" } else { " " })
}

const META: &str = "<meta charset=\"utf-8\">";

/// The page's own file with the language and its texts put in.
pub fn page(html: &str, l: Lang) -> String {
    let script = format!("{META}\n<script type=\"application/json\" id=\"words\">{}</script>", json(l));
    html.replacen("<html lang=\"en\"", &format!("<html lang=\"{}\"", l.tag()), 1).replacen(META, &script, 1)
}

/// Made up: 40 % longer, with the places as they are.
#[cfg(test)]
fn long(text: &'static str) -> &'static str {
    use std::sync::Mutex;
    static MADE: Mutex<Option<HashMap<&'static str, &'static str>>> = Mutex::new(None);
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    made.get_or_insert_default().entry(text).or_insert_with(|| {
        let more = (text.chars().count() * 2).div_ceil(5);
        // In words of a usual length, and before the last sign, so it still ends like a sentence.
        let tail: String = "xxxxxx ".chars().cycle().take(more).collect();
        let cut = text.trim_end_matches(['.', '?', ':', '!']).len();
        Box::leak(format!("{}{}{}", &text[..cut], tail.trim_end(), &text[cut..]).into_boxed_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_are_found() {
        for (tag, l) in [("de-AT", Some(Lang::De)), ("zh_Hans_CN", Some(Lang::Zh)), ("KO", Some(Lang::Ko)), ("en-GB", Some(Lang::En)), ("fr", None), ("", None), ("deu", None)] {
            assert_eq!(Lang::from_tag(tag), l, "{tag}");
        }
        for (id, l) in [(0x0409, Lang::En), (0x0c07, Lang::De), (0x080a, Lang::Es), (0x0419, Lang::Ru), (0x0804, Lang::Zh), (0x0411, Lang::Ja), (0x0412, Lang::Ko), (0x040c, Lang::En)] {
            assert_eq!(Lang::from_id(id), l);
        }
    }

    #[test]
    fn russian_counts_by_the_last_digits() {
        let forms: Vec<_> = [1, 21, 101, 2, 4, 22, 0, 5, 11, 12, 14, 111, 112].map(|n| Lang::Ru.form(n)).into();
        assert_eq!(forms, [0, 0, 0, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2]);
        assert_eq!([0, 1, 2].map(|n| Lang::De.form(n)), [1, 0, 1]);
        assert_eq!([0, 1, 2].map(|n| Lang::Ja.form(n)), [0, 0, 0]);
    }

    #[test]
    fn places_are_filled_once() {
        assert_eq!(put("{a} of {b}, {c}", &[("a", &"{b}"), ("b", &2)]), "{b} of 2, {c}");
        assert_eq!(put("100 { {}", &[]), "100 { {}");
        assert_eq!(fill("Open||button", &[]), "Open");
        assert_eq!(count("{n} made-up things", 3, &[]), "3 made-up things");
        assert_eq!(count("{n} made-up things", 3000, &[("n", &"3,000")]), "3,000 made-up things");
    }

    #[test]
    fn a_text_knows_its_key() {
        assert!(is("Couldn't write a {b}.txt. Full", "Couldn't write {file}. {why}"));
        assert!(!is("Couldn't read a.txt. Full", "Couldn't write {file}. {why}"));
        assert!(is("Open", "Open||button") && !is("Opened", "Open||button"));
        assert!(!is("ab", "ab{x}b"));
    }

    #[test]
    fn a_page_gets_its_words() {
        let html = page("<!doctype html>\n<html lang=\"en\" class=\"touch\">\n<head>\n<meta charset=\"utf-8\">\n</head>\n<body></body>", Lang::Ja);
        assert!(html.contains("<html lang=\"ja\" class=\"touch\">"), "{html}");
        let words = html.split_once("id=\"words\">").unwrap().1.split_once("</script>").unwrap().0;
        let v: serde_json::Value = serde_json::from_str(words).unwrap();
        assert!(v["lang"] == "ja" && v["table"].is_object() && v["en"].is_object());
        assert!(!words.contains('<'));
        for l in Lang::ALL {
            serde_json::from_str::<serde_json::Value>(&json(l)).unwrap();
        }
    }

    #[test]
    fn a_long_language_for_tests() {
        set(Lang::Long);
        let text = fill("Couldn't save {file}.", &[("file", &"a")]);
        assert!(text.starts_with("Couldn't save a") && text.ends_with("x.") && text.len() > 22, "{text}");
    }
}
