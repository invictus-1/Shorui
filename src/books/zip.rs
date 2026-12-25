//! Reads zip archives (EPUB, CBZ, zipped FB2). Books come from anywhere, so everything the file
//! claims about itself is checked, and nothing is ever unpacked to disk.

use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::Mutex,
};

/// One file inside, unpacked. A page of a scanned comic is a few MB.
const MOST: u64 = 64 << 20;
/// The same for lists and descriptions, which take many times their size once read.
const MOST_XML: u64 = 16 << 20;
const MOST_ENTRIES: usize = 60_000;
const MOST_DIRECTORY: u64 = 64 << 20;

struct Entry {
    name: String,
    at: u64,
    packed: u64,
    size: u64,
    method: u16,
    locked: bool,
}

/// A file, or one that was just made and is only in memory.
pub trait Bytes: Read + Seek + Send {}
impl<T: Read + Seek + Send> Bytes for T {}

pub struct Zip {
    file: Mutex<Box<dyn Bytes>>,
    entries: Vec<Entry>,
    by_name: HashMap<String, usize>,
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

fn read_at(f: &mut dyn Bytes, at: u64, len: usize) -> Option<Vec<u8>> {
    f.seek(SeekFrom::Start(at)).ok()?;
    let mut b = Vec::new();
    f.take(len as u64).read_to_end(&mut b).ok()?;
    (b.len() == len).then_some(b)
}

impl Zip {
    pub fn open(path: &Path) -> Option<Self> {
        Self::of(super::files::open(path).ok()?)
    }

    pub fn of(mut f: impl Bytes + 'static) -> Option<Self> {
        let len = f.seek(SeekFrom::End(0)).ok()?;
        // The end record sits in the last 64 KB, behind an optional comment.
        let tail_len = len.min(65_557 + 20) as usize;
        let tail = read_at(&mut f, len - tail_len as u64, tail_len)?;
        let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06")?;
        let (mut size, mut start) = (u32_at(&tail, end + 12)? as u64, u32_at(&tail, end + 16)? as u64);
        if start == u32::MAX as u64 || size == u32::MAX as u64 {
            // Zip64: a locator right before it says where the real record is.
            let loc = end.checked_sub(20)?;
            if tail.get(loc..loc + 4)? != b"PK\x06\x07" {
                return None;
            }
            let rec = read_at(&mut f, u64_at(&tail, loc + 8)?, 56)?;
            (size, start) = (u64_at(&rec, 40)?, u64_at(&rec, 48)?);
        }
        if size > MOST_DIRECTORY || start.checked_add(size)? > len {
            return None;
        }
        let dir = read_at(&mut f, start, size as usize)?;
        let (mut entries, mut by_name, mut i) = (Vec::new(), HashMap::new(), 0);
        while dir.get(i..i + 4) == Some(b"PK\x01\x02") && entries.len() < MOST_ENTRIES {
            let (n, extra, comment) = (u16_at(&dir, i + 28)? as usize, u16_at(&dir, i + 30)? as usize, u16_at(&dir, i + 32)? as usize);
            let flags = u16_at(&dir, i + 8)?;
            let mut e = Entry {
                name: name(dir.get(i + 46..i + 46 + n)?),
                at: u32_at(&dir, i + 42)? as u64,
                packed: u32_at(&dir, i + 20)? as u64,
                size: u32_at(&dir, i + 24)? as u64,
                method: u16_at(&dir, i + 10)?,
                locked: flags & 1 != 0,
            };
            // Zip64 keeps the numbers that don't fit in an extra field, in this order.
            let x = dir.get(i + 46 + n..i + 46 + n + extra)?;
            let mut k = 0;
            while let (Some(id), Some(l)) = (u16_at(x, k), u16_at(x, k + 2)) {
                if id == 1 {
                    let mut p = k + 4;
                    for v in [&mut e.size, &mut e.packed, &mut e.at] {
                        if *v == u32::MAX as u64 {
                            *v = u64_at(x, p)?;
                            p += 8;
                        }
                    }
                }
                k += 4 + l as usize;
            }
            if !e.name.ends_with('/') {
                by_name.entry(e.name.to_lowercase()).or_insert(entries.len());
                entries.push(e);
            }
            i += 46 + n + extra + comment;
        }
        Some(Self { file: Mutex::new(Box::new(f)), entries, by_name })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    pub fn size(&self, name: &str) -> u64 {
        self.find(name).map_or(0, |e| e.size)
    }

    fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.get(*self.by_name.get(&name.to_lowercase())?)
    }

    /// A file inside, or None if it is missing, locked, damaged or unreasonably large.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        self.read_up_to(name, MOST)
    }

    /// The same for a file of ours that is larger, and known to be.
    pub fn read_large(&self, name: &str, size: u64) -> Option<Vec<u8>> {
        self.read_up_to(name, size)
    }

    pub fn read_xml(&self, name: &str) -> Option<super::xml::El> {
        self.read_up_to(name, MOST_XML).map(|b| super::xml::parse(&super::book::decode(&b)))
    }

    fn read_up_to(&self, name: &str, most: u64) -> Option<Vec<u8>> {
        let e = self.find(name)?;
        if e.locked || e.packed > most || e.size > most {
            return None;
        }
        let packed = {
            let mut f = self.file.lock().ok()?;
            let head = read_at(&mut **f, e.at, 30)?;
            if &head[..4] != b"PK\x03\x04" {
                return None;
            }
            let skip = 30 + u16_at(&head, 26)? as u64 + u16_at(&head, 28)? as u64;
            read_at(&mut **f, e.at.checked_add(skip)?, e.packed as usize)?
        };
        match e.method {
            0 => Some(packed),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, e.size as usize).ok(),
            _ => None,
        }
    }
}

/// UTF-8, or what Japanese Windows wrote.
pub(super) fn name(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.replace('\\', "/"),
        Err(_) => encoding_rs::SHIFT_JIS.decode_without_bom_handling(b).0.replace('\\', "/"),
    }
}
