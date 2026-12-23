//! Plain text and CSV, where everything has to be worked out from the letters themselves.

use crate::words::tr;
use std::collections::HashSet;

use super::parts::{self, LARGE, MOST_CELLS, MOST_COLUMNS, Mark, Piece, build, chapter, wide};
use crate::{books::book::Meta, convert::doc::*};

/// How many columns a line takes.
fn width(l: &str) -> usize {
    l.chars().map(|c| if wide(c) { 2 } else { 1 }).sum()
}

pub fn text(s: &str) -> Doc {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let mut doc = Doc::default();
    let aozora = crate::books::text::aozora(&s);
    // A form feed is a new page.
    let mut lines: Vec<&str> = s.split('\n').map(|l| l.trim_end_matches([' ', '\t', '\u{3000}', '\x1a'])).collect();
    if aozora {
        head(&mut lines, &mut doc.meta);
        doc.vertical = true;
    }
    let mut pieces: Vec<Piece> = Vec::new();
    if let (true, false) = (aozora, doc.meta.title.is_empty()) {
        pieces.push(Block::Heading(1, line(&doc.meta.title, Style::default())).into());
        if !doc.meta.author.is_empty() {
            pieces.push(para(line(&doc.meta.author, Style::default())));
        }
    }
    let usual = usual(&lines);
    match wrapped(&lines).filter(|_| !aozora) {
        Some(w) => joined(&lines, w, usual.max(1), &mut pieces),
        None => single(&lines, aozora, usual, &mut pieces),
    }
    doc.blocks = build(pieces, false);
    doc
}

fn line(t: &str, s: Style) -> Vec<Inline> {
    if t.is_empty() { Vec::new() } else { vec![Inline::Text(t.into(), s)] }
}

fn para(t: Vec<Inline>) -> Piece {
    Block::Para(t, Align::Start).into()
}

/// How many empty lines there are between two paragraphs. More than that are a pause.
fn usual(lines: &[&str]) -> usize {
    let mut runs = [0; 10];
    let mut blank = 0;
    for l in lines.iter().skip_while(|l| l.trim().is_empty()) {
        if l.trim().is_empty() {
            blank += 1;
        } else {
            runs[std::mem::take(&mut blank).min(9)] += 1;
        }
    }
    let most = (1..10).rev().max_by_key(|n| runs[*n]).unwrap_or(1);
    // The first line of all was counted, too.
    if runs[1..].iter().sum::<usize>() * 2 >= runs[0] { most } else { 0 }
}

/// The width a text was broken at by hand, if it was.
fn wrapped(lines: &[&str]) -> Option<usize> {
    let mut all: Vec<usize> = lines.iter().map(|l| width(l)).filter(|w| *w > 0).collect();
    if all.len() < 6 {
        return None;
    }
    all.sort_unstable();
    let top = all[all.len() * 95 / 100];
    if !(50..=110).contains(&top) || all[all.len() - 1] > top * 3 / 2 {
        return None;
    }
    // Lines that others follow without a gap are nearly full. Last lines are as long as they like.
    let (mut inner, mut full) = (0, 0);
    for w in lines.windows(2) {
        if !w[0].trim().is_empty() && !w[1].trim().is_empty() && !w[1].starts_with([' ', '\t', '\u{3000}']) && bullet(w[1]).is_none() && !numbered(w[1]) {
            inner += 1;
            let next = w[1].split(|c: char| c.is_whitespace()).next().map_or(0, |n| width(n).min(14));
            full += (width(w[0]) + next + 6 >= top) as usize;
        }
    }
    (inner > 3 && full * 10 >= inner * 7).then_some(top)
}

/// Text that is drawn, not written: columns, boxes.
fn drawn(p: &[&str]) -> bool {
    let columns = |l: &&&str| {
        let t = l.trim();
        t.contains("   ") && t.split("   ").filter(|p| !p.trim().is_empty()).count() > 1 || t.contains('\t') || t.chars().filter(|c| matches!(c, '|' | '─' | '│' | '┌' | '└' | '├' | '═' | '║')).count() > 1 || t.starts_with("+-")
    };
    p.len() > 1 && p.iter().filter(columns).count() * 3 >= p.len() * 2
}

fn bullet(l: &str) -> Option<&str> {
    let t = l.trim_start();
    ["- ", "* ", "• ", "◦ ", "▪ ", "‣ ", "+ ", "•\t", "-\t", "*\t"].iter().find_map(|b| t.strip_prefix(b)).map(str::trim_start).filter(|t| !t.is_empty() && !parts::rule(l.trim()))
}

fn numbered(l: &str) -> bool {
    let t = l.trim_start();
    let n = t.bytes().take_while(u8::is_ascii_digit).count();
    (1..=3).contains(&n) && (t[n..].starts_with(". ") || t[n..].starts_with(") "))
}

/// A heading: "Chapter 3", or a line that is underlined with signs.
fn under(l: Option<&&str>, of: &str) -> Option<u8> {
    let u = l?.trim();
    let first = u.chars().next().filter(|c| matches!(c, '=' | '-' | '~'))?;
    let near = u.chars().count().abs_diff(width(of.trim())) < 3 || u.chars().count() >= width(of.trim()) && first == '=';
    (u.len() > 2 && u.chars().all(|c| c == first) && near).then_some(if first == '=' { 1 } else { 2 })
}

fn joined(lines: &[&str], full: usize, usual: usize, out: &mut Vec<Piece>) {
    // Whether "exam-" and "ple" are one word is decided by whether the text has it elsewhere.
    let words: HashSet<&str> = lines.iter().flat_map(|l| l.split(|c: char| !c.is_alphanumeric() && c != '-')).collect();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].contains('\x0c') {
            out.push(Block::PageBreak.into());
        }
        if lines[i].trim().is_empty() {
            let run = lines[i..].iter().take_while(|l| l.trim().is_empty() && !l.contains('\x0c')).count().max(1);
            if run > usual {
                out.push(para(Vec::new()));
            }
            i += run;
            continue;
        }
        let from = i;
        while i < lines.len() && !lines[i].trim().is_empty() {
            i += 1;
        }
        let p = &lines[from..i];
        if drawn(p) {
            out.push(Block::Code(p.join("\n")).into());
            continue;
        }
        let mut k = 0;
        while k < p.len() {
            let l = p[k].trim();
            if let Some(level) = under(p.get(k + 1), l).filter(|_| k == 0) {
                out.push(Block::Heading(level, line(l, Style::default())).into());
                k += 2;
                continue;
            }
            if let Some(deep) = chapter(l).filter(|_| k == 0 && p.len() < 4) {
                // Its name may stand below it.
                let mut t = line(l, Style::default());
                for l in &p[1..] {
                    t.push(Inline::Break);
                    t.extend(line(l.trim(), Style::default()));
                }
                out.push(Block::Heading(deep + 1, t).into());
                break;
            }
            let start = k;
            let ind = |l: &str| l.len() - l.trim_start().len();
            k += 1;
            let item = bullet(l).is_some() || numbered(l);
            // A paragraph goes on until a line that is set in, or a point of a list.
            while k < p.len() && bullet(p[k]).is_none() && !numbered(p[k]) && (item || ind(p[k]) <= ind(p[start]) || ind(p[k]) == ind(p[k - 1])) {
                k += 1;
            }
            let part = &p[start..k];
            // Verses and addresses stay in lines.
            let verse = part.len() > 1 && part.iter().all(|l| width(l.trim()) * 10 < full * 7) || part.len() > 2 && part[..part.len() - 1].iter().filter(|l| width(l.trim()) * 10 < full * 7).count() * 2 > part.len();
            let mut t = String::new();
            for l in part {
                let l = l.trim();
                if verse {
                    t += if t.is_empty() { "" } else { "\n" };
                } else if let (Some(a), Some(b)) = (t.chars().last(), l.chars().next()) {
                    let last = t.rsplit(|c: char| c.is_whitespace()).next().unwrap_or("");
                    if a == '-' && last.len() > 1 && !last.ends_with("--") {
                        let next = l.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
                        let whole = format!("{}{next}", last.trim_start_matches(|c: char| !c.is_alphanumeric()).trim_end_matches('-'));
                        if words.contains(whole.as_str()) && b.is_lowercase() {
                            t.pop();
                        }
                    } else if !(wide(a) && wide(b)) {
                        t.push(' ');
                    }
                }
                t += l;
            }
            match bullet(&t).map(String::from) {
                Some(b) if !verse => out.push(Piece { block: Some(Block::Para(stressed(&b), Align::Start)), mark: Mark::Dot, ..Default::default() }),
                _ => out.push(para(stressed(&t))),
            }
        }
    }
}

/// _Slanted_ letters, as typed texts have them, and lines that end.
fn stressed(s: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut rest = s;
    let put = |t: &str, st: Style, out: &mut Vec<Inline>| {
        for (i, l) in t.split('\n').enumerate() {
            if i > 0 {
                out.push(Inline::Break);
            }
            out.extend(line(l, st));
        }
    };
    let mut from = 0;
    while let Some(a) = rest[from..].find('_').map(|a| a + from) {
        let before = rest[..a].chars().next_back();
        let inner = &rest[a + 1..];
        let end = inner.find('_').filter(|e| *e > 0 && *e < 600 && !inner[..*e].starts_with(char::is_whitespace) && !inner[..*e].ends_with(char::is_whitespace));
        let end = end.filter(|e| !before.is_some_and(char::is_alphanumeric) && !inner[e + 1..].starts_with(|c: char| c.is_alphanumeric() || c == '_'));
        match end {
            Some(e) => {
                put(&rest[..a], Style::default(), &mut out);
                put(&inner[..e], Style { italic: true, ..Default::default() }, &mut out);
                rest = &inner[e + 1..];
                from = 0;
            }
            None => from = a + 1,
        }
    }
    put(rest, Style::default(), &mut out);
    out
}

/// Every line is a paragraph.
fn single(lines: &[&str], aozora: bool, usual: usize, out: &mut Vec<Piece>) {
    let (mut i, mut blank) = (0, true);
    while i < lines.len() {
        let l = lines[i];
        if l.contains('\x0c') {
            out.push(Block::PageBreak.into());
        }
        let t = l.trim();
        if t.is_empty() {
            let run = lines[i..].iter().take_while(|l| l.trim().is_empty() && !l.contains('\x0c')).count().max(1);
            if run > usual {
                out.push(para(Vec::new()));
            }
            blank = true;
            i += run;
            continue;
        }
        if aozora {
            marks(t, out);
            blank = false;
            i += 1;
            continue;
        }
        let run = lines[i..].iter().take_while(|l| !l.trim().is_empty()).count();
        if blank && run > 1 && drawn(&lines[i..i + run]) {
            out.push(Block::Code(lines[i..i + run].join("\n")).into());
            i += run;
            continue;
        }
        if let Some(level) = under(lines.get(i + 1), t).filter(|_| blank) {
            out.push(Block::Heading(level, line(t, Style::default())).into());
            i += 2;
            continue;
        }
        let points = |l: Option<&&str>| l.is_some_and(|l| bullet(l).is_some());
        let near = points(lines.get(i + 1)) || i > 0 && points(lines.get(i - 1));
        match (chapter(t).filter(|_| blank), bullet(l).filter(|_| near)) {
            (Some(deep), _) => out.push(Block::Heading(deep + 1, line(t, Style::default())).into()),
            (_, Some(b)) => {
                let level = (width(l) - width(l.trim_start())).div_ceil(2).min(9) as u8;
                out.push(Piece { block: Some(Block::Para(line(b, Style::default()), Align::Start)), mark: Mark::Dot, level, ..Default::default() });
            }
            _ => out.push(para(line(t, Style::default()))),
        }
        blank = false;
        i += 1;
    }
}

// ---- Aozora Bunko --------------------------------------------------------------------------------

/// Title and author come first, then an explanation of the marks between two rulers.
fn head(lines: &mut Vec<&str>, meta: &mut Meta) {
    let top: Vec<&str> = lines.iter().take_while(|l| !l.is_empty()).copied().collect();
    if (2..=6).contains(&top.len()) && top.iter().all(|l| l.chars().count() < 60) {
        let bare = |l: &str| {
            let mut p = Vec::new();
            marks(l, &mut p);
            p.iter().map(|p| if let Some(Block::Para(t, _) | Block::Heading(_, t)) = &p.block { plain(t) } else { String::new() }).collect::<String>()
        };
        meta.title = bare(top[0]);
        let author = crate::books::text::author(&top);
        meta.author = bare(top[author]);
        // Another title or a translator stays in the text.
        lines.remove(author);
        lines.remove(0);
    }
    let ruler = |l: &&str| l.len() > 20 && l.bytes().all(|b| b == b'-');
    if let Some(a) = lines.iter().take(60).position(ruler) {
        if let Some(b) = lines.iter().skip(a + 1).take(60).position(ruler) {
            lines.drain(a..a + b + 2);
        }
    }
}

fn kanji(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}' | '々' | '〆' | '〇' | 'ヶ' | '〓')
}

/// One line with marks: ｜漢字《かんじ》 is furigana, ［＃...］ says what the text looks like.
fn marks(l: &str, out: &mut Vec<Piece>) {
    let mut t: Vec<Inline> = Vec::new();
    // Text since the last furigana, and where its base starts if ｜ said so.
    let (mut run, mut from): (String, Option<usize>) = (String::new(), None);
    let (mut level, mut page) = (None, false);
    let mut it = l.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let rest = &l[i + c.len_utf8()..];
        match c {
            '［' if rest.starts_with('＃') => {
                let mut deep = 1;
                let end = rest.char_indices().find(|(_, c)| {
                    deep += (*c == '［') as i32 - (*c == '］') as i32;
                    deep == 0
                });
                let note = &rest[..end.map_or(rest.len(), |e| e.0)];
                while it.next_if(|n| n.0 < i + c.len_utf8() + note.len() + '］'.len_utf8()).is_some() {}
                // A letter that old encodings didn't have. Some say which one it is.
                if run.ends_with('※') {
                    run.pop();
                    let code = note.split_once("U+").and_then(|n| u32::from_str_radix(&n.1.chars().take_while(char::is_ascii_hexdigit).collect::<String>(), 16).ok());
                    run.push(code.and_then(char::from_u32).unwrap_or('〓'));
                }
                for (mark, n) in [("大見出し", 1), ("中見出し", 2), ("小見出し", 3)] {
                    if note.contains(mark) {
                        level = Some(n);
                    }
                }
                page |= note.contains("改ページ") || note.contains("改丁") || note.contains("改見開き");
                // Dots beside the words: ［＃「それ」に傍点］
                if let Some((what, kind)) = note.strip_prefix("＃「").and_then(|n| n.split_once('」')) {
                    if (kind.contains("傍点") || kind.contains("太字")) && !what.is_empty() && run.ends_with(what) {
                        run.truncate(run.len() - what.len());
                        t.extend(line(&run, Style::default()));
                        t.extend(line(what, Style { bold: true, ..Default::default() }));
                        run.clear();
                    }
                }
            }
            '｜' if rest.contains('《') => from = Some(run.len()),
            '《' if rest.contains('》') => {
                let ruby = &rest[..rest.find('》').unwrap_or(0)];
                while it.next_if(|n| n.0 <= i + c.len_utf8() + ruby.len()).is_some() {}
                let start = from.take().filter(|f| *f < run.len()).unwrap_or_else(|| run.char_indices().rev().find(|c| !kanji(c.1)).map_or(0, |c| c.0 + c.1.len_utf8()));
                let base = run.split_off(start);
                if base.is_empty() || ruby.is_empty() {
                    run += &format!("{base}《{ruby}》");
                    continue;
                }
                t.extend(line(&run, Style::default()));
                t.push(Inline::Ruby(line(&base, Style::default()), ruby.into()));
                run.clear();
            }
            c => run.push(c),
        }
    }
    t.extend(line(&run, Style::default()));
    if page {
        out.push(Block::PageBreak.into());
    }
    if plain(&t).trim().is_empty() {
        return;
    }
    out.push(match level.or(chapter(&plain(&t)).map(|c| c + 1)) {
        Some(n) => Block::Heading(n, t).into(),
        None => para(t),
    });
}

// ---- CSV ---------------------------------------------------------------------------------------

fn rows(s: &str, by: char, most: usize) -> Result<Vec<Vec<String>>, String> {
    let (mut out, mut row, mut cur): (Vec<Vec<String>>, Vec<String>, String) = Default::default();
    let (mut quoted, mut cells) = (false, 0);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if quoted {
            match c {
                '"' if it.next_if_eq(&'"').is_some() => cur.push('"'),
                '"' => quoted = false,
                '\r' if it.peek() == Some(&'\n') => {}
                c => cur.push(c),
            }
            continue;
        }
        match c {
            '"' if cur.trim().is_empty() => {
                cur.clear();
                quoted = true;
            }
            c if c == by => {
                row.push(std::mem::take(&mut cur));
                cells += 1;
            }
            '\r' if it.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                row.push(std::mem::take(&mut cur));
                cells += 1;
                out.push(std::mem::take(&mut row));
                if out.len() >= most {
                    return Ok(out);
                }
            }
            c => cur.push(c),
        }
        if cells > MOST_CELLS || row.len() > MOST_COLUMNS {
            return Err(tr(LARGE).into());
        }
    }
    if !cur.is_empty() || !row.is_empty() {
        row.push(cur);
        out.push(row);
    }
    Ok(out)
}

/// A number as tables have them: "1,234.50", "-3 €", "12 %".
pub fn number(s: &str) -> bool {
    let s = s.trim();
    let mut after = s.chars();
    let zero = after.next() == Some('0');
    let after = after.as_str();
    s.contains(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_digit() || ".,-+ %()€$£¥￥\u{a0}\u{202f}'−".contains(c)) && !after.contains('-') && (!zero || after.is_empty() || after.starts_with(['.', ',', ' ', '%']))
}

pub fn csv(s: &str) -> Result<Doc, String> {
    let mut s = s.trim_start_matches('\u{feff}');
    let mut by = None;
    // Excel's own first line.
    if let Some(r) = s.strip_prefix("sep=") {
        by = r.chars().next();
        s = r.split_once('\n').map_or("", |r| r.1);
    }
    let by = by.unwrap_or_else(|| {
        // The one that cuts the first rows into the most equal pieces.
        let score = |c: char| {
            let r = rows(s, c, 50).unwrap_or_default();
            let r: Vec<usize> = r.iter().map(Vec::len).filter(|n| *n > 0).collect();
            let usual = r.iter().copied().max_by_key(|n| (r.iter().filter(|m| *m == n).count(), *n)).unwrap_or(0);
            if usual < 2 { 0 } else { r.iter().filter(|n| **n == usual).count() * 1000 / r.len() * 10 + usual.min(9) }
        };
        let mut best = (0, ',');
        for c in [',', ';', '\t', '|'] {
            let n = score(c);
            if n > best.0 {
                best = (n, c);
            }
        }
        best.1
    });
    let mut all = rows(s, by, usize::MAX)?;
    all.retain(|r| r.iter().any(|c| !c.trim().is_empty()));
    let wide = all.iter().map(|r| r.iter().rposition(|c| !c.trim().is_empty()).map_or(0, |i| i + 1)).max().unwrap_or(0);
    if wide * all.len() > MOST_CELLS {
        return Err(tr(LARGE).into());
    }
    let mut doc = Doc::default();
    if wide == 0 {
        return Ok(doc);
    }
    let first = &all[0];
    let head = (all.len() > 1 && first.len() >= wide && first.iter().take(wide).all(|c| !number(c)) && first.iter().filter(|c| !c.trim().is_empty()).count() * 2 > wide) as usize;
    let rows = all
        .into_iter()
        .map(|mut r| {
            r.resize(wide, String::new());
            r.iter().map(|c| parts::cell(c.trim(), Style::default(), if number(c) { Align::End } else { Align::Start })).collect()
        })
        .collect();
    doc.blocks.push(Block::Table(Table { head, rows }));
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(d: &Doc) -> Vec<String> {
        d.blocks
            .iter()
            .map(|b| match b {
                Block::Para(t, _) => plain(t),
                Block::Heading(n, t) => format!("{n} {}", plain(t)),
                Block::List(_, v) => format!("list of {}", v.len()),
                Block::Code(c) => format!("code {}", c.lines().count()),
                b => format!("{b:?}"),
            })
            .filter(|s| !s.is_empty())
            .collect()
    }

    #[test]
    fn hard_lines() {
        let s = "CHAPTER I\nThe Start\n\nIt was a long and stormy night, and the old house on the hill was as\ndark as it had ever been, all of it. A _very_ small and thin exam-\nple of a ghost sat up in the attic in the night and was quietly wait-\ning. For an example.\n\n  Roses are red\n  Violets are blue\n\n- one thing that goes on for longer than a single line does, so that\n  it has two\n- two\n\nThe last paragraph of this made-up text has some more words in it, as\nit should, and then it is over.\n";
        let d = text(s);
        let a = all(&d);
        assert_eq!(a[0], "1 CHAPTER I The Start".replace("1", "2"));
        assert!(a[1].starts_with("It was a long and stormy night, and the old house on the hill was as dark as") && a[1].contains("small and thin example of") && a[1].contains("wait-ing"), "{a:?}");
        assert_eq!((a[2].as_str(), a[3].as_str(), a.len()), ("Roses are red Violets are blue", "list of 2", 5));
        // One line, one paragraph.
        let d = text("First line of a note.\nSecond.\n\nThird one that is a lot longer than the others are, and it goes on and on and on without ever being broken by anyone at all.\n");
        assert_eq!(all(&d).len(), 3);
        assert_eq!(all(&text("Name     Age\nAnna     12\nBert     9\n")), ["code 3"]);
        assert_eq!(all(&text("Title\n=====\n\na\n\n")), ["1 Title", "a"]);
    }

    #[test]
    fn aozora() {
        let d = text("坊っちゃん\n夏目漱石\n\n---------------------------\n《》：ルビ\n---------------------------\n［＃７字下げ］一［＃「一」は中見出し］\n　親譲《おやゆず》りの｜無鉄砲《むてっぽう》でそれ［＃「それ」に傍点］は※［＃「てへん＋劣」、U+6318、10-3］だ。\n［＃改ページ］\n終\n");
        assert_eq!((d.meta.title.as_str(), d.meta.author.as_str(), d.vertical), ("坊っちゃん", "夏目漱石", true));
        let Block::Heading(2, _) = &d.blocks[3] else { panic!("{:?}", d.blocks) };
        let Block::Para(t, _) = &d.blocks[4] else { panic!("{:?}", d.blocks) };
        assert_eq!((&t[0], plain(t).as_str()), (&Inline::Ruby(line("親譲", Style::default()), "おやゆず".into()), "親譲りの無鉄砲でそれは挘だ。"));
        assert_eq!(d.blocks[5], Block::PageBreak);
        for bad in ["《", "｜", "｜《》", "［＃", "［＃［", "》", "※［＃", "a《》", "｜《a》"] {
            marks(bad, &mut Vec::new());
        }
    }

    #[test]
    fn tables() {
        let d = csv("Name;Price\n\"A; \"\"b\"\"\";1,50\nC;\n\n").unwrap();
        let Block::Table(t) = &d.blocks[0] else { panic!() };
        assert_eq!((t.head, t.rows.len()), (1, 3));
        assert_eq!(t.rows[1], [parts::cell("A; \"b\"", Style::default(), Align::Start), parts::cell("1,50", Style::default(), Align::End)]);
        assert!(t.rows[2][1].blocks.is_empty());
        for (s, n) in [("a\tb\n1,2\t3\n", 2), ("sep=|\na|b,c|d", 3), ("a,b,c", 3), ("just text", 1), ("a,\"x\ny\"\r\nb,c", 2), ("a,\"never closed", 2)] {
            let d = csv(s).unwrap();
            let Block::Table(t) = &d.blocks[0] else { panic!() };
            assert_eq!(t.rows[0].len(), n, "{s}");
        }
        assert!(number("1,234.50") && number("-3") && number("12 %") && !number("007") && !number("2024-01-02") && !number("") && !number("a1") && number("0") && number("0.5") && !number("-"));
    }
}
