//! One scan cache file at a time. Neither a folder name nor its age proves ownership.
use std::{
    fs,
    io::Read,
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

fn ordinary(p: &Path) -> bool {
    p.is_absolute()
        && p.ancestors()
            .all(|d| fs::symlink_metadata(d).is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0))
}

pub fn scan_name(path: &Path) -> bool {
    let Some((id, end)) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.split_once('-')) else {
        return false;
    };
    matches!(end, "windows.bin" | "latin.bin" | "cjk.bin") && id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_scan(b: &[u8]) -> bool {
    let Some(mut tail) = b.strip_prefix(b"SHOCR01\n") else {
        return false;
    };
    if tail.is_empty() {
        return false;
    }
    while !tail.is_empty() {
        if tail.len() < 8 {
            return false;
        }
        let n = u32::from_le_bytes(tail[4..8].try_into().unwrap()) as usize;
        if n > (tail.len() - 8) / 20 {
            return false;
        }
        tail = &tail[8 + n * 20..];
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
    if !m.is_file() || m.file_attributes() & 0x400 != 0 || m.len() > (32 << 20) {
        return false;
    }
    let mut bytes = Vec::new();
    if (&f).take(m.len() + 1).read_to_end(&mut bytes).is_err()
        || bytes.len() as u64 != m.len()
        || !valid_scan(&bytes)
        || !path.parent().is_some_and(ordinary)
    {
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

// Individual entries in the three authenticated ocr-models-1 archives.
// Refresh from the release owner's verified inventory whenever a pack changes.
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
    ("shorui-ocr.pending", "Shorui verified OCR removal v1"),
];

pub fn hold_chain(dir: &Path) -> std::io::Result<Vec<fs::File>> {
    if !dir.is_absolute() || dir.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    dir.ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|p| {
            let f = fs::File::options()
                .access_mode(0x80)
                .share_mode(3)
                .custom_flags(0x0220_0000)
                .open(p)?;
            if f.metadata()?.file_attributes() & 0x410 != 0x10 {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            Ok(f)
        })
        .collect()
}

fn matches_engine(name: &str, data: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    MARKS.iter().any(|&(n, s)| n == name && data == s.as_bytes())
        || MODELS
            .iter()
            .any(|&(_, n, len, hash)| n == name && len == data.len() as u64 && format!("{:x}", Sha256::digest(data)) == hash)
}

/// No recursion, globbing or reading unlisted files. A changed pack isn't ours to discard.
fn discard(dir: &Path, name: &str) -> std::io::Result<()> {
    let f = fs::File::options()
        .access_mode(0x80010000)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(dir.join(name))?;
    let m = f.metadata()?;
    if m.file_attributes() & 0x400 != 0 || !m.is_file() || m.len() > (24 << 20) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut data = Vec::new();
    (&f).take(m.len() + 1).read_to_end(&mut data)?;
    if !matches_engine(name, &data) {
        return Err(std::io::ErrorKind::InvalidData.into());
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
    }?;
    Ok(())
}

/// Only retry locked candidates on the next app start. Never trust the old empty 'remove' flag.
pub fn engines(dir: &Path, retry: bool) -> bool {
    use std::io::{ErrorKind, Write};
    let Ok(_held) = hold_chain(dir) else { return false };
    let (flag, text) = MARKS.last().copied().unwrap();
    let mut busy = false;
    for name in MARKS[..3].iter().map(|m| m.0).chain(MODELS.iter().map(|m| m.1)) {
        if let Err(e) = discard(dir, name) {
            busy |= matches!(e.raw_os_error(), Some(32 | 33));
        }
    }
    if retry && busy {
        if let Ok(mut f) = fs::File::create_new(dir.join(flag)) {
            let _ = f.write_all(text.as_bytes());
        }
    } else if let Err(e) = discard(dir, flag) {
        if e.kind() != ErrorKind::NotFound {
            return false;
        }
    }
    fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none())
}

#[test]
fn the_engine_inventory_is_exact() {
    assert_eq!(MODELS.len(), 14);
    for &(_, name, len, digest) in MODELS {
        assert_eq!(Path::new(name).components().count(), 1);
        assert!(len > 0 && len <= 24 << 20 && digest.len() == 64);
        assert_eq!(MODELS.iter().filter(|m| m.1.eq_ignore_ascii_case(name)).count(), 1);
    }
    let (name, hash) = MARKS[0];
    assert!(matches_engine(name, hash.as_bytes()));
    assert!(!matches_engine(name, &[b'0'; 64]));
    assert!(!matches_engine(&format!("{name}.old"), hash.as_bytes()));
    assert!(!matches_engine("MODELS-cjk.txt", &[b'x'; 365]));
    assert!(!matches_engine("remove", b""));
}

#[test]
fn only_complete_scan_records() {
    assert!(scan_name(Path::new(&format!("{}-windows.bin", "f".repeat(32)))));
    assert!(!scan_name(Path::new("my-notes.bin")));
    assert!(!scan_name(Path::new(&format!("{}-windows.bin.old", "f".repeat(32)))));
    assert!(valid_scan(b"SHOCR01\n\0\0\0\0\0\0\0\0"));
    assert!(!valid_scan(b"SHOCR01\n\0\0\0\0\x01\0\0\0"));
    assert!(!valid_scan(b"something else"));
}
