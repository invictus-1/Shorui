//! One scan cache file at a time. Neither a folder name nor its age proves ownership.
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FileDispositionInfo, SetFileInformationByHandle},
};

/// Shorui's own folder and the one in it (`ocr-cache`, `ocr`, `books`) are real folders, not links. The folders
/// above them may be links: a profile moved to another drive is still the user's own.
fn ordinary(p: &Path) -> bool {
    p.is_absolute()
        && p.ancestors().take(2).all(|d| fs::symlink_metadata(d).is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0))
}

/// The engines text is kept from, as its file says it. An old name stays here for as long as someone may have it.
pub const READ_BY: &[&str] = &["windows", "windows2", "latin", "cjk", "korean", "cyrillic", "large"];

pub fn scan_name(path: &Path) -> bool {
    let Some((id, end)) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.split_once('-')) else {
        return false;
    };
    end.strip_suffix(".bin").is_some_and(|by| READ_BY.contains(&by)) && id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A scan cache as `ocr::cache_store` writes it: the mark, then one record for each page (its number, how many
/// characters, and 20 bytes for each). Read record by record, so the file of a big book is no trouble. The
/// last record may have been cut short by a crash: the reader stops there too (`ocr::cache_load`).
fn valid_scan(f: &mut (impl Read + Seek), len: u64) -> bool {
    let mut mark = [0u8; 8];
    if f.read_exact(&mut mark).is_err() || &mark != b"SHOCR01\n" || len <= 8 {
        return false;
    }
    let mut at = 8u64;
    while at + 8 <= len {
        let mut head = [0u8; 8];
        if f.seek(SeekFrom::Start(at)).is_err() || f.read_exact(&mut head).is_err() {
            return false;
        }
        at += 8 + u64::from(u32::from_le_bytes(head[4..8].try_into().unwrap())) * 20;
    }
    true
}

pub fn remove_scan(path: &Path) -> bool {
    if !scan_name(path) || !path.parent().is_some_and(ordinary) {
        return false;
    }
    let Ok(_held) = hold_chain(path.parent().unwrap()) else {
        return false;
    };
    let Ok(f) = fs::File::options()
        .access_mode(0x80010000)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    else {
        return false;
    };
    let Ok(m) = f.metadata() else { return false };
    if !m.is_file() || m.file_attributes() & 0x400 != 0 || !valid_scan(&mut &f, m.len()) || !path.parent().is_some_and(ordinary) {
        return false;
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: mark the exclusive handle we just validated. Both values outlive the call.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(f.as_raw_handle()),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .is_ok()
}

// Individual entries in the authenticated archives of ocr-models-1 and ocr-models-2 (`tools/ocr-packs.py` prints the second).
// When a pack changes, add its entries from the release owner's verified inventory and keep the old ones:
// users who installed the old pack still have those files, and removal must know them.
pub const MODELS: &[(&str, &str, u64, &str)] = &[
    (
        "shorui-ocr-cjk-1.zip",
        "MODELS-cjk.txt",
        365,
        "786c452c0c7147bc803a493f8e881accdd6b75cff4ee573407d27407b1800e88",
    ),
    (
        "shorui-ocr-cjk-1.zip",
        "rec-cjk.onnx",
        16557298,
        "0030c6b05fbe29b07a93701503938d637efe7423325e2efb2bd7c8f220d40a8d",
    ),
    (
        "shorui-ocr-cjk-1.zip",
        "rec-cjk.txt",
        74011,
        "17665d27ed39f0deb82007859992d626d3105d0ee4578c120b7c72138dc04d05",
    ),
    (
        "shorui-ocr-latin-1.zip",
        "MODELS-latin.txt",
        371,
        "5d32e62bac81d84c5ad0a35e006c5b83ca9282ccd0f6b8a911feb1479781f9d6",
    ),
    (
        "shorui-ocr-latin-1.zip",
        "rec-latin.onnx",
        8064539,
        "995b0f5f28d2073896a78c03b5b863eae6af3744bafa0245b8522beea6994927",
    ),
    (
        "shorui-ocr-latin-1.zip",
        "rec-latin.txt",
        2615,
        "c3ab00106e4a4d151a8575b1129b91901a68a35b79a81fd63faab00418b87d75",
    ),
    (
        "shorui-ocr-runtime-1.zip",
        "det.onnx",
        4819576,
        "d5de5df358366210d16419b9636a2fc1efa5d7a20688f38a7869ec7b1a4f4f7d",
    ),
    (
        "shorui-ocr-runtime-1.zip",
        "DirectML.dll",
        18527776,
        "9c9e6d822561c6c41b90e6994b3e8857cf1d66dbfb1e0c4c799c7c89b4e92da1",
    ),
    (
        "shorui-ocr-runtime-1.zip",
        "LICENSE-DirectML.txt",
        10439,
        "a05138e3a085ff60a44881eedfa58dccb03ecc1d7b1f6ae888418e8c2fec4b8d",
    ),
    (
        "shorui-ocr-runtime-1.zip",
        "LICENSE-onnxruntime.txt",
        1094,
        "c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674",
    ),
    (
        "shorui-ocr-runtime-1.zip",
        "MODELS-runtime.txt",
        365,
        "276576fc26aaba120604a3ca7a6d2b0b505a4c53fb393ad15ef968233a148457",
    ),
    (
        "shorui-ocr-runtime-1.zip",
        "NOTICES-DirectML.txt",
        4577,
        "2c95795c13ff48a58b6ed916f37901c23d964b5d9d601af422f17ad2172e7950",
    ),
    (
        "shorui-ocr-runtime-1.zip",
        "NOTICES-onnxruntime.txt",
        331175,
        "fb0af774b4d7cffc5b9d046f2aaeade2f37df2f80abf8033c95dfffcc77a8866",
    ),
    (
        "shorui-ocr-runtime-1.zip",
        "onnxruntime.dll",
        17328152,
        "e7eedec6a6f26dc39dc948276a75ef6d2bee3fff944d874ceed0bbd3b97bff40",
    ),
    (
        "shorui-ocr-korean-1.zip",
        "LICENSE-korean.txt",
        9723,
        "62c7a1e35f56406896d7aa7ca52d0cc0d272ac022b5d2796e7d6905db8a3636a",
    ),
    (
        "shorui-ocr-korean-1.zip",
        "MODELS-korean.txt",
        343,
        "f7a49150265550d04e4e5a126bd4926fb172e8b4fc8810aa40500c5e6ddfa4fb",
    ),
    (
        "shorui-ocr-korean-1.zip",
        "rec-korean.onnx",
        13418787,
        "92f0b7785e64fc9090106a241cf4c1eb97472824558272751b88a2a4476d3a08",
    ),
    (
        "shorui-ocr-korean-1.zip",
        "rec-korean.txt",
        47450,
        "a7872c929cd25cf615cdfea08579cf800db1943900fe683468df4dcff6f848bb",
    ),
    (
        "shorui-ocr-cyrillic-1.zip",
        "LICENSE-cyrillic.txt",
        9723,
        "62c7a1e35f56406896d7aa7ca52d0cc0d272ac022b5d2796e7d6905db8a3636a",
    ),
    (
        "shorui-ocr-cyrillic-1.zip",
        "MODELS-cyrillic.txt",
        349,
        "c47af2f0450cd57842f6ad4eabe0364c0e75e58b60a819d2ba36dacb0daf73ab",
    ),
    (
        "shorui-ocr-cyrillic-1.zip",
        "rec-cyrillic.onnx",
        8048799,
        "5371ee1ddaa7983cc62d0818d99e982b6804638c85e4f960d59a574094e172e5",
    ),
    (
        "shorui-ocr-cyrillic-1.zip",
        "rec-cyrillic.txt",
        2780,
        "2de016b31edd687acfc1bf72170f4feff9f0c4893edac87cef30b2c5a82443ec",
    ),
    (
        "shorui-ocr-large-1.zip",
        "LICENSE-large.txt",
        9723,
        "62c7a1e35f56406896d7aa7ca52d0cc0d272ac022b5d2796e7d6905db8a3636a",
    ),
    (
        "shorui-ocr-large-1.zip",
        "MODELS-large.txt",
        360,
        "756ee762500d2382957862f20ed694c299f54f024812d0fe3aa02f6e403e2be0",
    ),
    (
        "shorui-ocr-large-1.zip",
        "det-large.onnx",
        88116791,
        "10803475a591f7dc623e24670fb5752ec94d39a1f8cf069aac1b6f0ce19cfc85",
    ),
    (
        "shorui-ocr-large-1.zip",
        "rec-large.onnx",
        84503027,
        "d9dc333c9c7b042c6dffb8e33d72b6f65c9c1d463d0a3c2f78174fea55e94752",
    ),
    (
        "shorui-ocr-large-1.zip",
        "rec-large.txt",
        74011,
        "17665d27ed39f0deb82007859992d626d3105d0ee4578c120b7c72138dc04d05",
    ),
    // Printed by `tools/dictionary-pack.py`. They lie in a folder of their own. The older ones stay in this list, so
    // they go on working until a newer one is there, and can be taken away.
    (
        "shorui-dictionary-ja-1.zip",
        "JMDICT-LICENCE-1.txt",
        1206,
        "be8fdd03e7b5f86a8b396cdce26c744c198c3226e031f55c6c82e0bdb6f80ce5",
    ),
    (
        "shorui-dictionary-ja-1.zip",
        "jmdict-1.bin",
        12830396,
        "b54ede96534ed402b2465d9198b28c97063a83d718571b8ad95793de98ccb491",
    ),
];

const MARKS: &[(&str, &str)] = &[
    (
        "shorui-ocr-runtime-1.zip.ok",
        "e248c6ce0e66e3286d88162e6afceda8045dbaf98e5699ff0119ceb51d9ac59f",
    ),
    (
        "shorui-ocr-latin-1.zip.ok",
        "ff4f900ead85b0fe4738fafc2450a29304fd483564d856f1ecfe0f72d6f6721c",
    ),
    (
        "shorui-ocr-cjk-1.zip.ok",
        "06d5ece3af670c07c8990e80283fe8dba35fbedeea7a46b280f9d4bd6a15f1fd",
    ),
    (
        "shorui-ocr-korean-1.zip.ok",
        "380b9fd366bb1254e085fc2639952696edfb5f2cc595e988aa4f4669f0c62105",
    ),
    (
        "shorui-ocr-cyrillic-1.zip.ok",
        "d89801b9e30794501fd4d48af4514c1b972c9e7aaa5de4f37a8c46b5e330531c",
    ),
    (
        "shorui-ocr-large-1.zip.ok",
        "6e99b0dfd69a30c7c13a78f05b292ce2bdf9e95bb65074184594ab343d9eb5ca",
    ),
    (
        "shorui-dictionary-ja-1.zip.ok",
        "35a4ba9ce43b423b25d806ae3361492f19fdcbfb042264e801fe8a84f8e631f0",
    ),
    ("shorui-ocr.pending", "Shorui verified OCR removal v1"),
];

type Model = (&'static str, &'static str, u64, &'static str);

/// Packs a test made up: their files, and their marks.
#[cfg(test)]
#[allow(dead_code)]
pub static MADE_UP: std::sync::Mutex<(Vec<Model>, Vec<(&str, &str)>)> = std::sync::Mutex::new((Vec::new(), Vec::new()));

/// Every file there is a pack for.
pub fn models() -> impl Iterator<Item = Model> {
    #[cfg(test)]
    let made_up = MADE_UP.lock().unwrap().0.clone();
    #[cfg(not(test))]
    let made_up = [];
    MODELS.iter().copied().chain(made_up)
}

/// Every note that a pack is there, without the one about a removal.
fn marks() -> impl Iterator<Item = (&'static str, &'static str)> {
    #[cfg(test)]
    let made_up = MADE_UP.lock().unwrap().1.clone();
    #[cfg(not(test))]
    let made_up = [];
    MARKS[..MARKS.len() - 1].iter().copied().chain(made_up)
}

#[cfg(test)]
#[allow(dead_code)]
pub fn known_mark(name: &str, sha256: &str) -> bool {
    MARKS.contains(&(name, sha256))
}

/// Opens `dir` and every folder above it. `dir` and the one above it (Shorui's own) must be real folders, not
/// links; higher up a link is fine (a profile moved to another drive).
pub fn hold_chain(dir: &Path) -> std::io::Result<Vec<fs::File>> {
    if !dir.is_absolute() || dir.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let all: Vec<_> = dir.ancestors().collect::<Vec<_>>().into_iter().rev().collect();
    let own = all.len().saturating_sub(2);
    all.into_iter()
        .enumerate()
        .map(|(i, p)| {
            let f = fs::File::options()
                .access_mode(0x80)
                .share_mode(3)
                .custom_flags(0x0220_0000)
                .open(p)?;
            let a = f.metadata()?.file_attributes();
            if a & 0x10 == 0 || (i >= own && a & 0x400 != 0) {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            Ok(f)
        })
        .collect()
}

/// The note that a removal is to be finished, as Shorui writes it. One cut short by a crash is still Shorui's.
pub fn pending_note(data: &[u8]) -> bool {
    let full = MARKS.last().unwrap().1.as_bytes();
    data.len() <= full.len() && full.starts_with(data)
}

fn matches_engine(name: &str, data: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    marks().any(|(n, s)| n == name && data == s.as_bytes())
        || (name == MARKS.last().unwrap().0 && pending_note(data))
        || models()
            .any(|(_, n, len, hash)| n == name && len == data.len() as u64 && format!("{:x}", Sha256::digest(data)) == hash)
}

/// What versions before 1.5.0 could leave there: an empty note "remove", and a download that wasn't finished.
fn old_leftover(name: &str, data: &[u8]) -> bool {
    match name.strip_suffix(".part") {
        Some(zip) => models().any(|m| m.0 == zip) && b"PK\x03\x04".starts_with(&data[..data.len().min(4)]),
        None => name == "remove" && data.is_empty(),
    }
}

/// Why a file of the engine stayed.
#[derive(Debug, PartialEq)]
enum Kept {
    /// It isn't there.
    Absent,
    /// It isn't one of ours, or couldn't be read: it stays for good.
    Other,
    /// Ours, but in use (a loaded DLL can be opened, but not deleted): it goes at the next start.
    Busy,
}

/// No recursion, globbing or reading unlisted files. A changed pack isn't ours to discard.
fn discard(dir: &Path, name: &str) -> Result<(), Kept> {
    let busy = |e: &std::io::Error| if matches!(e.raw_os_error(), Some(32 | 33)) { Kept::Busy } else if e.kind() == std::io::ErrorKind::NotFound { Kept::Absent } else { Kept::Other };
    let f = fs::File::options()
        .access_mode(0x80010000)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(dir.join(name))
        .map_err(|e| busy(&e))?;
    let m = f.metadata().map_err(|_| Kept::Other)?;
    let largest = models().map(|m| m.2).max().unwrap_or(0);
    if m.file_attributes() & 0x400 != 0 || !m.is_file() || m.len() > largest {
        return Err(Kept::Other);
    }
    let mut data = Vec::new();
    (&f).take(m.len() + 1).read_to_end(&mut data).map_err(|_| Kept::Other)?;
    if !matches_engine(name, &data) && !old_leftover(name, &data) {
        return Err(Kept::Other);
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the parent chain, exclusive file and disposition remain live throughout.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(f.as_raw_handle()),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    // It is ours (checked above), so whatever stops it now (error 5 for a loaded DLL) is a try for later.
    .map_err(|_| Kept::Busy)
}

/// Whether every file of this pack is, byte for byte, what was put there. It reads all of them: up to half a second.
#[allow(dead_code)]
pub fn sound(dir: &Path, pack: &str) -> bool {
    use sha2::{Digest, Sha256};
    models().filter(|m| m.0 == pack).all(|(_, name, len, hash)| {
        let Ok(f) = fs::File::options().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(dir.join(name)) else { return false };
        if !f.metadata().is_ok_and(|m| m.is_file() && m.len() == len) {
            return false;
        }
        let (mut f, mut sum, mut part) = (f.take(len + 1), Sha256::new(), vec![0; 1 << 20]);
        loop {
            match f.read(&mut part) {
                Ok(0) => return format!("{:x}", sum.finalize()) == hash,
                Ok(n) => sum.update(&part[..n]),
                Err(_) => return false,
            }
        }
    })
}

/// Takes away the files of this pack that aren't any more what was put there: so it can be put there again, or go as a
/// whole. Only in a folder with the pack's mark, by their names, and none that is larger than it was: a file that
/// changed on the disk under its mark was ours. A mark that is damaged itself, but as long as one, goes too.
pub fn clear_damaged(dir: &Path, pack: &str) {
    use sha2::{Digest, Sha256};
    let mark = format!("{pack}.ok");
    let Some((_, sum)) = marks().find(|m| m.0 == mark) else { return };
    let Ok(_held) = hold_chain(dir) else { return };
    if !dir.join(&mark).symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == sum.len() as u64) {
        return;
    }
    // The mark last, as the others need it.
    for (name, len, hash) in models().filter(|m| m.0 == pack).map(|m| (m.1, m.2, Some(m.3))).chain([(mark.as_str(), sum.len() as u64, None)]) {
        let Ok(f) = fs::File::options().access_mode(0x80010000).share_mode(0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(dir.join(name)) else { continue };
        if !f.metadata().is_ok_and(|m| m.is_file() && m.file_attributes() & 0x400 == 0 && m.len() <= len) {
            continue;
        }
        let mut data = Vec::new();
        // One that can't be read to its end is damaged, too. Another pack's file of the same name isn't.
        if (&f).take(len + 1).read_to_end(&mut data).is_ok() && (hash.is_some_and(|h| format!("{:x}", Sha256::digest(&data)) == h) || matches_engine(name, &data)) {
            continue;
        }
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the parent chain, exclusive file and disposition remain live throughout.
        let _ = unsafe {
            SetFileInformationByHandle(HANDLE(f.as_raw_handle()), FileDispositionInfo, (&info as *const FILE_DISPOSITION_INFO).cast(), size_of::<FILE_DISPOSITION_INFO>() as u32)
        };
    }
}

/// Takes one pack away, when a newer one took its place. What is in use now stays, and goes the next time.
#[allow(dead_code)]
pub fn retire(dir: &Path, pack: &str) {
    clear_damaged(dir, pack);
    let Ok(_held) = hold_chain(dir) else { return };
    let shared = |name: &str| models().any(|m| m.1 == name && m.0 != pack);
    let left = models().filter(|m| m.0 == pack && !shared(m.1)).filter(|m| !matches!(discard(dir, m.1), Ok(()) | Err(Kept::Absent))).count();
    // The mark stays with what is left, or nobody would look for it again.
    if left == 0 {
        let _ = discard(dir, &format!("{pack}.ok"));
    }
}

/// Only retry locked candidates on the next app start. Never trust the old empty 'remove' flag.
pub fn engines(dir: &Path, retry: bool) -> bool {
    use std::io::Write;
    let Ok(_held) = hold_chain(dir) else { return false };
    let (flag, text) = MARKS.last().copied().unwrap();
    let mut busy = false;
    // Files that were damaged under their mark are ours, too.
    for (mark, _) in marks() {
        clear_damaged(dir, mark.trim_end_matches(".ok"));
    }
    for name in marks().map(|m| m.0).chain(models().map(|m| m.1)) {
        busy |= discard(dir, name) == Err(Kept::Busy);
    }
    let _ = discard(dir, "remove");
    for (mark, _) in marks() {
        let _ = discard(dir, &mark.replace(".ok", ".part"));
    }
    if retry && busy {
        // Written whole or not at all, beside the old one if there is one: a note cut short is still taken.
        let _ = discard(dir, flag);
        if let Ok(mut f) = fs::File::create_new(dir.join(flag)) {
            let _ = f.write_all(text.as_bytes());
        }
    } else if !matches!(discard(dir, flag), Ok(()) | Err(Kept::Absent)) {
        return false;
    }
    fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none())
}

#[test]
fn the_engine_inventory_is_exact() {
    assert!(MODELS.len() >= 14);
    for &(pack, name, len, digest) in MODELS {
        assert_eq!(Path::new(name).components().count(), 1);
        assert!(len > 0 && len <= 90 << 20 && digest.len() == 64);
        // Once in each pack. A newer pack may have a file of the same name: both stay known.
        assert_eq!(MODELS.iter().filter(|m| m.0 == pack && m.1.eq_ignore_ascii_case(name)).count(), 1);
    }
    let flag = MARKS.last().unwrap();
    assert!(matches_engine(flag.0, flag.1.as_bytes()) && matches_engine(flag.0, b"") && matches_engine(flag.0, b"Shorui verified"));
    assert!(!matches_engine(flag.0, b"Something else"));
    let (name, hash) = MARKS[0];
    assert!(matches_engine(name, hash.as_bytes()));
    assert!(!matches_engine(name, &[b'0'; 64]));
    assert!(!matches_engine(&format!("{name}.old"), hash.as_bytes()));
    assert!(!matches_engine("MODELS-cjk.txt", &[b'x'; 365]));
    assert!(!matches_engine("remove", b""));
}

#[test]
fn what_old_versions_left_goes_too() {
    let root = std::env::temp_dir().join(format!("shorui-old-engine-{}", std::process::id()));
    let dir = root.join("Shorui").join("ocr");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("remove"), "").unwrap();
    fs::write(dir.join("shorui-ocr-latin-1.zip.part"), b"PK\x03\x04half").unwrap();
    fs::write(dir.join("shorui-ocr-cjk-1.zip.part"), b"").unwrap();
    assert!(engines(&dir, false));
    // Only as Shorui wrote them.
    fs::write(dir.join("remove"), "mine").unwrap();
    fs::write(dir.join("shorui-ocr-latin-1.zip.part"), b"mine").unwrap();
    fs::write(dir.join("photos.zip.part"), b"PK\x03\x04").unwrap();
    assert!(!engines(&dir, false));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn only_complete_scan_records() {
    assert!(scan_name(Path::new(&format!("{}-windows.bin", "f".repeat(32)))));
    assert!(!scan_name(Path::new("my-notes.bin")));
    assert!(!scan_name(Path::new(&format!("{}-windows.bin.old", "f".repeat(32)))));
    let check = |b: &[u8]| valid_scan(&mut std::io::Cursor::new(b), b.len() as u64);
    assert!(check(b"SHOCR01\n\0\0\0\0\0\0\0\0"));
    // A last record cut short by a crash, as the reader takes it.
    assert!(check(b"SHOCR01\n\0\0\0\0\x01\0\0\0"));
    assert!(check(b"SHOCR01\n\0\0\0\0\0\0\0\0\x01\0\0"));
    assert!(!check(b"SHOCR01\n"));
    assert!(!check(b"something else"));
    // A big book: many records, well over the old 32 MiB, read header by header.
    let mut big = b"SHOCR01\n".to_vec();
    for page in 0..40u32 {
        big.extend_from_slice(&page.to_le_bytes());
        big.extend_from_slice(&50_000u32.to_le_bytes());
        big.resize(big.len() + 50_000 * 20, 0);
    }
    assert!(big.len() > 32 << 20 && check(&big));
}
