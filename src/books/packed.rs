//! Reads comics packed as RAR (CBR) and 7z (CB7). Like zip.rs: they come from anywhere, so nothing they claim
//! about themselves is believed, and nothing is unpacked to disk.
//!
//! In many of them every page depends on those before it. To show page 200, all before it are unpacked too, so
//! these are kept in memory while the comic is open, and there is a limit to how large they may be.

use super::{files, zip};
use crate::words::{key, tr};
use std::{
    collections::HashMap,
    fs::File,
    path::Path,
    sync::{Arc, Mutex},
};

/// One page, unpacked. The same as for a zip.
const MOST: u64 = 64 << 20;
/// All that has to be kept at once.
const MOST_KEPT: u64 = 1 << 30;
const MOST_ENTRIES: usize = 60_000;
const MOST_LIST: u64 = 64 << 20;
/// How far back a packer may point. Unpacking needs as much memory.
const MOST_WINDOW: u64 = 512 << 20;

pub const LOCKED: &str = key("This comic has a password, and Shorui can't open it with one.");
pub const LARGE: &str = key("This comic is too large to unpack. Packed again as CBZ, it can be opened.");

enum Kind {
    Rar(Box<rars::Archive>),
    /// With the file itself, which is read again for every block.
    Seven(Box<sevenz_rust2::Archive>, Mutex<File>),
}

struct Entry {
    name: String,
    /// Which one it is in the archive.
    at: usize,
    /// Those with the same number depend on each other. None: it stands alone.
    group: Option<usize>,
}

pub struct Packed {
    kind: Kind,
    entries: Vec<Entry>,
    by_name: HashMap<String, usize>,
    /// Pages of groups that were unpacked, and the groups that were asked for before.
    kept: Mutex<(HashMap<usize, Arc<Vec<u8>>>, Vec<usize>)>,
}

/// Whether a file begins like one of these. Many a .cbr is really a zip, and the other way round.
pub fn is(start: &[u8]) -> bool {
    start.starts_with(b"Rar!\x1a\x07") || start.starts_with(b"7z\xbc\xaf\x27\x1c")
}

/// Without what could lead somewhere else. It is only a name here, never a file on this PC, but the address of a
/// page is made from it.
fn clean(name: &str) -> String {
    let parts = name.split(['/', '\\']).filter(|p| !p.is_empty() && *p != "." && *p != "..");
    parts.collect::<Vec<_>>().join("/")
}

/// Pages and what describes the comic. The rest isn't unpacked for its own sake.
fn wanted(name: &str) -> bool {
    name.len() < 2000 && (super::book::mime(name).starts_with("image/") || name.to_lowercase().ends_with("comicinfo.xml"))
}

fn reading() -> rars::ArchiveReadOptions<'static> {
    rars::ArchiveReadOptions::default()
        .with_max_header_count(MOST_ENTRIES as u64 + 100)
        .with_max_header_bytes(MOST_LIST)
        .with_max_rar50_dictionary_bytes(MOST_WINDOW)
}

fn why(e: &rars::Error) -> String {
    tr(match e.root_cause().kind() {
        rars::ErrorKind::PasswordRequired | rars::ErrorKind::BadPassword => LOCKED,
        rars::ErrorKind::ResourceLimit => LARGE,
        _ => super::book::DAMAGED,
    })
    .into()
}

impl Packed {
    pub fn open(path: &Path) -> Result<Self, String> {
        let damaged = || tr(super::book::DAMAGED).to_string();
        let mut file = files::open(path).map_err(|_| damaged())?;
        let mut start = [0; 8];
        std::io::Read::read_exact(&mut file, &mut start).map_err(|_| damaged())?;
        if start.starts_with(b"7z") { Self::seven(file) } else { Self::rar(file) }
    }

    fn rar(file: File) -> Result<Self, String> {
        let archive = rars::ArchiveReader::read_reader_with_options(file, reading()).map_err(|e| why(&e))?;
        let solid = archive.is_solid();
        let (mut found, mut locked) = (Vec::new(), false);
        for (at, m) in archive.members().enumerate() {
            let raw = m.meta.name_bytes();
            let name = if m.name_is_unicode() { String::from_utf8_lossy(raw).into_owned() } else { zip::name(raw) };
            if !m.meta.is_directory && !m.meta.is_redirection {
                locked |= m.meta.is_encrypted;
                found.push((name, at, solid.then_some(0), m.meta.unpacked_size));
            }
        }
        Self::of(Kind::Rar(Box::new(archive)), found, locked)
    }

    fn seven(mut file: File) -> Result<Self, String> {
        use sevenz_rust2::{Archive, Error, Password};
        // A tiny file can't claim a gigantic list.
        let len = file.metadata().map_or(0, |m| m.len());
        let most = len.saturating_mul(16).saturating_add(10 << 20).min(MOST_LIST);
        let archive = Archive::read_with_memory_limit(&mut file, &Password::empty(), (most >> 10) as usize).map_err(|e| {
            tr(match e {
                Error::PasswordRequired => LOCKED,
                Error::MaxMemLimited { .. } => LARGE,
                _ => super::book::DAMAGED,
            })
        })?;
        let blocks = &archive.stream_map.file_block_index;
        let mut locked = false;
        let mut found = Vec::new();
        for (at, f) in archive.files.iter().enumerate() {
            if let (true, false, Some(Some(block))) = (f.has_stream, f.is_directory, blocks.get(at)) {
                locked |= archive.is_file_encrypted(at);
                found.push((f.name.clone(), at, Some(*block), f.size));
            }
        }
        Self::of(Kind::Seven(Box::new(archive), Mutex::new(file)), found, locked)
    }

    /// `found`: name, place, group and size of every file.
    fn of(kind: Kind, found: Vec<(String, usize, Option<usize>, u64)>, locked: bool) -> Result<Self, String> {
        if locked {
            return Err(tr(LOCKED).into());
        }
        if found.len() > MOST_ENTRIES {
            return Err(tr(LARGE).into());
        }
        let mut together: HashMap<usize, u64> = HashMap::new();
        let (mut entries, mut by_name) = (Vec::new(), HashMap::new());
        for (name, at, group, size) in found {
            // What isn't wanted is gone through as well.
            if let Some(g) = group {
                let all = together.entry(g).or_default();
                *all = all.saturating_add(size);
            }
            let name = clean(&name);
            if size <= MOST && wanted(&name) && !by_name.contains_key(&name.to_lowercase()) {
                by_name.insert(name.to_lowercase(), entries.len());
                entries.push(Entry { name, at, group });
            }
        }
        if together.values().fold(0u64, |a, b| a.saturating_add(*b)) > MOST_KEPT {
            return Err(tr(LARGE).into());
        }
        Ok(Self { kind, entries, by_name, kept: Mutex::default() })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    /// A file inside, or None if it is missing, damaged or unreasonably large.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let e = self.entries.get(*self.by_name.get(&name.to_lowercase())?)?;
        let Some(group) = e.group else {
            return self.unpack(None, &[e.at]).remove(&e.at);
        };
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = kept.0.get(&e.at) {
            return Some(b.to_vec());
        }
        let again = kept.1.contains(&group);
        // The cover alone is all the shelf wants. Who asks a second time is reading: then all of it at once.
        let last = if again { usize::MAX } else { e.at };
        let all: Vec<usize> = self.entries.iter().filter(|x| x.group == Some(group) && x.at <= last).map(|x| x.at).collect();
        if again && all.iter().filter(|at| **at != e.at).all(|at| kept.0.contains_key(at)) {
            // Everything else is there, so this one is damaged.
            return None;
        }
        kept.1.push(group);
        for (at, bytes) in self.unpack(Some(group), &all) {
            kept.0.insert(at, Arc::new(bytes));
        }
        kept.0.get(&e.at).map(|b| b.to_vec())
    }

    /// These files, by their places. Those behind a damaged one may be missing.
    fn unpack(&self, group: Option<usize>, all: &[usize]) -> HashMap<usize, Vec<u8>> {
        let mut out = HashMap::new();
        match &self.kind {
            Kind::Rar(a) => {
                let options = reading().with_max_member_output_bytes(if group.is_some() { MOST_KEPT } else { MOST }).with_max_total_output_bytes(MOST_KEPT);
                if let Ok(read) = a.read_members_at_with_options(all, options) {
                    out.extend(all.iter().zip(read).filter_map(|(at, b)| Some((*at, b?))));
                } else if all.len() > 1 {
                    // One is damaged. Those before it can still be read.
                    for at in all {
                        let Ok(mut one) = a.read_members_at_with_options(&[*at], options) else { break };
                        out.extend(one.pop().flatten().map(|b| (*at, b)));
                    }
                }
            }
            Kind::Seven(a, file) => {
                let Some(block) = group else { return out };
                let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
                let none = sevenz_rust2::Password::empty();
                let mut at = a.stream_map.block_first_file_index[block];
                let last = all.iter().max().copied().unwrap_or(0);
                let decoder = sevenz_rust2::BlockDecoder::new_with_memory_limit(1, (MOST_WINDOW >> 10) as usize, block, a, &none, &mut *file);
                let _ = decoder.for_each_entries(&mut |f, r| {
                    if all.contains(&at) {
                        let mut bytes = Vec::new();
                        std::io::Read::read_to_end(&mut std::io::Read::take(&mut *r, MOST + 1), &mut bytes)?;
                        if bytes.len() as u64 == f.size {
                            out.insert(at, bytes);
                        }
                    }
                    at += 1;
                    Ok(at <= last)
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        books::book::{self, DAMAGED},
        testing,
    };

    /// A page of a comic: a picture that is only told from the others by its size.
    fn page(n: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(20 + n, 30).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    const INFO: &str = "<ComicInfo><Title>The green lamp</Title><Series>Lamps</Series><Number>3</Number><Manga>YesAndRightToLeft</Manga></ComicInfo>";

    fn rar(solid: bool, all: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut b = rars::Builder::new(rars::ArchiveVersion::Rar50).solid(solid).compression_level(Some(3));
        for (name, bytes) in all {
            b.add_bytes(name.replace('\\', "/").into_bytes(), bytes.clone(), None, None).unwrap();
        }
        b.to_bytes().unwrap()
    }

    fn seven(all: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut w = sevenz_rust2::ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        let entries = all.iter().map(|(n, _)| sevenz_rust2::ArchiveEntry::new_file(n)).collect();
        let readers = all.iter().map(|(_, b)| sevenz_rust2::SourceReader::new(std::io::Cursor::new(b.clone()))).collect();
        w.push_archive_entries(entries, readers).unwrap();
        w.finish().unwrap().into_inner()
    }

    fn file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = testing::folder().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn all() -> Vec<(&'static str, Vec<u8>)> {
        vec![("Lamps\\p10.png", page(10)), ("Lamps/p2.png", page(2)), ("notes.txt", vec![b'x'; 5000]), ("Lamps/p1.png", page(1)), ("ComicInfo.xml", INFO.into())]
    }

    #[test]
    fn comics_open_like_a_cbz() {
        let made = [("solid.cbr", rar(true, &all())), ("each.cbr", rar(false, &all())), ("one.cb7", seven(&all())), ("wrong-name.cbz", rar(false, &all()))];
        for (name, bytes) in made {
            let b = book::open(&file(name, &bytes)).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!((b.meta.title.as_str(), b.meta.number, b.rtl), ("The green lamp", 3.0, true), "{name}");
            let pages: Vec<_> = b.spine.iter().map(|c| c.href.as_str()).collect();
            assert_eq!(pages, ["Lamps/p1.png", "Lamps/p2.png", "Lamps/p10.png"], "{name}");
            // In any order, and twice.
            for n in [10, 1, 2, 10] {
                let got = b.source.get(&format!("Lamps/p{n}.png")).unwrap_or_else(|| panic!("{name}: page {n}"));
                assert!(got.bytes == page(n) && got.mime == "image/png", "{name}: page {n}");
            }
            assert!(b.source.get("notes.txt").is_none() && b.source.get("Lamps/p3.png").is_none());
        }
    }

    /// A zip that calls itself RAR is opened, too.
    #[test]
    fn a_zip_with_the_wrong_name_opens() {
        let mut out = crate::convert::to_book::Pack::new(std::io::Cursor::new(Vec::new()));
        out.add("1.png", &page(1), false).unwrap();
        let path = file("zip.cbr", &out.finish().unwrap().into_inner());
        assert_eq!(book::open(&path).unwrap().spine.len(), 1);
    }

    #[test]
    fn odd_names_stay_harmless() {
        let odd = [("../../up.png", page(1)), ("C:/Windows/win.png", page(2)), ("/root.png", page(3)), ("a/./b/../c.png", page(4)), ("UP.png", page(5))];
        let b = book::open(&file("odd.cb7", &seven(&odd))).unwrap();
        let mut names: Vec<_> = b.spine.iter().map(|c| c.href.as_str()).collect();
        names.sort();
        // The second "up" has the name of the first.
        assert_eq!(names, ["C:/Windows/win.png", "a/b/c.png", "root.png", "up.png"]);
        assert!(b.source.get("up.png").unwrap().bytes == page(1));
    }

    #[test]
    fn half_a_file_is_refused_or_shows_what_is_there() {
        for (name, whole) in [("half.cbr", rar(true, &all())), ("half.cb7", seven(&all()))] {
            let half = &whole[..whole.len() / 2];
            match book::open(&file(name, half)) {
                Err(e) => assert_eq!(e, DAMAGED),
                Ok(b) => assert!(b.spine.iter().any(|c| b.source.get(&c.href).is_none())),
            }
            assert_eq!(book::open(&file(name, &whole[..6])).err().unwrap(), DAMAGED);
        }
    }

    /// Little in the file, a lot unpacked.
    #[test]
    fn a_bomb_is_not_unpacked() {
        let huge = ("big.png", vec![0; MOST as usize + 1]);
        let p = file("bomb.cbr", &rar(false, &[huge.clone(), ("1.png", page(1))]));
        assert!(p.metadata().unwrap().len() < 1 << 20);
        let b = book::open(&p).unwrap();
        assert_eq!(b.spine.len(), 1);
        assert!(b.source.get("big.png").is_none());
        let entry = |size| ("p.png".to_string(), 0, Some(0), size);
        let none = || Kind::Rar(Box::new(rars::ArchiveReader::read_owned(rar(true, &[("1.png", page(1))])).unwrap()));
        assert_eq!(Packed::of(none(), (0..40).map(|_| entry(MOST)).collect(), false).err().unwrap(), LARGE);
        assert_eq!(Packed::of(none(), vec![entry(u64::MAX), entry(u64::MAX)], false).err().unwrap(), LARGE);
        assert_eq!(Packed::of(none(), vec![entry(1)], true).err().unwrap(), LOCKED);
    }
}
