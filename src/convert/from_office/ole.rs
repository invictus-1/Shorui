//! The container of Office 97 to 2003: a small file system in a file.

use crate::convert::doc::Meta;
use std::collections::HashSet;

pub const MAGIC: [u8; 4] = [0xd0, 0xcf, 0x11, 0xe0];

pub struct Ole {
    bytes: Vec<u8>,
    sector: usize,
    fat: Vec<u32>,
    small_fat: Vec<u32>,
    small: Vec<u8>,
    /// Streams shorter than this are kept with the small ones.
    cutoff: usize,
    /// Name, first sector and length of what isn't in a folder.
    files: Vec<(String, u32, usize)>,
}

pub fn n16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

pub fn n32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// Up to `most` letters of two bytes.
pub fn wide(b: &[u8], most: usize) -> String {
    let v: Vec<u16> = b.chunks_exact(2).take(most).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&v)
}

/// Follows a chain of sectors. One that runs in circles is cut off when it's longer than the file.
fn chain(data: &[u8], first: usize, size: usize, fat: &[u32], from: u32, most: usize) -> Vec<u8> {
    let (mut out, mut at) = (Vec::new(), from);
    for _ in 0..data.len() / size + 1 {
        let start = (at as usize).saturating_mul(size).saturating_add(first);
        if at >= 0xffff_fff0 || out.len() >= most || start >= data.len() {
            break;
        }
        out.extend_from_slice(&data[start..(start + size).min(data.len())]);
        let Some(next) = fat.get(at as usize) else { break };
        at = *next;
    }
    out.truncate(most);
    out
}

fn numbers(b: &[u8]) -> Vec<u32> {
    b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

impl Ole {
    pub fn open(bytes: Vec<u8>) -> Option<Self> {
        if !bytes.starts_with(&MAGIC) {
            return None;
        }
        let sector = 1usize << n16(&bytes, 30).filter(|s| matches!(s, 9 | 12))?;
        // Where the table of all sectors is: the first 109 parts in the head, the rest in a chain.
        let mut places = numbers(bytes.get(76..512)?);
        let (mut at, most) = (n32(&bytes, 68)?, bytes.len() / sector + 1);
        for _ in 0..most {
            let start = (at as usize).saturating_add(1).saturating_mul(sector);
            let Some(b) = bytes.get(start..start.saturating_add(sector)).filter(|_| at < 0xffff_fff0 && places.len() < most + 200) else { break };
            let mut v = numbers(b);
            at = v.pop()?;
            places.append(&mut v);
        }
        let mut fat = Vec::new();
        for p in places.into_iter().filter(|p| *p < 0xffff_fff0).take(most) {
            let start = (p as usize).saturating_add(1).saturating_mul(sector);
            let Some(b) = bytes.get(start..start.saturating_add(sector).min(bytes.len())) else { break };
            fat.append(&mut numbers(b));
            if fat.len() > most {
                break;
            }
        }
        let get = |from, len| chain(&bytes, sector, sector, &fat, from, len);
        let dir = get(n32(&bytes, 48)?, 64 << 20);
        let small_fat = numbers(&get(n32(&bytes, 60)?, usize::MAX));
        let entry = |i: u32| dir.get((i as usize).checked_mul(128)?..)?.get(..128);
        let root = entry(0)?;
        let small = get(n32(root, 116)?, n32(root, 120)? as usize);
        let (mut files, mut seen, mut next) = (Vec::new(), HashSet::new(), vec![n32(root, 76)?]);
        while let Some(i) = next.pop() {
            let Some(e) = entry(i).filter(|_| seen.insert(i)) else { continue };
            next.extend([n32(e, 68)?, n32(e, 72)?]);
            if e[66] == 2 || e[66] == 1 {
                let letters = (n16(e, 64)? as usize / 2).saturating_sub(1);
                let len = if e[66] == 2 { n32(e, 120)? as usize } else { 0 };
                files.push((wide(&e[..64], letters), n32(e, 116)?, len));
            }
        }
        let cutoff = n32(&bytes, 56)? as usize;
        Some(Self { sector, fat, small_fat, small, cutoff, files, bytes })
    }

    pub fn has(&self, name: &str) -> bool {
        self.files.iter().any(|f| f.0.eq_ignore_ascii_case(name))
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (_, from, len) = self.files.iter().find(|f| f.0.eq_ignore_ascii_case(name))?;
        Some(if *len < self.cutoff { chain(&self.small, 0, 64, &self.small_fat, *from, *len) } else { chain(&self.bytes, self.sector, self.sector, &self.fat, *from, *len) })
    }

    /// Title and author.
    pub fn about(&self, meta: &mut Meta) -> Option<()> {
        let b = self.read("\u{5}SummaryInformation")?;
        let b = b.get(n32(&b, 44)? as usize..)?;
        let find = |id: u32| (0..n32(b, 4)?.min(200) as usize).find(|i| n32(b, 8 + i * 8) == Some(id)).and_then(|i| b.get(n32(b, 12 + i * 8)? as usize..));
        let page = find(1).and_then(|p| n16(p, 4)).unwrap_or(1252);
        let text = |id: u32| {
            let p = find(id)?;
            let len = (n32(p, 4)? as usize).min(2000);
            let s = match n32(p, 0)? {
                31 => wide(p.get(8..)?, len),
                30 if page == 1200 => wide(p.get(8..)?, len / 2),
                30 => crate::convert::from_text::encoding(page as i32).decode_without_bom_handling(p.get(8..8 + len)?).0.into_owned(),
                _ => return None,
            };
            Some(s.trim_end_matches('\0').split('\0').next().unwrap_or("").trim().to_string())
        };
        meta.title = text(2).unwrap_or_default();
        meta.author = text(4).unwrap_or_default();
        Some(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Builds one with all streams in large sectors.
    pub fn made(files: &[(&str, &[u8])]) -> Vec<u8> {
        let (mut body, mut fat): (Vec<u8>, Vec<u32>) = (Vec::new(), Vec::new());
        let mut dir = vec![0u8; 128 * (files.len() + 1).next_multiple_of(4)];
        let entry = |dir: &mut [u8], i: usize, name: &str, kind: u8, links: [u32; 3], from: u32, len: u32| {
            let e = &mut dir[i * 128..][..128];
            name.encode_utf16().enumerate().for_each(|(k, c)| e[k * 2..k * 2 + 2].copy_from_slice(&c.to_le_bytes()));
            e[64..66].copy_from_slice(&(name.encode_utf16().count() as u16 * 2 + 2).to_le_bytes());
            e[66] = kind;
            for (k, n) in links.into_iter().enumerate() {
                e[68 + k * 4..][..4].copy_from_slice(&n.to_le_bytes());
            }
            e[116..120].copy_from_slice(&from.to_le_bytes());
            e[120..124].copy_from_slice(&len.to_le_bytes());
        };
        const NONE: u32 = u32::MAX;
        entry(&mut dir, 0, "Root Entry", 5, [NONE, NONE, 1], 0xffff_fffe, 0);
        let mut add = |b: &[u8]| {
            let from = fat.len() as u32;
            body.extend(b);
            body.resize(body.len().next_multiple_of(512), 0);
            while fat.len() < body.len() / 512 {
                fat.push(fat.len() as u32 + 1);
            }
            *fat.last_mut().unwrap() = 0xffff_fffe;
            from
        };
        for (i, (name, b)) in files.iter().enumerate() {
            let from = add(b);
            entry(&mut dir, i + 1, name, 2, [NONE, if i + 1 < files.len() { i as u32 + 2 } else { NONE }, NONE], from, b.len() as u32);
        }
        let dir_at = add(&dir);
        assert!(fat.len() < 127);
        let fat_at = fat.len() as u32;
        fat.push(0xffff_fffd);
        fat.resize(128, NONE);
        let mut head = vec![0u8; 512];
        head[..8].copy_from_slice(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]);
        (head[30], head[32]) = (9, 6);
        for (at, n) in [(44, 1), (48, dir_at), (60, 0xffff_fffe), (68, 0xffff_fffe), (76, fat_at)] {
            head[at..at + 4].copy_from_slice(&n.to_le_bytes());
        }
        head[80..].fill(0xff);
        head.extend(body);
        head.extend(fat.iter().flat_map(|n| n.to_le_bytes()));
        head
    }

    #[test]
    fn streams() {
        let long = vec![7u8; 1300];
        let b = made(&[("One", b"abc"), ("Two", &long)]);
        let o = Ole::open(b.clone()).unwrap();
        assert_eq!((o.read("one").unwrap(), o.read("Two").unwrap() == long, o.read("Three")), (b"abc".to_vec(), true, None));
        // Every sector leads to itself, or to somewhere far away.
        for to in [0u32, 1, 2, 0x7fff_ffff] {
            let mut bad = b.clone();
            let at = bad.len() - 512;
            bad[at..].chunks_exact_mut(4).for_each(|c| c.copy_from_slice(&to.to_le_bytes()));
            if let Some(o) = Ole::open(bad) {
                assert!(o.read("Two").is_none_or(|t| t.len() <= 1300));
            }
        }
        for n in [0, 4, 100, 512, 600, 1500] {
            if let Some(o) = Ole::open(b[..n].to_vec()) {
                o.read("One");
            }
        }
    }
}
