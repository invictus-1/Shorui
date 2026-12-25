//! Reads the pack that `tools/dictionary-pack.py` makes. It is checked against its checksum before it gets here;
//! still, nothing it says about itself is believed: every length and place is checked, and what doesn't fit is None.
//!
//! `v` is a number in 7-bit pieces, a text is `v` bytes of UTF-8, and a list is `v` numbers.
//! - `SHJMD01\n`, the day of the word list (10 letters) and 2 empty bytes
//! - six u32: letters of the longest word, short names, entries, entries in a block, blocks of entries, blocks of words
//! - the short names, each with what it means; the first word of each block of words
//! - where each block of entries begins and the last ends (u32), the same for the words, then the blocks (deflate)
//!
//! A block of entries has them one after the other, each after its length: the written forms, the readings (each: 1 =
//! only to be found, 2 = unusual, 4 = not for the written forms; how common, 0 to 100; the text; and a reading's list
//! of written forms it is for, if not all), the meanings (kinds, notes, and the forms and readings they are for, all
//! lists; a remark; the meanings, one on a line).
//! A block of words has them in the order of their bytes, each: how many bytes are the same as in the one before, the
//! others as a text, and the list of its entries, each as the distance from the one before.

use std::{collections::HashMap, ops::Range};

const MAGIC: &[u8] = b"SHJMD01\n";
/// The file, a block of it unpacked, and the entries of one word.
pub const MOST: u64 = 32 << 20;
const MOST_BLOCK: usize = 4 << 20;
const MOST_OF_ONE: usize = 2_000;
const MOST_BLOCKS: usize = 100_000;

/// What is still to be read.
struct Cut<'a>(&'a [u8]);

impl<'a> Cut<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.bytes(1)?[0])
    }

    fn u32(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?) as usize)
    }

    fn number(&mut self) -> Option<usize> {
        let mut n = 0;
        for k in 0..4 {
            let b = self.byte()? as usize;
            n |= (b & 127) << (7 * k);
            if b < 128 {
                return Some(n);
            }
        }
        None
    }

    fn piece(&mut self) -> Option<&'a [u8]> {
        let n = self.number()?;
        self.bytes(n)
    }

    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.piece()?.to_vec()).ok()
    }

    /// How many there are of something that takes a byte or more: no more than what is left.
    fn many(&mut self) -> Option<usize> {
        self.number().filter(|n| *n <= self.0.len())
    }

    fn list(&mut self) -> Option<Vec<usize>> {
        (0..self.many()?).map(|_| self.number()).collect()
    }

    /// `n` numbers that never go down, and `most` at the end.
    fn places(&mut self, n: usize) -> Option<Vec<usize>> {
        let all: Vec<_> = self.bytes(n.checked_mul(4)?)?.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b) as usize).collect();
        (all.first() == Some(&0) && all.is_sorted()).then_some(all)
    }
}

/// One way to write or say a word.
pub struct Form {
    pub text: String,
    /// Only there to be found, not to be shown.
    pub hidden: bool,
    pub odd: bool,
    /// A reading that isn't one of the written forms.
    pub alone: bool,
    pub common: u8,
    /// The written forms a reading is for, or none for all of them.
    pub only: Vec<usize>,
}

pub struct Meaning {
    /// Places in [`Pack::names`].
    pub kinds: Vec<usize>,
    pub notes: Vec<usize>,
    /// The written forms and readings it is for, or none for all of them.
    pub written: Vec<usize>,
    pub said: Vec<usize>,
    pub remark: String,
    pub text: Vec<String>,
}

pub struct Entry {
    pub written: Vec<Form>,
    pub said: Vec<Form>,
    pub meanings: Vec<Meaning>,
}

pub struct Pack {
    /// The short names of kinds and notes, and what they mean.
    pub names: Vec<(String, String)>,
    /// Letters of the longest word.
    pub longest: usize,
    data: Vec<u8>,
    entries: usize,
    in_block: usize,
    firsts: Vec<Vec<u8>>,
    /// Where the blocks are in `data`.
    entry_blocks: Vec<Range<usize>>,
    word_blocks: Vec<Range<usize>>,
}

impl Pack {
    pub fn of(data: Vec<u8>) -> Option<Self> {
        if data.len() as u64 > MOST {
            return None;
        }
        let mut c = Cut(data.strip_prefix(MAGIC)?);
        // The day of the word list.
        c.bytes(12)?;
        let [longest, names, entries, in_block, entry_blocks, word_blocks] = [c.u32()?, c.u32()?, c.u32()?, c.u32()?, c.u32()?, c.u32()?];
        if longest == 0 || longest > 200 || names > 5_000 || entry_blocks > MOST_BLOCKS || word_blocks > MOST_BLOCKS || in_block == 0 || entries.div_ceil(in_block) != entry_blocks {
            return None;
        }
        let names = (0..names).map(|_| Some((c.text()?, c.text()?))).collect::<Option<_>>()?;
        let firsts: Vec<_> = (0..word_blocks).map(|_| c.piece().map(<[u8]>::to_vec)).collect::<Option<_>>()?;
        let (a, b) = (c.places(entry_blocks + 1)?, c.places(word_blocks + 1)?);
        let start = data.len() - c.0.len();
        let middle = start + a[entry_blocks];
        if !firsts.is_sorted() || middle.checked_add(b[word_blocks])? != data.len() {
            return None;
        }
        let ranges = |at: &[usize], from: usize| at.windows(2).map(|w| from + w[0]..from + w[1]).collect::<Vec<_>>();
        let (entry_blocks, word_blocks) = (ranges(&a, start), ranges(&b, middle));
        Some(Self { names, longest, entries, in_block, firsts, entry_blocks, word_blocks, data })
    }

    fn unpacked(&self, at: &Range<usize>) -> Option<Vec<u8>> {
        miniz_oxide::inflate::decompress_to_vec_with_limit(&self.data[at.clone()], MOST_BLOCK).ok()
    }

    /// How long the blocks of entries and of words are, all together.
    #[cfg(test)]
    pub fn lengths(&self) -> (usize, usize) {
        let all = |r: &[Range<usize>]| r.iter().map(Range::len).sum();
        (all(&self.entry_blocks), all(&self.word_blocks))
    }

    /// Bytes it takes in memory.
    #[cfg(test)]
    pub fn size(&self) -> usize {
        let places = (self.entry_blocks.capacity() + self.word_blocks.capacity()) * size_of::<Range<usize>>();
        self.data.capacity() + places + self.firsts.iter().map(|f| f.capacity() + 24).sum::<usize>() + self.names.iter().map(|n| n.0.capacity() + n.1.capacity() + 48).sum::<usize>()
    }

    fn entry(&self, c: &mut Cut) -> Option<Entry> {
        let form = |c: &mut Cut| {
            let (how, common) = (c.byte()?, c.byte()?);
            Some(Form { text: c.text()?, hidden: how & 1 != 0, odd: how & 2 != 0, alone: how & 4 != 0, common: common.min(100), only: Vec::new() })
        };
        let written: Vec<_> = (0..c.many()?).map(|_| form(c)).collect::<Option<_>>()?;
        let within = |all: Vec<usize>, n: usize| all.iter().all(|i| *i < n).then_some(all);
        let said: Vec<_> = (0..c.many()?).map(|_| form(c).and_then(|f| Some(Form { only: within(c.list()?, written.len())?, ..f }))).collect::<Option<_>>()?;
        let meaning = |c: &mut Cut| {
            Some(Meaning {
                kinds: within(c.list()?, self.names.len())?,
                notes: within(c.list()?, self.names.len())?,
                written: within(c.list()?, written.len())?,
                said: within(c.list()?, said.len())?,
                remark: c.text()?,
                text: c.text()?.split('\n').map(str::to_string).collect(),
            })
        };
        let meanings: Vec<_> = (0..c.many()?).map(|_| meaning(c)).collect::<Option<_>>()?;
        (!said.is_empty() && !meanings.is_empty()).then_some(Entry { written, said, meanings })
    }
}

/// Looks things up in a pack, and keeps what it unpacked for them as long as it is there.
pub struct Reader<'a> {
    pack: &'a Pack,
    words: HashMap<usize, Vec<u8>>,
}

impl<'a> Reader<'a> {
    pub fn of(pack: &'a Pack) -> Self {
        Self { pack, words: HashMap::new() }
    }

    /// The numbers of the entries for a word, as `folded` gives it. None: the pack is damaged.
    pub fn find(&mut self, word: &str) -> Option<Vec<usize>> {
        let word = word.as_bytes();
        let n = self.pack.firsts.partition_point(|f| f.as_slice() <= word);
        let Some(n) = n.checked_sub(1) else { return Some(Vec::new()) };
        if !self.words.contains_key(&n) {
            self.words.insert(n, self.pack.unpacked(&self.pack.word_blocks[n])?);
        }
        let mut c = Cut(&self.words[&n]);
        let mut now = Vec::new();
        while !c.0.is_empty() {
            let same = c.number()?;
            if same > now.len() {
                return None;
            }
            now.truncate(same);
            now.extend_from_slice(c.piece()?);
            match now.as_slice().cmp(word) {
                std::cmp::Ordering::Less => (0..c.many()?).try_for_each(|_| c.number().map(drop))?,
                std::cmp::Ordering::Greater => break,
                std::cmp::Ordering::Equal => {
                    let mut at = 0;
                    let all: Vec<_> = c.list()?.into_iter().map(|d| {
                        at += d;
                        at
                    }).collect();
                    return (all.len() <= MOST_OF_ONE && all.iter().all(|i| *i < self.pack.entries)).then_some(all);
                }
            }
        }
        Some(Vec::new())
    }

    /// These entries, which are in the order of their numbers.
    pub fn entries(&self, numbers: &[usize]) -> Option<Vec<Entry>> {
        let mut out = Vec::with_capacity(numbers.len());
        for some in numbers.chunk_by(|a, b| a / self.pack.in_block == b / self.pack.in_block) {
            let block = self.pack.unpacked(self.pack.entry_blocks.get(some[0] / self.pack.in_block)?)?;
            let (mut c, mut at) = (Cut(&block), 0);
            for n in some.iter().map(|n| n % self.pack.in_block) {
                while at < n {
                    c.piece()?;
                    at += 1;
                }
                out.push(self.pack.entry(&mut Cut(c.piece()?))?);
                at += 1;
            }
        }
        Some(out)
    }
}

/// One width, one way to write each letter: ｶﾞ and か with a loose ゛ are が, and the look-alikes some PDFs have for
/// 日 and 一 are the real ones. Windows knows them all.
pub fn plain(s: &str) -> String {
    #[link(name = "normaliz", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NormalizeString(form: i32, from: *const u16, from_len: i32, to: *mut u16, to_len: i32) -> i32;
    }
    const KC: i32 = 5;
    let from: Vec<u16> = s.encode_utf16().collect();
    // One letter becomes 18 at most.
    let mut to = vec![0u16; from.len().saturating_mul(18).min(1 << 16)];
    if from.is_empty() || from.len() > 1 << 12 {
        return s.into();
    }
    // SAFETY: both are as long as is said, and Windows writes no further.
    let n = unsafe { NormalizeString(KC, from.as_ptr(), from.len() as i32, to.as_mut_ptr(), to.len() as i32) };
    usize::try_from(n).ok().filter(|n| *n > 0).and_then(|n| String::from_utf16(to.get(..n)?).ok()).unwrap_or_else(|| s.into())
}

/// How a word is looked up: katakana as hiragana, small letters. The same as `folded` in tools/dictionary-pack.py, for
/// a text `plain` has been over. One letter stays one letter.
pub fn folded(c: char) -> char {
    match c {
        'ァ'..='ヶ' | 'ヽ' | 'ヾ' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        c => c.to_lowercase().next().unwrap_or(c),
    }
}
