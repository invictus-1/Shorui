//! What undo keeps of whole documents. Two states of a document are nearly the same bytes, so the parts they share are
//! kept once: forty steps in a file of 100 MB need little more than the file once, not forty times.

use std::{
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    hash::Hasher,
    sync::{Arc, Mutex, Weak},
};

/// Parts end where their last bytes happen to say so, not at fixed places: after something was put in or taken out, the
/// ones behind it are still the same. Between these sizes, and about 64 KB as a rule.
const LEAST: usize = 16 << 10;
const MOST: usize = 256 << 10;
const RULE: u64 = (1 << 16) - 1;

/// Every part some snapshot has, by a number made from its bytes.
static PARTS: Mutex<Option<HashMap<u64, Vec<Weak<[u8]>>>>> = Mutex::new(None);

pub struct Snapshot(Vec<Arc<[u8]>>);

impl Snapshot {
    pub fn of(bytes: &[u8]) -> Self {
        let mut held = PARTS.lock().unwrap_or_else(|e| e.into_inner());
        let all = held.get_or_insert_default();
        all.retain(|_, v| {
            v.retain(|p| p.strong_count() > 0);
            !v.is_empty()
        });
        let mut parts = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            let (part, after) = rest.split_at(end(rest));
            rest = after;
            let mut h = DefaultHasher::new();
            h.write(part);
            let same = all.entry(h.finish()).or_default();
            // The number only says where to look: the bytes have to be the same.
            let known = same.iter().filter_map(Weak::upgrade).find(|p| **p == *part);
            parts.push(known.unwrap_or_else(|| {
                let new: Arc<[u8]> = part.into();
                same.push(Arc::downgrade(&new));
                new
            }));
        }
        Self(parts)
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.0.concat()
    }

    /// The memory these take together, shared parts counted once.
    pub fn together<'a>(all: impl IntoIterator<Item = &'a Snapshot>) -> usize {
        let mut seen = HashSet::new();
        all.into_iter().flat_map(|s| &s.0).filter(|p| seen.insert(p.as_ptr())).map(|p| p.len()).sum()
    }
}

/// Where the first part of these bytes ends.
fn end(b: &[u8]) -> usize {
    let mut roll = 0u64;
    for (k, &c) in b.iter().enumerate().take(MOST).skip(LEAST - 64) {
        // Only the last 64 bytes are left in it.
        roll = (roll << 1).wrapping_add((u64::from(c) + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        if k >= LEAST && roll >> 40 & RULE == 0 {
            return k + 1;
        }
    }
    b.len().min(MOST)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes without a pattern.
    fn noise(len: usize, mut seed: u64) -> Vec<u8> {
        (0..len).map(|_| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed as u8 }).collect()
    }

    #[test]
    fn what_is_shared_is_kept_once() {
        let first = noise(8 << 20, 7);
        let mut second = first.clone();
        second.splice(3_000_000..3_000_500, noise(90_000, 9));
        let mut third = second.clone();
        third.drain(100..200_000);
        let all = [&first, &second, &third].map(|b| Snapshot::of(b));
        assert!(all[0].bytes() == first && all[1].bytes() == second && all[2].bytes() == third);
        let kept = Snapshot::together(&all);
        assert!(kept < first.len() + (2 << 20), "{kept}");
        assert_eq!(Snapshot::of(&[]).bytes(), Vec::<u8>::new());
        assert_eq!(Snapshot::of(&[7; 100]).bytes(), [7; 100]);
    }
}
