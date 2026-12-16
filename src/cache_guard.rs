//! One scan cache file at a time. Neither a folder name nor its age proves ownership.
use std::{fs,io::Read,path::Path,os::windows::{fs::{MetadataExt,OpenOptionsExt},io::AsRawHandle}};
use windows::Win32::{Foundation::HANDLE,Storage::FileSystem::{
    FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FileDispositionInfo, SetFileInformationByHandle}};

fn ordinary(p: &Path) -> bool {
    p.is_absolute() && p.ancestors().all(|d| fs::symlink_metadata(d)
        .is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0))
}

pub fn scan_name(path: &Path) -> bool {
    let Some((id,end)) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.split_once('-')) else { return false };
    matches!(end,"windows.bin"|"latin.bin"|"cjk.bin") && id.len()==32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_scan(b: &[u8]) -> bool {
    let Some(mut tail) = b.strip_prefix(b"SHOCR01\n") else { return false };
    if tail.is_empty() { return false; }
    while !tail.is_empty() {
        if tail.len()<8 { return false; }
        let n = u32::from_le_bytes(tail[4..8].try_into().unwrap()) as usize;
        if n > (tail.len()-8)/20 { return false; }
        tail = &tail[8+n*20..];
    }
    true
}

pub fn remove_scan(path: &Path) -> bool {
    if !scan_name(path) || !path.parent().is_some_and(ordinary) { return false; }
    let Ok(f) = fs::File::options().access_mode(0x80010000).share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path) else { return false };
    let Ok(m) = f.metadata() else { return false };
    if !m.is_file() || m.file_attributes() & 0x400 != 0 || m.len() > (32<<20) { return false; }
    let mut bytes = Vec::new();
    if (&f).take(m.len()+1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 != m.len()
        || !valid_scan(&bytes) || !path.parent().is_some_and(ordinary) { return false; }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: mark the exclusive handle we just validated. Both values outlive the call.
    unsafe { SetFileInformationByHandle(HANDLE(f.as_raw_handle()), FileDispositionInfo,
        (&info as *const FILE_DISPOSITION_INFO).cast(), size_of::<FILE_DISPOSITION_INFO>() as u32) }.is_ok()
}

#[test]
fn only_complete_scan_records() {
    assert!(scan_name(Path::new(&format!("{}-windows.bin","f".repeat(32)))));
    assert!(!scan_name(Path::new("my-notes.bin")));
    assert!(!scan_name(Path::new(&format!("{}-windows.bin.old","f".repeat(32)))));
    assert!(valid_scan(b"SHOCR01\n\0\0\0\0\0\0\0\0"));
    assert!(!valid_scan(b"SHOCR01\n\0\0\0\0\x01\0\0\0"));
    assert!(!valid_scan(b"something else"));
}
