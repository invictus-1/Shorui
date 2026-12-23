//! Kindle books without copy protection: MOBI (KF7) and AZW3 (KF8), and files holding both.
//!
//! A Palm database of records. Record 0 describes the book, then come the packed text, the
//! indexes and the pictures. Everything is read into memory once and turned into pages.

use crate::words::tr;
use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap},
    io::Read,
    path::Path,
};

use super::{
    book::{self, Book, Chapter, DAMAGED, Kind, Meta, PROTECTED, Toc},
    text::Made,
    xml,
};

const MOST: u64 = 1 << 30;
const MOST_TEXT: usize = 128 << 20;
const NONE: u32 = u32::MAX;
/// Everything made from one file: fonts, pages, indexes. A small file can ask for the same piece
/// many times over.
const BUDGET: usize = 512 << 20;
const MOST_PAGES: usize = 20_000;
const MOST_MARKS: usize = 200_000;

fn u16_at(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_be_bytes(b.get(i..i.checked_add(2)?)?.try_into().ok()?) as usize)
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?))
}
fn part(b: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    b.get(at..at.checked_add(len)?)
}

struct Db {
    bytes: Vec<u8>,
    at: Vec<usize>,
    /// What is left of [`BUDGET`].
    left: Cell<usize>,
}

impl Db {
    fn spend(&self, n: usize) -> Option<()> {
        self.left.set(self.left.get().checked_sub(n)?);
        Some(())
    }

    fn rec(&self, i: usize) -> Option<&[u8]> {
        let end = self.at.get(i.checked_add(1)?).copied().unwrap_or(self.bytes.len());
        self.bytes.get(*self.at.get(i)?..end)
    }
}

pub fn open(path: &Path) -> Result<Book, String> {
    let mut f = super::files::open(path).map_err(|e| e.to_string())?;
    if f.metadata().map_err(|e| e.to_string())?.len() > MOST {
        return Err(tr("This file is too large to be a book.").into());
    }
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.starts_with(b"TPZ") || bytes.starts_with(b"\xeaDRMION") || bytes.starts_with(b"CONT") {
        return Err(tr(PROTECTED).into());
    }
    if bytes.get(60..68) != Some(b"BOOKMOBI") {
        return Err(tr(DAMAGED).into());
    }
    read(bytes)
}

fn read(bytes: Vec<u8>) -> Result<Book, String> {
    let n = u16_at(&bytes, 76).ok_or(tr(DAMAGED))?;
    let at: Vec<usize> = (0..n).map_while(|i| u32_at(&bytes, 78 + i * 8).map(|x| x as usize)).collect();
    // One after the other, or records could share their contents.
    if !at.is_sorted() {
        return Err(tr(DAMAGED).into());
    }
    let db = Db { bytes, at, left: Cell::new(BUDGET) };
    let mut head = Head::read(&db, 0).ok_or(tr(DAMAGED))?;
    let resources = head.u32(108) as usize;
    if head.version < 8 {
        // A newer edition of the same book may follow in the same file.
        let newer = head.exth_u32(121).filter(|b| *b != NONE).and_then(|b| Head::read(&db, b as usize));
        if let Some(h) = newer.filter(|h| h.version >= 8) {
            let cover = head.exth.remove(&201);
            head = h;
            if let Some(c) = cover {
                head.exth.entry(201).or_insert(c);
            }
        }
    }
    if u16_at(head.rec, 12) != Some(0) {
        return Err(tr(PROTECTED).into());
    }
    let raw = head.text(&db).ok_or(tr(DAMAGED))?;
    // Old Russian ones say that they are Western.
    head.old = book::old(&raw);
    let mut made = Made::default();
    for i in resources..db.at.len().min(resources.saturating_add(20_000)) {
        match db.rec(i).and_then(resource) {
            Some(f) => {
                db.spend(f.0.len() + 100).ok_or(tr(DAMAGED))?;
                made.files.insert(format!("img/{}", i - resources + 1), f);
            }
            // The pictures end where the next edition begins.
            None if db.rec(i).is_some_and(|r| r.starts_with(b"BOUNDARY")) => break,
            None => {}
        }
    }
    let toc = if head.version >= 8 { kf8(&db, &head, &raw, &mut made) } else { kf7(&db, &head, &raw, &mut made) };
    let toc = toc.ok_or(tr(DAMAGED))?;
    let clean = |b: &[u8]| xml::unescape(&head.decode(b)).trim().to_string();
    let say = |id: u32| head.exth.get(&id).map(|v| clean(&v[0])).unwrap_or_default();
    let title = match say(503) {
        t if !t.is_empty() => t,
        _ => part(head.rec, head.u32(84) as usize, head.u32(88) as usize).map(clean).unwrap_or_default(),
    };
    let authors: Vec<String> = head.exth.get(&100).map(|v| v.iter().take(4).map(|a| clean(a)).collect()).unwrap_or_default();
    let cover = head.exth_u32(201).map(|c| format!("img/{}", c.saturating_add(1))).or(Some("img/1".into())).filter(|c| made.files.contains_key(c));
    let spine = std::mem::take(&mut made.spine);
    Ok(Book {
        meta: Meta { title, author: authors.join(", "), language: say(524), ..Default::default() },
        kind: if say(122) == "true" { Kind::Fixed } else { Kind::Flow },
        spine,
        toc,
        rtl: say(527) == "rtl",
        vertical: false,
        cover,
        source: Box::new(made),
    })
}

struct Head<'a> {
    /// Where this edition's records start.
    start: usize,
    rec: &'a [u8],
    version: u32,
    utf8: bool,
    /// What it is in if it isn't UTF-8.
    old: &'static encoding_rs::Encoding,
    exth: HashMap<u32, Vec<Vec<u8>>>,
}

impl<'a> Head<'a> {
    fn read(db: &'a Db, start: usize) -> Option<Self> {
        let rec = db.rec(start)?;
        if rec.get(16..20)? != b"MOBI" {
            return None;
        }
        let mut exth: HashMap<u32, Vec<Vec<u8>>> = HashMap::new();
        let mut p = (u32_at(rec, 20)? as usize).saturating_add(16);
        if u32_at(rec, 128).unwrap_or(0) & 0x40 != 0 && part(rec, p, 4) == Some(b"EXTH") {
            let count = u32_at(rec, p + 8)?;
            p += 12;
            for _ in 0..count.min(5000) {
                let (Some(id), Some(len)) = (u32_at(rec, p), u32_at(rec, p + 4)) else { break };
                let Some(v) = rec.get(p + 8..p.saturating_add(len as usize)) else { break };
                exth.entry(id).or_default().push(v.to_vec());
                p += len as usize;
            }
        }
        Some(Self { start, rec, version: u32_at(rec, 36)?, utf8: u32_at(rec, 28)? == 65001, old: encoding_rs::WINDOWS_1252, exth })
    }

    fn u32(&self, at: usize) -> u32 {
        u32_at(self.rec, at).unwrap_or(NONE)
    }

    fn exth_u32(&self, id: u32) -> Option<u32> {
        u32_at(self.exth.get(&id)?.first()?, 0)
    }

    fn decode(&self, b: &[u8]) -> String {
        if self.utf8 {
            String::from_utf8_lossy(b).into_owned()
        } else {
            self.old.decode_without_bom_handling(b).0.into_owned()
        }
    }

    /// The whole text, unpacked.
    fn text(&self, db: &Db) -> Option<Vec<u8>> {
        let (how, count) = (u16_at(self.rec, 0)?, u16_at(self.rec, 8)?);
        // Older headers end before the flags.
        let flags = if u32_at(self.rec, 20)? >= 228 { u32_at(self.rec, 240).unwrap_or(0) } else { 0 };
        let mut huff = match how {
            17480 => Some(Huff::read(db, self.start + self.u32(112) as usize, self.u32(116) as usize)?),
            1 | 2 => None,
            _ => return None,
        };
        let mut out = Vec::new();
        for i in 1..=count {
            let mut r = db.rec(self.start + i)?;
            // Extra bytes at the end: some blocks that give their own length, then a split letter.
            for _ in 0..(flags >> 1).count_ones() {
                let mut n = 0usize;
                for b in &r[r.len().saturating_sub(4)..] {
                    if b & 0x80 != 0 {
                        n = 0;
                    }
                    n = n << 7 | (b & 0x7f) as usize;
                }
                r = &r[..r.len().saturating_sub(n)];
            }
            if flags & 1 != 0 {
                let n = r.last().map_or(0, |b| (b & 3) as usize + 1);
                r = &r[..r.len().saturating_sub(n)];
            }
            match &mut huff {
                Some(h) => h.unpack(r, &mut out, 0)?,
                None if how == 2 => palmdoc(r, &mut out),
                None => out.extend_from_slice(r),
            }
            if out.len() > MOST_TEXT {
                return None;
            }
        }
        Some(out)
    }
}

fn palmdoc(r: &[u8], out: &mut Vec<u8>) {
    let start = out.len();
    let mut i = 0;
    while i < r.len() {
        let b = r[i];
        i += 1;
        match b {
            1..=8 => {
                let end = (i + b as usize).min(r.len());
                out.extend_from_slice(&r[i..end]);
                i = end;
            }
            0 | 9..=0x7f => out.push(b),
            0x80..=0xbf => {
                let Some(next) = r.get(i) else { break };
                i += 1;
                let pair = (b as usize) << 8 | *next as usize;
                let (back, len) = ((pair & 0x3fff) >> 3, (pair & 7) + 3);
                if back == 0 || back > out.len() - start {
                    continue;
                }
                for _ in 0..len {
                    out.push(out[out.len() - back]);
                }
            }
            _ => out.extend([b' ', b ^ 0x80]),
        }
    }
}

/// "HUFF/CDIC": codes that stand for pieces of text, some of which are packed themselves.
struct Huff {
    by_byte: Vec<(bool, u32, u32)>,
    by_len: Vec<(u32, u32)>,
    pieces: Vec<(Vec<u8>, bool)>,
    /// Letters the pieces may still grow by.
    left: usize,
}

impl Huff {
    fn read(db: &Db, at: usize, count: usize) -> Option<Self> {
        let h = db.rec(at)?;
        if h.get(..4)? != b"HUFF" {
            return None;
        }
        let (a, b) = (u32_at(h, 8)? as usize, u32_at(h, 12)? as usize);
        let entry = |i: usize| u32_at(h, a.checked_add(i * 4)?).map(|x| (x & 0x80 != 0, x & 31, x >> 8));
        let by_byte = (0..256).map(entry).collect::<Option<Vec<_>>>()?;
        let mut by_len = vec![(0, 0)];
        for i in 0..32 {
            let p = b.checked_add(i * 8)?;
            by_len.push((u32_at(h, p)?, u32_at(h, p + 4)?));
        }
        let mut pieces = Vec::new();
        for i in 1..count.min(2000) {
            let r = db.rec(at + i)?;
            let (head, total, bits) = (u32_at(r, 4)? as usize, u32_at(r, 8)? as usize, u32_at(r, 12)?);
            let n = (1usize << bits.min(20)).min(total.saturating_sub(pieces.len()));
            let body = r.get(head..)?;
            for k in 0..n {
                let o = u16_at(body, k * 2)?;
                let x = u16_at(body, o)?;
                let piece = part(body, o + 2, x & 0x7fff)?;
                db.spend(piece.len() + 40)?;
                pieces.push((piece.to_vec(), x & 0x8000 != 0));
            }
        }
        Some(Self { by_byte, by_len, pieces, left: MOST_TEXT })
    }

    fn unpack(&mut self, data: &[u8], out: &mut Vec<u8>, depth: u8) -> Option<()> {
        if depth > 20 {
            return None;
        }
        let total = data.len() * 8;
        let mut i = 0;
        while i < total {
            if out.len() > MOST_TEXT {
                return None;
            }
            let mut window = 0u64;
            for k in 0..5 {
                window = window << 8 | *data.get(i / 8 + k).unwrap_or(&0) as u64;
            }
            let bits = (window >> (8 - i % 8)) as u32;
            let (found, mut len, mut value) = self.by_byte[(bits >> 24) as usize];
            if !found {
                len = len.max(1);
                while len < 32 && bits >> (32 - len) < self.by_len[len as usize].0 {
                    len += 1;
                }
                value = self.by_len[len as usize].1;
            }
            if len == 0 {
                return None;
            }
            i += len as usize;
            if i > total {
                break;
            }
            let code = value.checked_sub(bits >> (32 - len))? as usize;
            let (piece, ready) = self.pieces.get(code)?;
            if *ready {
                out.extend_from_slice(piece);
            } else {
                let (packed, mut full) = (piece.clone(), Vec::new());
                self.unpack(&packed, &mut full, depth + 1)?;
                out.extend_from_slice(&full);
                self.left = self.left.checked_sub(full.len())?;
                self.pieces[code] = (full, true);
            }
        }
        Some(())
    }
}

/// A picture or font.
fn resource(r: &[u8]) -> Option<(Vec<u8>, &'static str)> {
    let mime = match r {
        [0xff, 0xd8, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'B', b'M', ..] if r.len() > 60 => "image/bmp",
        _ if r.starts_with(b"RIFF") && r.get(8..12) == Some(b"WEBP") => "image/webp",
        _ if r.starts_with(b"FONT") => {
            let (size, flags, at) = (u32_at(r, 4)? as usize, u32_at(r, 8)?, u32_at(r, 12)? as usize);
            let (key_len, key_at) = (u32_at(r, 16)? as usize, u32_at(r, 20)? as usize);
            let mut data = r.get(at..)?.to_vec();
            if flags & 2 != 0 && key_len > 0 {
                let key = part(r, key_at, key_len)?;
                let most = if key_len == 16 { 1024 } else { 1040 };
                data.iter_mut().take(most).enumerate().for_each(|(i, b)| *b ^= key[i % key_len]);
            }
            if flags & 1 != 0 {
                data = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&data, size.min(64 << 20)).ok()?;
            }
            return Some((data, "font/ttf"));
        }
        _ => return None,
    };
    Some((r.to_vec(), mime))
}

// ---- indexes --------------------------------------------------------------------------------

struct Row {
    name: String,
    tags: HashMap<u8, Vec<u32>>,
}

impl Row {
    fn get(&self, tag: u8, i: usize) -> Option<u32> {
        self.tags.get(&tag)?.get(i).copied()
    }
}

/// A number of up to four 7-bit pieces, the last one marked.
fn number(r: &[u8], at: &mut usize) -> Option<u32> {
    let mut v = 0;
    for _ in 0..4 {
        let b = *r.get(*at)?;
        *at += 1;
        v = v << 7 | (b & 0x7f) as u32;
        if b & 0x80 != 0 {
            break;
        }
    }
    Some(v)
}

type Index = (Vec<Row>, HashMap<u32, String>);

fn index(db: &Db, head: &Head, which: u32) -> Option<Index> {
    if which == NONE {
        return None;
    }
    let at = head.start.checked_add(which as usize)?;
    let main = db.rec(at)?;
    if !main.starts_with(b"INDX") {
        return None;
    }
    let (records, labels) = (u32_at(main, 24)? as usize, u32_at(main, 52)? as usize);
    let tagx = main.get(u32_at(main, 4)? as usize..)?;
    if !tagx.starts_with(b"TAGX") {
        return None;
    }
    let (len, control) = (u32_at(tagx, 4)? as usize, u32_at(tagx, 8)? as usize);
    let table = tagx.get(12..len)?.chunks_exact(4).take(256);
    let mut names = HashMap::new();
    for i in 0..labels.min(1000) {
        let Some(r) = at.checked_add(1 + records + i).and_then(|i| db.rec(i)) else { break };
        let mut p = 0;
        while p < r.len() {
            let start = p;
            let Some(n) = number(r, &mut p) else { break };
            let Some(s) = part(r, p, n as usize) else { break };
            db.spend(n as usize + 80)?;
            names.insert((i * 0x10000 + start) as u32, head.decode(s));
            p += n as usize;
        }
    }
    let mut rows = Vec::new();
    for i in 0..records.min(20_000) {
        let r = db.rec(at + 1 + i)?;
        let (idxt, count) = (u32_at(r, 20)? as usize, u32_at(r, 24)? as usize);
        for j in 0..count.min(0x10000) {
            let Some(o) = u16_at(r, idxt + 4 + 2 * j) else { break };
            let n = *r.get(o)? as usize;
            let name = String::from_utf8_lossy(part(r, o + 1, n)?).into_owned();
            let start = o + 1 + n;
            let (mut byte, mut p) = (0, start.checked_add(control)?);
            let mut plan = Vec::new();
            for t in table.clone() {
                let (tag, each, mask) = (t[0], t[1] as u32, t[2]);
                if t[3] & 1 != 0 {
                    byte += 1;
                    continue;
                }
                let v = *r.get(start + byte)? & mask;
                if v == 0 {
                    continue;
                }
                if v == mask && mask.count_ones() > 1 {
                    plan.push((tag, None, number(r, &mut p)? as usize));
                } else {
                    plan.push((tag, Some((v >> mask.trailing_zeros()) as u32 * each), 0));
                }
            }
            db.spend(n + 150)?;
            let mut tags = HashMap::new();
            for (tag, count, bytes) in plan {
                let (mut values, from) = (Vec::new(), p);
                match count {
                    Some(c) => {
                        for _ in 0..c {
                            values.push(number(r, &mut p)?);
                        }
                    }
                    None => {
                        while p - from < bytes {
                            values.push(number(r, &mut p)?);
                        }
                    }
                }
                db.spend(values.len() * 4 + 50)?;
                tags.insert(tag, values);
            }
            rows.push(Row { name, tags });
        }
        if rows.len() > 500_000 {
            return None;
        }
    }
    Some((rows, names))
}

/// The contents in reading order: label, depth and row. The file has them level by level.
fn contents((rows, names): &Index) -> Vec<(String, u8, &Row)> {
    let parent = |i: usize| rows[i].get(21, 0).map(|p| p as usize).filter(|p| *p < i);
    let mut kids: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..rows.len() {
        if let Some(p) = parent(i) {
            kids.entry(p).or_default().push(i);
        }
    }
    let mut out = Vec::new();
    let mut todo: Vec<(usize, u8)> = (0..rows.len()).rev().filter(|i| parent(*i).is_none()).map(|i| (i, 0)).collect();
    while let Some((i, depth)) = todo.pop() {
        let label = rows[i].get(3, 0).and_then(|l| names.get(&l)).map(|l| xml::unescape(l).trim().chars().take(300).collect::<String>());
        if let Some(label) = label.filter(|l| !l.is_empty()) {
            out.push((label, depth, &rows[i]));
        }
        if let Some(k) = kids.get(&i) {
            todo.extend(k.iter().rev().map(|k| (*k, (depth + 1).min(8))));
        }
        if out.len() > 5000 {
            break;
        }
    }
    out
}

// ---- pages ----------------------------------------------------------------------------------

/// `text` with marks put in. `marks` are (place, name).
fn with_marks(text: &[u8], mut marks: Vec<(usize, String)>) -> Vec<u8> {
    let body = text.windows(5).position(|w| w.eq_ignore_ascii_case(b"<body"));
    let body = body.and_then(|b| Some(b + text[b..].iter().position(|c| *c == b'>')? + 1)).unwrap_or(0);
    // A mark inside a tag goes before it. In order, so the text is gone through once.
    marks.sort();
    let (mut seen, mut tag) = (0, None);
    for m in &mut marks {
        let mut at = m.0.min(text.len());
        while seen < at {
            match text[seen] {
                b'<' => tag = Some(seen),
                b'>' => tag = None,
                _ => {}
            }
            seen += 1;
        }
        // Not in the middle of a letter.
        for _ in 0..3 {
            at -= (tag.is_none() && at > 0 && at < text.len() && text[at] & 0xc0 == 0x80) as usize;
        }
        m.0 = tag.unwrap_or(at).max(body);
    }
    marks.sort();
    marks.dedup();
    let (mut out, mut from) = (Vec::with_capacity(text.len() + marks.len() * 24), 0);
    for (at, name) in marks {
        out.extend_from_slice(&text[from..at]);
        out.extend_from_slice(format!("<a id=\"{name}\"></a>").as_bytes());
        from = at;
    }
    out.extend_from_slice(&text[from..]);
    out
}

fn kf7(db: &Db, head: &Head, raw: &[u8], made: &mut Made) -> Option<Vec<Toc>> {
    // Pages start at page breaks. Links are byte positions in the whole text.
    let lower = raw.to_ascii_lowercase();
    let find = |from: usize, what: &[u8]| lower[from..].windows(what.len()).position(|w| w == what).map(|i| from + i);
    let (mut cuts, mut p) = (vec![0], 0);
    while let Some(i) = find(p, b"<mbp:pagebreak").filter(|_| cuts.len() < MOST_PAGES) {
        p = lower[i..].iter().position(|b| *b == b'>').map_or(raw.len(), |e| i + e + 1);
        cuts.push(p);
    }
    cuts.push(raw.len());
    cuts.dedup();
    if cuts.len() < 2 {
        return None;
    }
    let listed: Vec<(String, u8, usize)> = index(db, head, head.u32(244))
        .map(|i| contents(&i).into_iter().filter_map(|(l, d, r)| Some((l, d, r.get(1, 0)? as usize))).collect())
        .unwrap_or_default();
    let mut targets: BTreeSet<usize> = listed.iter().map(|l| l.2).collect();
    p = 0;
    while let Some(i) = find(p, b"filepos=").filter(|_| targets.len() < MOST_MARKS) {
        p = i + 8;
        targets.extend(digits(&raw[p..]));
    }
    let page_of = |pos: usize| cuts.partition_point(|c| *c <= pos).saturating_sub(1).min(cuts.len() - 2);
    let link = |pos: usize| format!("{}.html#p{pos}", page_of(pos));
    for (i, w) in cuts.windows(2).enumerate() {
        let marks = targets.range(w[0]..w[1]).map(|t| (t - w[0], format!("p{t}"))).collect();
        let page = rewrite7(&head.decode(&with_marks(&raw[w[0]..w[1]], marks)), &link);
        let page = format!("<!doctype html><html><head><meta charset=\"utf-8\"><title></title></head><body class=\"kf7\">{page}</body></html>");
        let href = format!("{i}.html");
        // Otherwise there is nothing in it but the page break.
        if w[1] - w[0] > 30 || cuts.len() == 2 {
            made.spine.push(Chapter { href: href.clone(), size: (w[1] - w[0]) as u64, spread: None, aside: false });
        }
        made.files.insert(href, (page.into_bytes(), "text/html"));
    }
    let mut toc: Vec<Toc> = listed.into_iter().map(|(title, depth, pos)| Toc { title, href: link(pos), depth }).collect();
    if toc.is_empty() {
        // Before indexes, the contents were a page of links that the guide points at.
        let filepos = |e: &xml::El| e.attr("filepos").and_then(|f| f.parse::<usize>().ok());
        let start = xml::parse(&head.decode(&raw[..raw.len().min(100_000)]));
        let at = start.all("reference").into_iter().find(|r| r.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("toc"))).and_then(filepos);
        if let Some(w) = at.map(page_of).and_then(|i| cuts.get(i..i + 2)) {
            for a in xml::parse(&head.decode(&raw[w[0]..w[1]])).all("a").into_iter().take(2000) {
                if let Some(pos) = filepos(a).filter(|_| !a.text().is_empty()) {
                    toc.push(Toc { title: a.text(), href: link(pos), depth: 0 });
                }
            }
        }
    }
    Some(toc)
}

fn digits(b: &[u8]) -> Option<usize> {
    let b = b.strip_prefix(b"\"").or(b.strip_prefix(b"'")).unwrap_or(b);
    let d: String = b.iter().take_while(|c| c.is_ascii_digit()).take(12).map(|c| *c as char).collect();
    d.parse().ok()
}

/// Links and pictures of a KF7 page, in terms of our files.
fn rewrite7(text: &str, link: &dyn Fn(usize) -> String) -> String {
    let words = ["filepos=", "recindex="];
    // Where each comes next, so the rest isn't searched again for every one.
    let mut next = words.map(|w| text.find(w));
    let (mut out, mut p) = (String::with_capacity(text.len()), 0);
    while let Some((i, k)) = next.iter().enumerate().filter_map(|(k, i)| Some(((*i)?, k))).min() {
        let word = words[k];
        out += &text[p..i];
        let mut rest = &text[i + word.len()..];
        match digits(rest.as_bytes()) {
            Some(n) => {
                out += &if word == "filepos=" { format!("href=\"{}\" ", link(n)) } else { format!("src=\"img/{n}\" ") };
                let quoted = rest.starts_with(['"', '\'']);
                rest = rest[quoted as usize..].trim_start_matches(|c: char| c.is_ascii_digit());
                if quoted {
                    rest = rest.strip_prefix(['"', '\'']).unwrap_or(rest);
                }
            }
            None => out += word,
        }
        p = text.len() - rest.len();
        for (w, n) in words.iter().zip(&mut next) {
            if n.is_some_and(|n| n < p) {
                *n = text[p..].find(w).map(|i| p + i);
            }
        }
    }
    out + &text[p..]
}

struct Frag {
    insert: usize,
    at: usize,
    len: usize,
    page: usize,
}

fn kf8(db: &Db, head: &Head, raw: &[u8], made: &mut Made) -> Option<Vec<Toc>> {
    // The text holds the pages first, then styles and drawings ("flows").
    let mut flows = vec![(0, raw.len())];
    if let Some(f) = db.rec(head.start.checked_add(head.u32(192) as usize)?).filter(|f| f.starts_with(b"FDST")) {
        let n = u32_at(f, 8)? as usize;
        let pair = |i: usize| Some((u32_at(f, 12 + i * 8)? as usize, u32_at(f, 16 + i * 8)? as usize));
        flows = (0..n.min(10_000)).map_while(pair).collect();
    }
    let flow = |i: usize| flows.get(i).and_then(|f| raw.get(f.0..f.1));
    let html = flow(0)?;
    let (skels, _) = index(db, head, head.u32(252))?;
    let rows = index(db, head, head.u32(248)).map(|f| f.0).unwrap_or_default();
    let frag = |r: &Row| Some(Frag { insert: r.name.trim().parse().ok()?, at: r.get(6, 0)? as usize, len: r.get(6, 1)? as usize, page: 0 });
    let mut frags: Vec<Frag> = rows.iter().map_while(frag).collect();

    // A page is a skeleton with its fragments put back where they were cut out.
    let (mut pages, mut used, mut starts): (Vec<Vec<u8>>, usize, Vec<usize>) = (Vec::new(), 0, Vec::new());
    // Putting a piece in moves what comes after it. So much of that is fine for any real book.
    let mut moves = 8u64 << 30;
    if skels.len() > MOST_PAGES {
        return None;
    }
    for s in &skels {
        let (n, at, len) = (s.get(1, 0)? as usize, s.get(6, 0)? as usize, s.get(6, 1)? as usize);
        let mut page = part(html, at, len)?.to_vec();
        db.spend(len + 400)?;
        for f in frags.iter_mut().skip(used).take(n) {
            f.page = pages.len();
            let Some(piece) = (at + len).checked_add(f.at).and_then(|a| part(html, a, f.len)) else { continue };
            let i = f.insert.saturating_sub(at).min(page.len());
            db.spend(f.len)?;
            moves = moves.checked_sub((page.len() - i) as u64)?;
            page.splice(i..i, piece.iter().copied());
        }
        used = used.saturating_add(n);
        pages.push(page);
        starts.push(at);
    }
    let place = |fid: usize, off: usize| frags.get(fid).filter(|f| f.page < starts.len()).map(|f| (f.page, f.insert.saturating_sub(starts[f.page]).saturating_add(off)));
    let listed: Vec<(String, u8, usize, usize)> = index(db, head, head.u32(244))
        .map(|i| contents(&i).into_iter().filter_map(|(l, d, r)| Some((l, d, r.get(6, 0)? as usize, r.get(6, 1)? as usize))).collect())
        .unwrap_or_default();
    let (mut marks, mut count) = (vec![Vec::<(usize, String)>::new(); pages.len()], 0);
    let mut mark = |fid: usize, off: usize| {
        if let Some((page, at)) = place(fid, off).filter(|_| count < MOST_MARKS) {
            count += 1;
            marks[page].push((at, format!("p{fid}_{off}")));
        }
    };
    listed.iter().for_each(|l| mark(l.2, l.3));
    for page in &pages {
        let mut p = 0;
        while let Some(i) = page[p..].windows(15).position(|w| w == b"kindle:pos:fid:") {
            p += i + 15;
            if let Some((fid, off)) = pos(&String::from_utf8_lossy(&page[p..page.len().min(p + 40)])) {
                mark(fid, off);
            }
        }
    }
    let link = |fid: usize, off: usize| place(fid, off).map_or(String::new(), |(page, _)| format!("{page}.xhtml#p{fid}_{off}"));
    for (i, (page, marks)) in pages.iter().zip(marks).enumerate() {
        let text = rewrite8(&head.decode(&with_marks(page, marks)), "", &link);
        made.spine.push(Chapter { href: format!("{i}.xhtml"), size: page.len() as u64, spread: None, aside: false });
        made.files.insert(format!("{i}.xhtml"), (text.into_bytes(), "application/xhtml+xml"));
    }
    for i in 1..flows.len() {
        db.spend(flow(i).map_or(0, |f| f.len()) + 200)?;
        let text = rewrite8(&head.decode(flow(i).unwrap_or(&[])), "../", &link);
        let mime = if text.trim_start().starts_with('<') { "image/svg+xml" } else { "text/css" };
        made.files.insert(format!("flow/{i}"), (text.into_bytes(), mime));
    }
    Some(listed.into_iter().map(|(title, depth, fid, off)| Toc { title, href: link(fid, off), depth }).collect())
}

/// The letters and digits at the start, as a base 32 number.
fn base32(s: &str) -> Option<(usize, &str)> {
    let end = s.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(s.len());
    Some((usize::from_str_radix(&s[..end], 32).ok()?, &s[end..]))
}

/// "0001:off:0000000A" as two numbers.
fn pos(s: &str) -> Option<(usize, usize)> {
    let (fid, rest) = base32(s)?;
    Some((fid, base32(rest.strip_prefix(":off:")?)?.0))
}

/// Links, styles and pictures of a KF8 file, in terms of our files.
fn rewrite8(text: &str, up: &str, link: &dyn Fn(usize, usize) -> String) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(i) = rest.find("kindle:") {
        out += &rest[..i];
        rest = &rest[i..];
        let end = rest.find(['"', '\'', ')', '<', '>', ' ', '\n']).unwrap_or(rest.len());
        let word = &rest[..end];
        out += &if let Some(p) = word.strip_prefix("kindle:pos:fid:").and_then(pos) {
            link(p.0, p.1)
        } else if let Some((n, _)) = word.strip_prefix("kindle:embed:").and_then(base32) {
            format!("{up}img/{n}")
        } else if let Some((n, _)) = word.strip_prefix("kindle:flow:").and_then(base32) {
            format!("{up}flow/{n}")
        } else {
            String::new()
        };
        rest = &rest[end..];
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks() {
        let mut out = Vec::new();
        // "abc", a copy of it, " d" in one byte, and three bytes as they are.
        palmdoc(&[b'a', b'b', b'c', 0x80, 0x18, 0xe4, 3, 1, 2, 3, 0x80], &mut out);
        assert_eq!(out, b"abcabc d\x01\x02\x03");
        assert_eq!(pos("0002:off:000000000A\""), Some((2, 10)));
        let marked = with_marks("<b>é</b>".as_bytes(), vec![(1, "x".into()), (4, "y".into())]);
        assert_eq!(String::from_utf8(marked).unwrap(), "<a id=\"x\"></a><b><a id=\"y\"></a>é</b>");
        let page = rewrite7("<a filepos=0000123>x</a><img recindex=\"00002\">", &|n| format!("0.html#p{n}"));
        assert_eq!(page, "<a href=\"0.html#p123\" >x</a><img src=\"img/2\" >");
        assert_eq!(rewrite8("url(kindle:embed:000A?mime=x) kindle:flow:0001", "../", &|_, _| String::new()), "url(../img/10) ../flow/1");
    }

    /// Whatever is in the file, it must end in a book or an error.
    #[test]
    fn survives_nonsense() {
        let mut x = 7u32;
        for round in 0..2000 {
            let mut b = vec![0u8; 3000];
            for v in b.iter_mut() {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                *v = if round % 2 == 0 { (x >> 24) as u8 } else { (x >> 24) as u8 & 3 };
            }
            let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
            put(60, b"BOOKMOBI");
            put(76, &[0, 5]);
            for (i, at) in [200u32, 900, 1500, 2200, 2600].into_iter().enumerate() {
                put(78 + i * 8, &at.to_be_bytes());
            }
            put(200, &if round % 5 == 0 { [0x44, 0x48] } else { [0, 2] });
            put(208, &[0, 1, 0, 0, 0, 0]);
            put(216, b"MOBI");
            put(220, &232u32.to_be_bytes());
            put(236, &if round % 3 == 0 { 8u32 } else { 6 }.to_be_bytes());
            if round % 4 < 2 {
                // Make the indexes and the tables be found.
                for (at, v) in [(308, 2u32), (312, 2), (316, 3), (392, 1), (444, 3), (448, 3), (452, 3)] {
                    put(at, &v.to_be_bytes());
                }
                put(1500, b"HUFF");
                put(2200, b"INDX");
                put(2204, &60u32.to_be_bytes());
                put(2224, &1u32.to_be_bytes());
                put(2252, &1u32.to_be_bytes());
                put(2260, b"TAGX");
                put(2264, &40u32.to_be_bytes());
                put(2268, &1u32.to_be_bytes());
            }
            let _ = read(b);
        }
    }
}
