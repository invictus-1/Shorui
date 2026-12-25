//! A PDF as what it is made of: objects, read from a finished file and written anew. Only what something still points
//! to is written, all of it once: nothing older and nothing unused stays in the file. For redaction (redact.rs).

use std::{collections::{BTreeMap, HashMap, HashSet}, sync::Arc};

/// Nothing a PDF has is nested deeper. A made-up one could be, and would use up the stack.
pub const DEEP: usize = 200;
/// The most a packed stream may unpack to.
const MOST: usize = 1 << 30;

#[derive(Clone, Debug, PartialEq)]
pub enum Obj {
    Null,
    Bool(bool),
    Num(f64),
    Str(Vec<u8>),
    Name(Vec<u8>),
    Arr(Vec<Obj>),
    Dict(Dict),
    Stream(Dict, Data),
    Ref(u32),
    /// In what a page draws: a command.
    Op(Vec<u8>),
}

/// The bytes of a stream as they are in the file: a part of the one that was read, or new ones.
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    Part(usize, usize),
    New(Arc<Vec<u8>>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dict(pub Vec<(Vec<u8>, Obj)>);

impl Dict {
    pub fn get(&self, key: &str) -> Option<&Obj> {
        self.0.iter().find(|(k, _)| k == key.as_bytes()).map(|(_, v)| v)
    }

    pub fn set(&mut self, key: &str, v: Obj) {
        self.set_name(key.as_bytes(), v);
    }

    pub fn set_name(&mut self, key: &[u8], v: Obj) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some((_, old)) => *old = v,
            None => self.0.push((key.to_vec(), v)),
        }
    }

    /// True if it was there.
    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|(k, _)| k != key.as_bytes());
        self.0.len() < before
    }

    /// True if any of them was there.
    pub fn strip(&mut self, keys: &[&str]) -> bool {
        keys.iter().fold(false, |any, k| self.remove(k) | any)
    }

    pub fn is(&self, key: &str, name: &str) -> bool {
        matches!(self.get(key), Some(Obj::Name(n)) if n == name.as_bytes())
    }
}

impl Obj {
    pub fn num(&self) -> Option<f64> {
        if let Obj::Num(n) = self { Some(*n) } else { None }
    }

    pub fn name(&self) -> Option<&[u8]> {
        if let Obj::Name(n) = self { Some(n) } else { None }
    }

    /// Of a stream too.
    pub fn dict(&self) -> Option<&Dict> {
        if let Obj::Dict(d) | Obj::Stream(d, _) = self { Some(d) } else { None }
    }

    pub fn dict_mut(&mut self) -> Option<&mut Dict> {
        if let Obj::Dict(d) | Obj::Stream(d, _) = self { Some(d) } else { None }
    }

    pub fn arr(&self) -> Option<&[Obj]> {
        if let Obj::Arr(a) = self { Some(a) } else { None }
    }
}

fn space(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}

fn stop(c: u8) -> bool {
    space(c) || matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

/// Reads one thing after the other.
pub struct Reader<'a> {
    pub b: &'a [u8],
    pub at: usize,
    /// In what a page draws there are commands and no references.
    pub drawing: bool,
}

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8], at: usize, drawing: bool) -> Self {
        Self { b, at, drawing }
    }

    pub fn skip(&mut self) {
        while let Some(&c) = self.b.get(self.at) {
            if c == b'%' {
                while self.b.get(self.at).is_some_and(|c| !matches!(c, 10 | 13)) {
                    self.at += 1;
                }
            } else if space(c) {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn word(&mut self) -> &'a [u8] {
        let from = self.at;
        while self.b.get(self.at).is_some_and(|c| !stop(*c)) {
            self.at += 1;
        }
        &self.b[from..self.at]
    }

    /// The next thing. None at the end, or where it can't be read.
    pub fn next(&mut self) -> Option<Obj> {
        self.deep(0)
    }

    fn deep(&mut self, depth: usize) -> Option<Obj> {
        if depth > DEEP {
            return None;
        }
        self.skip();
        match *self.b.get(self.at)? {
            b'/' => {
                self.at += 1;
                let raw = self.word();
                let mut out = Vec::with_capacity(raw.len());
                let mut k = 0;
                while k < raw.len() {
                    let hex = raw.get(k + 1..k + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
                    match hex {
                        Some(h) if raw[k] == b'#' => {
                            out.push(h);
                            k += 3;
                        }
                        _ => {
                            out.push(raw[k]);
                            k += 1;
                        }
                    }
                }
                Some(Obj::Name(out))
            }
            b'(' => self.text(),
            b'<' if self.b.get(self.at + 1) == Some(&b'<') => {
                self.at += 2;
                let mut d = Dict::default();
                loop {
                    self.skip();
                    if self.b.get(self.at..self.at + 2) == Some(b">>") {
                        self.at += 2;
                        return Some(Obj::Dict(d));
                    }
                    let Obj::Name(k) = self.deep(depth + 1)? else { return None };
                    let v = self.deep(depth + 1)?;
                    if matches!(v, Obj::Op(_)) {
                        return None;
                    }
                    d.set_name(&k, v);
                }
            }
            b'<' => {
                self.at += 1;
                let (mut out, mut half) = (Vec::new(), None);
                loop {
                    let c = *self.b.get(self.at)?;
                    self.at += 1;
                    let v = match c {
                        b'>' => break,
                        c if space(c) => continue,
                        c => (c as char).to_digit(16)? as u8,
                    };
                    match half.take() {
                        Some(h) => out.push(h << 4 | v),
                        None => half = Some(v),
                    }
                }
                out.extend(half.map(|h| h << 4));
                Some(Obj::Str(out))
            }
            b'[' => {
                self.at += 1;
                let mut a = Vec::new();
                loop {
                    self.skip();
                    if *self.b.get(self.at)? == b']' {
                        self.at += 1;
                        return Some(Obj::Arr(a));
                    }
                    match self.deep(depth + 1)? {
                        Obj::Op(_) => return None,
                        v => a.push(v),
                    }
                }
            }
            b'{' | b'}' | b')' | b'>' | b']' => None,
            _ => {
                let word = self.word();
                if let Some(n) = number(word) {
                    if !self.drawing && word.iter().all(u8::is_ascii_digit) {
                        // Perhaps a reference: "12 0 R".
                        let back = self.at;
                        self.skip();
                        let generation = self.word();
                        if !generation.is_empty() && generation.iter().all(u8::is_ascii_digit) {
                            self.skip();
                            if self.word() == b"R" {
                                return Some(Obj::Ref(n as u32));
                            }
                        }
                        self.at = back;
                    }
                    return Some(Obj::Num(n));
                }
                Some(match word {
                    b"true" => Obj::Bool(true),
                    b"false" => Obj::Bool(false),
                    b"null" => Obj::Null,
                    w => Obj::Op(w.to_vec()),
                })
            }
        }
    }

    fn text(&mut self) -> Option<Obj> {
        self.at += 1;
        let (mut out, mut open) = (Vec::new(), 1);
        loop {
            let c = *self.b.get(self.at)?;
            self.at += 1;
            match c {
                b'(' => open += 1,
                b')' => {
                    open -= 1;
                    if open == 0 {
                        return Some(Obj::Str(out));
                    }
                }
                b'\r' => {
                    if self.b.get(self.at) == Some(&b'\n') {
                        self.at += 1;
                    }
                    out.push(b'\n');
                    continue;
                }
                b'\\' => {
                    let e = *self.b.get(self.at)?;
                    self.at += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'0'..=b'7' => {
                            let mut v = u32::from(e - b'0');
                            for _ in 0..2 {
                                match self.b.get(self.at) {
                                    Some(d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        b'\r' => {
                            if self.b.get(self.at) == Some(&b'\n') {
                                self.at += 1;
                            }
                        }
                        b'\n' => {}
                        other => out.push(other),
                    }
                    continue;
                }
                _ => {}
            }
            out.push(c);
        }
    }
}

fn number(w: &[u8]) -> Option<f64> {
    if w.is_empty() || !w.iter().all(|c| c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.')) || !w.iter().any(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(w).ok()?.parse().ok()
}

/// Writes it as it stands in a file.
pub fn write(o: &Obj, out: &mut Vec<u8>) {
    match o {
        Obj::Null => out.extend(b"null"),
        Obj::Bool(b) => out.extend(if *b { &b"true"[..] } else { b"false" }),
        Obj::Num(n) => out.extend(if n.is_finite() { format!("{n}") } else { "0".into() }.bytes()),
        Obj::Str(s) => {
            out.push(b'(');
            for &c in s {
                match c {
                    b'(' | b')' | b'\\' => out.extend([b'\\', c]),
                    b'\r' => out.extend(b"\\r"),
                    c => out.push(c),
                }
            }
            out.push(b')');
        }
        Obj::Name(n) => {
            out.push(b'/');
            for &c in n {
                if stop(c) || c == b'#' || !(33..127).contains(&c) { out.extend(format!("#{c:02X}").bytes()) } else { out.push(c) }
            }
        }
        Obj::Arr(a) => {
            out.push(b'[');
            for (k, v) in a.iter().enumerate() {
                if k > 0 {
                    out.push(b' ');
                }
                write(v, out);
            }
            out.push(b']');
        }
        Obj::Dict(d) | Obj::Stream(d, _) => {
            out.extend(b"<<");
            for (k, v) in &d.0 {
                write(&Obj::Name(k.clone()), out);
                out.push(b' ');
                write(v, out);
            }
            out.extend(b">>");
        }
        Obj::Ref(n) => out.extend(format!("{n} 0 R").bytes()),
        Obj::Op(w) => out.extend(w),
    }
}

pub struct File {
    bytes: Vec<u8>,
    pub all: BTreeMap<u32, Obj>,
    pub trailer: Dict,
}

impl File {
    /// Reads a file as PDFium writes it: with a plain table, without a password. None for any other.
    pub fn read(bytes: Vec<u8>) -> Option<Self> {
        let tail = bytes.len().saturating_sub(2048);
        let at = tail + bytes[tail..].windows(9).rposition(|w| w == b"startxref")?;
        let start = Reader::new(&bytes, at + 9, true).next()?.num()? as usize;
        let mut r = Reader::new(&bytes, start, true);
        if r.next()? != Obj::Op(b"xref".to_vec()) {
            return None;
        }
        let mut places: HashMap<u32, usize> = HashMap::new();
        loop {
            match r.next()? {
                Obj::Num(first) => {
                    let count = r.next()?.num()? as u32;
                    for k in 0..count {
                        let (place, _) = (r.next()?.num()?, r.next()?);
                        if r.next()? == Obj::Op(b"n".to_vec()) {
                            places.insert(first as u32 + k, place as usize);
                        }
                    }
                }
                Obj::Op(w) if w == b"trailer" => break,
                _ => return None,
            }
        }
        r.drawing = false;
        let Obj::Dict(mut trailer) = r.next()? else { return None };
        // An older part, or something locked: not what was asked for.
        if ["Prev", "XRefStm", "Encrypt"].iter().any(|k| trailer.get(k).is_some()) {
            return None;
        }
        trailer.remove("Size");
        let mut all = BTreeMap::new();
        for (&n, &place) in &places {
            all.insert(n, object(&bytes, place, n, &places)?);
        }
        Some(Self { bytes, all, trailer })
    }

    pub fn follow<'a>(&'a self, o: &'a Obj) -> &'a Obj {
        let mut o = o;
        for _ in 0..32 {
            match o {
                Obj::Ref(n) => o = self.all.get(n).unwrap_or(&Obj::Null),
                o => return o,
            }
        }
        &Obj::Null
    }

    /// What a dictionary says, with references followed.
    pub fn get<'a>(&'a self, d: &'a Dict, key: &str) -> Option<&'a Obj> {
        d.get(key).map(|o| self.follow(o)).filter(|o| **o != Obj::Null)
    }

    pub fn dict<'a>(&'a self, d: &'a Dict, key: &str) -> Option<&'a Dict> {
        self.get(d, key)?.dict()
    }

    pub fn add(&mut self, o: Obj) -> u32 {
        let n = self.all.keys().next_back().map_or(1, |n| n + 1);
        self.all.insert(n, o);
        n
    }

    pub fn raw<'a>(&'a self, data: &'a Data) -> &'a [u8] {
        match data {
            Data::Part(from, to) => &self.bytes[*from..*to],
            Data::New(v) => v,
        }
    }

    /// The filters of a stream and what each needs to know.
    pub fn filters(&self, d: &Dict) -> Option<Vec<(Vec<u8>, Dict)>> {
        let list = |long: &str, short: &str| match self.get(d, long).or_else(|| self.get(d, short)) {
            None => Vec::new(),
            Some(Obj::Arr(a)) => a.iter().map(|o| self.follow(o).clone()).collect(),
            Some(o) => vec![o.clone()],
        };
        let (names, with) = (list("Filter", "F"), list("DecodeParms", "DP"));
        names.iter().enumerate().map(|(k, n)| Some((n.name()?.to_vec(), with.get(k).and_then(Obj::dict).cloned().unwrap_or_default()))).collect()
    }

    /// Unpacks a stream up to a filter this doesn't know: a picture's. That one is told too.
    pub fn unpack(&self, d: &Dict, raw: &[u8]) -> Option<(Vec<u8>, Option<(Vec<u8>, Dict)>)> {
        let mut data = raw.to_vec();
        for (name, with) in self.filters(d)? {
            data = match name.as_slice() {
                b"FlateDecode" | b"Fl" => unpredict(miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&data, MOST).ok()?, &with, self)?,
                b"LZWDecode" | b"LZW" => unpredict(lzw(&data, self.get(&with, "EarlyChange").and_then(Obj::num) != Some(0.0))?, &with, self)?,
                b"ASCIIHexDecode" | b"AHx" => {
                    let end = data.iter().position(|c| *c == b'>').unwrap_or(data.len());
                    let mut hex = vec![b'<'];
                    hex.extend(&data[..end]);
                    hex.push(b'>');
                    let Obj::Str(s) = Reader::new(&hex, 0, true).next()? else { return None };
                    s
                }
                b"ASCII85Decode" | b"A85" => a85(&data)?,
                b"RunLengthDecode" | b"RL" => run_length(&data)?,
                _ => return Some((data, Some((name, with)))),
            };
        }
        Some((data, None))
    }

    /// All of a stream unpacked. None if it can't be.
    pub fn plain(&self, o: &Obj) -> Option<Vec<u8>> {
        let Obj::Stream(d, data) = o else { return None };
        self.unpack(d, self.raw(data)).filter(|(_, left)| left.is_none()).map(|(b, _)| b)
    }

    /// The pages in order, as numbers of their objects.
    pub fn pages(&self) -> Option<Vec<u32>> {
        let root = self.dict(&self.trailer, "Root")?;
        let Some(Obj::Ref(first)) = root.get("Pages") else { return None };
        let (mut out, mut seen, mut stack) = (Vec::new(), HashSet::new(), vec![*first]);
        while let Some(n) = stack.pop() {
            let d = self.all.get(&n)?.dict()?;
            match self.get(d, "Kids") {
                Some(Obj::Arr(kids)) => {
                    if !seen.insert(n) {
                        return None;
                    }
                    for k in kids.iter().rev() {
                        let Obj::Ref(k) = k else { return None };
                        stack.push(*k);
                    }
                }
                _ => out.push(n),
            }
        }
        Some(out)
    }

    /// What a page has of its own or from the ones above it.
    pub fn inherited(&self, page: u32, key: &str) -> Option<&Obj> {
        let mut d = self.all.get(&page)?.dict()?;
        for _ in 0..DEEP {
            if let Some(o) = self.get(d, key) {
                return Some(o);
            }
            d = self.dict(d, "Parent")?;
        }
        None
    }

    /// The numbers of what can be reached from the beginning.
    pub fn reached(&self) -> HashSet<u32> {
        fn refs(o: &Obj, into: &mut Vec<u32>) {
            match o {
                Obj::Ref(n) => into.push(*n),
                Obj::Arr(a) => a.iter().for_each(|o| refs(o, into)),
                Obj::Dict(d) | Obj::Stream(d, _) => d.0.iter().for_each(|(_, o)| refs(o, into)),
                _ => {}
            }
        }
        let (mut seen, mut next) = (HashSet::new(), Vec::new());
        self.trailer.0.iter().for_each(|(_, o)| refs(o, &mut next));
        while let Some(n) = next.pop() {
            if let Some(o) = self.all.get(&n)
                && seen.insert(n)
            {
                refs(o, &mut next);
            }
        }
        seen
    }

    /// The whole file, with only what can be reached.
    pub fn write(&self) -> Vec<u8> {
        let mut reached: Vec<u32> = self.reached().into_iter().collect();
        reached.sort_unstable();
        // New numbers: gaps would tell that something was there.
        let new: HashMap<u32, u32> = reached.iter().zip(1..).map(|(n, k)| (*n, k)).collect();
        fn renumber(o: &Obj, new: &HashMap<u32, u32>) -> Obj {
            let dict = |d: &Dict| Dict(d.0.iter().map(|(k, v)| (k.clone(), renumber(v, new))).collect());
            match o {
                Obj::Ref(n) => new.get(n).map_or(Obj::Null, |n| Obj::Ref(*n)),
                Obj::Arr(a) => Obj::Arr(a.iter().map(|o| renumber(o, new)).collect()),
                Obj::Dict(d) => Obj::Dict(dict(d)),
                Obj::Stream(d, data) => Obj::Stream(dict(d), data.clone()),
                o => o.clone(),
            }
        }
        let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut places = Vec::new();
        for n in &reached {
            places.push(out.len());
            out.extend(format!("{} 0 obj\n", new[n]).bytes());
            match renumber(&self.all[n], &new) {
                Obj::Stream(mut d, data) => {
                    let data = self.raw(&data);
                    d.set("Length", Obj::Num(data.len() as f64));
                    write(&Obj::Dict(d), &mut out);
                    out.extend(b"\nstream\n");
                    out.extend(data);
                    out.extend(b"\nendstream");
                }
                o => write(&o, &mut out),
            }
            out.extend(b"\nendobj\n");
        }
        let start = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", places.len() + 1).bytes());
        places.iter().for_each(|p| out.extend(format!("{p:010} 00000 n \n").bytes()));
        let Obj::Dict(mut trailer) = renumber(&Obj::Dict(self.trailer.clone()), &new) else { return Vec::new() };
        trailer.set("Size", Obj::Num(places.len() as f64 + 1.0));
        out.extend(b"trailer\n");
        write(&Obj::Dict(trailer), &mut out);
        out.extend(format!("\nstartxref\n{start}\n%%EOF\n").bytes());
        out
    }
}

/// The object that stands at this place.
fn object(b: &[u8], place: usize, n: u32, places: &HashMap<u32, usize>) -> Option<Obj> {
    let mut r = Reader::new(b, place, true);
    let head = (r.next()?, r.next()?, r.next()?);
    if head.0 != Obj::Num(f64::from(n)) || head.2 != Obj::Op(b"obj".to_vec()) {
        return None;
    }
    r.drawing = false;
    let o = match r.next()? {
        // An empty one.
        Obj::Op(w) if w == b"endobj" => return Some(Obj::Null),
        o => o,
    };
    let Obj::Dict(d) = o else { return Some(o) };
    r.skip();
    if b.get(r.at..r.at + 6) != Some(b"stream") {
        return Some(Obj::Dict(d));
    }
    let mut from = r.at + 6;
    if b.get(from) == Some(&b'\r') {
        from += 1;
    }
    if b.get(from) == Some(&b'\n') {
        from += 1;
    }
    let long = match d.get("Length")? {
        Obj::Ref(l) => {
            let mut r = Reader::new(b, *places.get(l)?, true);
            (r.next()?, r.next()?, r.next()?);
            r.next()?.num()?
        }
        l => l.num()?,
    } as usize;
    let to = from.checked_add(long)?;
    let mut end = Reader::new(b, to, true);
    end.skip();
    b.get(end.at..)?.starts_with(b"endstream").then_some(Obj::Stream(d, Data::Part(from, to)))
}

fn unpredict(data: Vec<u8>, with: &Dict, file: &File) -> Option<Vec<u8>> {
    let n = |key: &str, or: usize| file.get(with, key).and_then(Obj::num).map_or(or, |n| n as usize);
    let kind = n("Predictor", 1);
    if kind < 2 {
        return Some(data);
    }
    let (colors, bits, columns) = (n("Colors", 1), n("BitsPerComponent", 8), n("Columns", 1));
    if !(1..=64).contains(&colors) || !matches!(bits, 1 | 2 | 4 | 8 | 16) || !(1..=1 << 24).contains(&columns) {
        return None;
    }
    let (step, row) = ((colors * bits).div_ceil(8), (colors * bits * columns).div_ceil(8));
    if kind == 2 {
        // Each value is told as the difference from the one to its left.
        if bits != 8 {
            return None;
        }
        let mut data = data;
        for r in data.chunks_mut(row) {
            for k in step..r.len() {
                r[k] = r[k].wrapping_add(r[k - step]);
            }
        }
        return Some(data);
    }
    let mut out: Vec<u8> = Vec::with_capacity(data.len());
    let mut above = vec![0; row];
    for line in data.chunks(row + 1) {
        let (how, mut now) = (line[0], line[1..].to_vec());
        now.resize(row, 0);
        for k in 0..row {
            let (a, b, c) = (if k >= step { now[k - step] } else { 0 }, above[k], if k >= step { above[k - step] } else { 0 });
            let add = match how {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                4 => {
                    let p = i32::from(a) + i32::from(b) - i32::from(c);
                    let (pa, pb, pc) = ((p - i32::from(a)).abs(), (p - i32::from(b)).abs(), (p - i32::from(c)).abs());
                    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
                }
                _ => return None,
            };
            now[k] = now[k].wrapping_add(add);
        }
        out.extend(&now);
        above = now;
    }
    Some(out)
}

fn lzw(data: &[u8], early: bool) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    // Where each word begins in what is out already, and how long it is.
    let mut words: Vec<(usize, usize)> = Vec::new();
    let (mut bits, mut have, mut wide) = (0u32, 0, 9);
    let mut before: Option<(usize, usize)> = None;
    for &b in data {
        bits = bits << 8 | u32::from(b);
        have += 8;
        if have < wide {
            continue;
        }
        have -= wide;
        let code = (bits >> have & ((1 << wide) - 1)) as usize;
        bits &= (1 << have) - 1;
        match code {
            256 => {
                words.clear();
                wide = 9;
                before = None;
                continue;
            }
            257 => return Some(out),
            _ => {}
        }
        let at = out.len();
        if code < 256 {
            out.push(code as u8);
        } else {
            let (from, long) = match words.get(code - 258) {
                Some(w) => *w,
                // The word that is only being made: the last one and its first letter.
                None if code - 258 == words.len() => before.map(|(f, l)| (f, l + 1))?,
                None => return None,
            };
            for k in 0..long {
                out.push(*out.get(from + k)?);
            }
        }
        if let Some((from, long)) = before
            && words.len() < 4096 - 258
        {
            words.push((from, long + 1));
        }
        before = Some((at, out.len() - at));
        if out.len() > MOST {
            return None;
        }
        // The next word is counted before it is made.
        let next = words.len() + 259 + usize::from(early) - 1;
        wide = if next >= 2048 { 12 } else if next >= 1024 { 11 } else if next >= 512 { 10 } else { 9 };
    }
    Some(out)
}

fn a85(data: &[u8]) -> Option<Vec<u8>> {
    let (mut out, mut five) = (Vec::new(), Vec::new());
    for &c in data {
        match c {
            c if space(c) => {}
            b'~' => break,
            b'z' if five.is_empty() => out.extend([0; 4]),
            b'!'..=b'u' => {
                five.push(u32::from(c - b'!'));
                if five.len() == 5 {
                    let v = five.drain(..).fold(0u32, |v, d| v.wrapping_mul(85).wrapping_add(d));
                    out.extend(v.to_be_bytes());
                }
            }
            _ => return None,
        }
    }
    if five.len() > 1 {
        let n = five.len();
        five.resize(5, 84);
        let v = five.iter().fold(0u32, |v, d| v.wrapping_mul(85).wrapping_add(*d));
        out.extend(&v.to_be_bytes()[..n - 1]);
    }
    Some(out)
}

fn run_length(data: &[u8]) -> Option<Vec<u8>> {
    let (mut out, mut at) = (Vec::new(), 0);
    while let Some(&n) = data.get(at) {
        match n {
            128 => break,
            0..=127 => {
                out.extend(data.get(at + 1..at + 2 + n as usize)?);
                at += 2 + n as usize;
            }
            _ => {
                out.extend(std::iter::repeat_n(*data.get(at + 1)?, 257 - n as usize));
                at += 2;
            }
        }
        if out.len() > MOST {
            return None;
        }
    }
    Some(out)
}

/// A new packed stream.
pub fn packed(mut d: Dict, plain: &[u8]) -> Obj {
    d.strip(&["DecodeParms", "DP", "F", "Length", "DL"]);
    d.set("Filter", Obj::Name(b"FlateDecode".to_vec()));
    Obj::Stream(d, Data::New(Arc::new(miniz_oxide::deflate::compress_to_vec_zlib(plain, 6))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &str) -> Obj {
        Reader::new(s.as_bytes(), 0, false).next().unwrap()
    }

    #[test]
    fn what_is_written_reads_the_same() {
        for s in ["<</A 1/B[1 0 R 2 (a\\(b\\)\\\\c\\r)]/C#20D<414>/E<</F -0.5/G true>>/H null>>", "[1 2 3 0 R 0.000001]", "(nested (one) \\101)"] {
            let o = read(s);
            let mut out = Vec::new();
            write(&o, &mut out);
            assert_eq!(Reader::new(&out, 0, false).next().unwrap(), o, "{s}");
        }
        assert_eq!(read("(nested (one) \\101)"), Obj::Str(b"nested (one) A".to_vec()));
        assert_eq!(read("<414>"), Obj::Str(b"A@".to_vec()));
    }

    #[test]
    fn deep_and_broken_ones_are_refused() {
        assert!(Reader::new(&vec![b'['; 100_000], 0, false).next().is_none());
        for s in ["(open", "<</A", "[1 2", "<4", "<</A 1", ")"] {
            assert!(Reader::new(s.as_bytes(), 0, false).next().is_none(), "{s}");
        }
    }

    #[test]
    fn streams_are_unpacked() {
        let file = File { bytes: Vec::new(), all: BTreeMap::new(), trailer: Dict::default() };
        let open = |filter: &str, data: &[u8]| {
            let Obj::Dict(d) = read(filter) else { panic!() };
            file.unpack(&d, data).map(|u| u.0)
        };
        assert_eq!(open("<</Filter/AHx>>", b"48 65 6C6c 6F>").unwrap(), b"Hello");
        assert_eq!(open("<</Filter[/ASCII85Decode]>>", b"87cURD]i,\"Ebo7~>").unwrap(), b"Hello World");
        assert_eq!(open("<</Filter/RL>>", &[2, b'a', b'b', b'c', 254, b'd', 128]).unwrap(), b"abcddd");
        // The example of the PDF specification.
        assert_eq!(open("<</Filter/LZWDecode>>", &[0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01]).unwrap(), [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]);
        // A predictor: up, then left.
        let rows = miniz_oxide::deflate::compress_to_vec_zlib(&[2, 1, 2, 3, 1, 1, 1, 1], 6);
        assert_eq!(open("<</Filter/FlateDecode/DecodeParms<</Predictor 15/Columns 3>>>>", &rows).unwrap(), [1, 2, 3, 1, 2, 3]);
        assert!(open("<</Filter/FlateDecode>>", b"not packed").is_none());
    }
}
