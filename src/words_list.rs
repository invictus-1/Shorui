//! Finds every text that goes through `words`, in Rust, the page and Kotlin, and holds the translations against
//! them. For translators, `lang/list.json` has every text with its place, hint and number forms, how much
//! room there is, and what its places `{…}` stand for. After a text was added or changed:
//! `cargo test --release words_list::write_the_list -- --ignored`, then fill in the empty ones.

use crate::words::Lang;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, path::Path};

/// Where a key is used, and whether it's a counted one.
#[derive(Default)]
struct Use {
    counted: bool,
    at: Vec<String>,
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The files of these kinds under a folder, without what others made.
fn files(dir: &str, kinds: &[&str], into: &mut Vec<String>) {
    let Ok(all) = std::fs::read_dir(root().join(dir)) else { return };
    let mut names: Vec<_> = all.flatten().map(|e| (e.path().is_dir(), e.file_name().into_string().unwrap())).collect();
    names.sort();
    for (folder, name) in names {
        let path = format!("{dir}/{name}");
        if folder && !["node_modules", "dist", "target", "vendor"].contains(&name.as_str()) {
            files(&path, kinds, into);
        } else if !folder && kinds.iter().any(|k| name.ends_with(k)) {
            into.push(path);
        }
    }
}

/// A quoted text at the start of `s`, and where it ends.
fn quoted(s: &str) -> Option<(String, usize)> {
    let quote = s.chars().next().filter(|c| "\"'`".contains(*c))?;
    let mut out = String::new();
    let mut signs = s.char_indices().skip(1).peekable();
    while let Some((at, c)) = signs.next() {
        match c {
            _ if c == quote => return Some((out, at + 1)),
            '\\' => match signs.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                // Rust: the line goes on after the spaces of the next one.
                '\r' | '\n' => while signs.next_if(|(_, c)| c.is_whitespace()).is_some() {},
                'u' => {
                    let code: String = std::iter::from_fn(|| signs.next_if(|(_, c)| c.is_ascii_hexdigit() || "{}".contains(*c))).map(|(_, c)| c).filter(|c| !"{}".contains(*c)).collect();
                    out.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
                }
                other => out.push(other),
            },
            _ => out.push(c),
        }
    }
    None
}

/// The texts in calls of these names: `name("text"`. A call with anything else than one text in quotes isn't
/// looked at: what it's given has to be marked where it stands.
fn calls(code: &str, names: &[(&str, bool)], mut found: impl FnMut(String, bool, usize)) {
    for (name, counted) in names {
        let call = format!("{name}(");
        for (at, _) in code.match_indices(&call) {
            let before = code[..at].chars().next_back();
            let line = &code[code[..at].rfind('\n').map_or(0, |n| n + 1)..at];
            // Another function that only ends like it, or one of its own name on something else.
            if before.is_some_and(|c| c.is_alphanumeric() || "_.$".contains(c)) || line.trim_start().starts_with("//") || line.trim_end().ends_with("fn") {
                continue;
            }
            let rest = &code[at + call.len()..];
            if let Some((text, _)) = quoted(rest.trim_start()).filter(|(t, _)| !(rest.trim_start().starts_with('`') && t.contains("${"))) {
                found(text, *counted, at);
            }
        }
    }
}

fn used() -> BTreeMap<String, Use> {
    let mut all: BTreeMap<String, Use> = BTreeMap::new();
    let mut sources = Vec::new();
    for dir in ["src", "installer/src", "android/core/src"] {
        files(dir, &[".rs"], &mut sources);
    }
    files("ui", &[".js"], &mut sources);
    files("android/web", &[".js"], &mut sources);
    files("android/app/src/main", &[".kt", ".java"], &mut sources);
    for path in sources.iter().filter(|p| !p.ends_with("/words.rs") && !p.ends_with("/words_list.rs")) {
        let whole = std::fs::read_to_string(root().join(path)).unwrap();
        let rust = path.ends_with(".rs");
        // The tests of a file stand at its end, with made-up texts.
        let code = if rust { whole.split("#[cfg(test)]\nmod tests").next().unwrap().split("#[cfg(test)]\r\nmod tests").next().unwrap() } else { &whole };
        let names: &[_] = if rust { &[("tr", false), ("fill", false), ("key", false), ("count", true)] } else { &[("t", false), ("tn", true)] };
        calls(code, names, |text, counted, at| {
            let u = all.entry(text).or_default();
            u.counted |= counted;
            u.at.push(format!("{path}:{}", code[..at].matches('\n').count() + 1));
        });
    }
    // The list of what can go wrong is shared by all apps in its form, so it doesn't know `words`.
    let path = "problems/src/problem_list.rs";
    let whole = std::fs::read_to_string(root().join(path)).unwrap();
    let from = whole.find("problems! {").unwrap();
    let to = from + whole[from..].find("\n}").unwrap();
    let mut at = from;
    while let Some(next) = whole[at..to].find('"') {
        let (text, len) = quoted(&whole[at + next..to]).unwrap();
        all.entry(text).or_default().at.push(format!("{path}:{}", whole[..at + next].matches('\n').count() + 1));
        at += next + len;
    }
    all
}

fn file(name: &str) -> String {
    std::fs::read_to_string(root().join(format!("lang/{name}.json"))).unwrap()
}

fn table(name: &str) -> Map<String, Value> {
    serde_json::from_str(&file(name)).unwrap_or_else(|e| panic!("lang/{name}.json: {e}"))
}

/// `{n}` and the like, in order.
fn places(text: &str) -> Vec<&str> {
    let mut all: Vec<_> = text.split('{').skip(1).filter_map(|p| p.split_once('}')).map(|p| p.0).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// What is wrong in one language's file.
fn faults(name: &str, l: Lang, table: &Map<String, Value>, used: &BTreeMap<String, Use>) -> Vec<String> {
    let mut wrong = Vec::new();
    for (key, value) in table {
        let mut say = |what: &str| wrong.push(format!("{name}: {key:?} {what}"));
        let Some(u) = used.get(key) else {
            say("isn't used anywhere");
            continue;
        };
        let forms: Vec<&str> = match value {
            Value::String(s) if !u.counted => vec![s],
            Value::Array(a) if u.counted && a.len() == l.forms() => a.iter().filter_map(Value::as_str).collect(),
            _ if u.counted => {
                say(&format!("needs an array of {} forms", l.forms()));
                continue;
            }
            _ => {
                say("needs one text");
                continue;
            }
        };
        if forms.is_empty() || forms.iter().any(|f| f.trim().is_empty()) {
            say("is empty");
        }
        for f in forms {
            let (want, mut has) = (places(key), places(f));
            // "One page" may leave out the number.
            if u.counted && !has.contains(&"n") {
                has.push("n");
                has.sort_unstable();
            }
            if want != has {
                say(&format!("has other places in {f:?}"));
            }
            if f.contains("||") {
                say("still has the hint");
            }
        }
    }
    wrong
}

/// The keys in the order of the file, as a table forgets it.
fn sorted(file: &str) -> bool {
    let keys: Vec<_> = file.lines().filter_map(|l| quoted(l.strip_prefix("  ")?)).map(|k| k.0).collect();
    keys.is_sorted_by(|a, b| a < b)
}

#[test]
fn translations_fit_what_is_used() {
    let used = used();
    assert!(used.len() > 100, "only {} texts found", used.len());
    let mut wrong: Vec<String> = Lang::ALL.iter().flat_map(|l| faults(l.tag(), *l, &table(l.tag()), &used)).collect();
    wrong.extend(Lang::ALL.iter().filter(|l| !sorted(&file(l.tag()))).map(|l| format!("{}: not sorted by key, or one is there twice", l.tag())));
    let english = table("en");
    wrong.extend(used.iter().filter(|(k, u)| u.counted && !english.contains_key(*k)).map(|(k, u)| format!("en: {k:?} is counted in {} and has no forms", u.at[0])));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
#[ignore = "until the translations are there"]
fn nothing_is_left_in_english() {
    let used = used();
    let left: Vec<_> = Lang::ALL
        .iter()
        .filter(|l| **l != Lang::En)
        .flat_map(|l| {
            let table = table(l.tag());
            used.iter().filter(|(k, _)| !table.contains_key(*k)).map(|(k, u)| format!("{}: {k:?} ({})", l.tag(), u.at[0])).collect::<Vec<_>>()
        })
        .collect();
    assert!(left.is_empty(), "{} left\n{}", left.len(), left.join("\n"));
}

/// One text in the list for translators: where it is and the hint and number forms it has. What was written
/// by hand stays: how much `room` there is, and what stands in each of the `places`.
fn entry(key: &str, u: &Use, english: &Map<String, Value>, before: Option<&Value>) -> Value {
    let mut v = json!({ "at": u.at });
    if let Some((_, hint)) = key.split_once("||") {
        v["hint"] = hint.into();
    }
    if u.counted {
        v["forms"] = english.get(key).cloned().unwrap_or_default();
    }
    if let Some(room) = before.and_then(|b| b.get("room")) {
        v["room"] = room.clone();
    }
    for p in places(key) {
        v["places"][p] = before.map_or("", |b| b["places"][p].as_str().unwrap_or("")).into();
    }
    v
}

/// Not a test: writes `lang/list.json` again.
#[test]
#[ignore = "writes the list, see the top of the file"]
fn write_the_list() {
    let (english, before) = (table("en"), table("list"));
    let all: Map<String, Value> = used().iter().map(|(k, u)| (k.clone(), entry(k, u, &english, before.get(k)))).collect();
    std::fs::write(root().join("lang/list.json"), serde_json::to_string_pretty(&all).unwrap() + "\n").unwrap();
}

/// Lines may have moved meanwhile, so only the files are compared.
#[test]
fn the_list_is_whole() {
    let (used, english, list) = (used(), table("en"), table("list"));
    let files = |v: &Value| v["at"].as_array().into_iter().flatten().filter_map(|a| Some(a.as_str()?.rsplit_once(':')?.0.to_string())).collect::<Vec<_>>();
    let mut wrong: Vec<String> = list.keys().filter(|k| !used.contains_key(*k)).map(|k| format!("{k:?} isn't used anywhere")).collect();
    wrong.extend(english.keys().filter(|k| !used.get(*k).is_some_and(|u| u.counted)).map(|k| format!("en: {k:?} isn't counted anywhere")));
    for (k, u) in &used {
        let Some(has) = list.get(k) else {
            wrong.push(format!("{k:?} is missing ({})", u.at[0]));
            continue;
        };
        let want = entry(k, u, &english, Some(has));
        if files(&want) != files(has) || ["hint", "forms", "places"].iter().any(|p| want.get(p) != has.get(p)) {
            wrong.push(format!("{k:?} has changed"));
        }
        if places(k).iter().any(|p| want["places"][p] == "") {
            wrong.push(format!("{k:?} doesn't say what its places stand for"));
        }
    }
    assert!(wrong.is_empty(), "lang/list.json, see the top of src/words_list.rs\n{}", wrong.join("\n"));
}

#[test]
fn faults_are_seen() {
    let used: BTreeMap<String, Use> = [("Save {file}", false), ("{n} pages", true), ("Open", false)].map(|(k, counted)| (k.to_string(), Use { counted, at: Vec::new() })).into();
    let count = |l, v: Value| faults("x", l, v.as_object().unwrap(), &used).len();
    assert_eq!(count(Lang::De, json!({ "Open": "Öffnen", "Save {file}": "{file} speichern", "{n} pages": ["Eine Seite", "{n} Seiten"] })), 0);
    assert_eq!(count(Lang::De, json!({ "Open": "", "Save {file}": "{name} speichern", "{n} pages": ["{n} Seiten"], "Gone": "Weg" })), 4);
    assert_eq!(count(Lang::Ru, json!({ "{n} pages": ["{n} a", "{n} b", "{n} c"] })) + count(Lang::Ja, json!({ "{n} pages": ["{n} a"] })), 0);
}

#[test]
fn calls_are_found() {
    let mut got = Vec::new();
    let code = "tr(\"One\") ctx.tr(\"No\") str(\"No\") fill(\n  \"Two \\\"{a}\\\" \\\n   goes on\", x) tr(name) // later\n// tr(\"No\")\nfn tr(\"No\")";
    calls(code, &[("tr", false), ("fill", false)], |t, _, _| got.push(t));
    assert_eq!(got, ["One", "Two \"{a}\" goes on"]);
    got.clear();
    calls("${t('It\\'s')} at('no') t(`a ${b}`) t(`c`)", &[("t", false)], |t, _, _| got.push(t));
    assert_eq!(got, ["It's", "c"]);
}
