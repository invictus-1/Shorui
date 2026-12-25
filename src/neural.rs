//! Neural OCR: PP-OCRv5 "mobile" detection and recognition models run by ONNX Runtime.
//!
//! Nothing here is shipped with Shorui. When the user turns the engine on, the runtime and the
//! models are downloaded once from this project's GitHub releases, checked against the SHA-256
//! hashes below, and unpacked into `%LOCALAPPDATA%\Shorui\ocr`. ONNX Runtime is the DirectML
//! build: it runs on the graphics card when there is a DirectX 12 one, and on the processor
//! otherwise. Its telemetry is switched off.
//!
//! Pipeline, per page:
//! 1. Detection finds text lines as a probability map. Each connected region becomes a line box,
//!    turned to follow the line, so slightly skewed scans are read straight.
//! 2. Each line is sampled out along its box at 48 px high and recognised in batches of similar
//!    widths. CTC decoding also says where in the line each character was seen, which gives every
//!    character its own box rather than splitting a word's box evenly.

use crate::words::{fill, key, tr};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Mutex, OnceLock},
};

use ort::{
    ep,
    environment::Environment,
    logging::LogLevel,
    session::{Session, builder::GraphOptimizationLevel},
    value::Tensor,
};
use sha2::{Digest, Sha256};
use shorui_problems::{Detail, Problem, note, quietly};

use crate::{
    ocr::{Engine, Kind, Lines},
    render::cjk,
};

/// Detection input is limited to this many pixels on its longer side.
const DET_MAX: u32 = 2048;
/// The same for the large finder. It reads no worse for it, and takes 3 GB of memory on the processor instead of 5.
const DET_LARGE: u32 = 1536;
/// Recognition input height, fixed by the model.
const REC_H: usize = 48;
const REC_MAX_W: usize = 3200;
/// The recognisers look at a line every 8 pixels, so in a line of narrow letters some fall between two looks, and in a
/// long one they lose their way, however good the scan is. Where a letter has less than this many pixels, or the line
/// has more than `LONGEST`, it is read again: in parts no longer than that, stretched by `WIDER`. What comes out
/// counts if the recogniser is surer of it. On made-up pages of 8 points that took French from 94 to 100 of 100
/// letters, Czech from 93 to 99.7 and English with the large models from 44 to 100 (`languages_read` in
/// render_scans_tests.rs).
const CROWDED: f32 = 18.0;
const LONGEST: usize = 1200;
const WIDER: f32 = 1.5;
const SURER: f32 = 1.03;
/// Lines the recogniser is less sure of than this are dropped as noise.
const MIN_SCORE: f32 = 0.5;

// ------------------------------------------------------------------ downloads

/// One downloadable zip.
pub struct Pack {
    pub file: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
    /// The release it is in. A release once made stays as it is, so what someone has downloaded goes on being right.
    pub release: &'static str,
}

/// ONNX Runtime (DirectML build), DirectML and the detection model. Needed by every language.
pub const RUNTIME: Pack = Pack {
    file: "shorui-ocr-runtime-1.zip",
    sha256: "e248c6ce0e66e3286d88162e6afceda8045dbaf98e5699ff0119ceb51d9ac59f",
    bytes: 20050561,
    release: FIRST,
};
pub const LATIN: Pack = Pack {
    file: "shorui-ocr-latin-1.zip",
    sha256: "ff4f900ead85b0fe4738fafc2450a29304fd483564d856f1ecfe0f72d6f6721c",
    bytes: 7326903,
    release: FIRST,
};
pub const CJK: Pack = Pack {
    file: "shorui-ocr-cjk-1.zip",
    sha256: "06d5ece3af670c07c8990e80283fe8dba35fbedeea7a46b280f9d4bd6a15f1fd",
    bytes: 14085403,
    release: FIRST,
};
pub const KOREAN: Pack = Pack {
    file: "shorui-ocr-korean-1.zip",
    sha256: "380b9fd366bb1254e085fc2639952696edfb5f2cc595e988aa4f4669f0c62105",
    bytes: 8331564,
    release: SECOND,
};
pub const CYRILLIC: Pack = Pack {
    file: "shorui-ocr-cyrillic-1.zip",
    sha256: "d89801b9e30794501fd4d48af4514c1b972c9e7aaa5de4f37a8c46b5e330531c",
    bytes: 7353160,
    release: SECOND,
};
pub const LARGE: Pack = Pack {
    file: "shorui-ocr-large-1.zip",
    sha256: "6e99b0dfd69a30c7c13a78f05b292ce2bdf9e95bb65074184594ab343d9eb5ca",
    bytes: 155632309,
    release: SECOND,
};
/// A Japanese dictionary, made by `tools/dictionary-pack.py`.
pub struct Edition {
    pub pack: Pack,
    /// The file in it that is read.
    pub file: &'static str,
    /// The day of its word list.
    pub made: &'static str,
}

/// The newest first: that is the one to download. The older ones stay in this list and in `cache_guard`: who has one of
/// them goes on with it, and is offered the newest. They have a folder of their own (`dictionary.rs`).
pub const DICTIONARIES: &[Edition] = &[Edition {
    pack: Pack {
        file: "shorui-dictionary-ja-1.zip",
        sha256: "35a4ba9ce43b423b25d806ae3361492f19fdcbfb042264e801fe8a84f8e631f0",
        bytes: 12824947,
        release: SECOND,
    },
    file: "jmdict-1.bin",
    made: "2026-12-25",
}];
const FIRST: &str = "ocr-models-1";
const SECOND: &str = "ocr-models-2";

/// A neural engine to choose in Settings. One more is one more entry here, at the end, and its files in
/// `cache_guard` (`READ_BY`, `MODELS` and `MARKS`): a test says what is missing. ROADMAP.md has where models come from.
pub struct Reader {
    /// Its name in the settings and the cache. The recogniser is `rec-<key>.onnx`, its letters are in `rec-<key>.txt`.
    pub key: &'static str,
    /// Its button.
    pub name: &'static str,
    /// What it says of itself, on the graphics card and on the processor.
    on_card: &'static str,
    on_processor: &'static str,
    pack: Pack,
    /// What finds the lines. A pack with a larger one brings it along under another name.
    finder: &'static str,
    /// How many pixels of the longer side of a page that is shown.
    sees: u32,
}

pub const READERS: &[Reader] = &[
    Reader {
        key: "latin",
        name: key("Neural: Latin"),
        on_card: key("Neural OCR for Latin-script languages, running on the graphics card."),
        on_processor: key("Neural OCR for Latin-script languages, running on the processor."),
        pack: LATIN,
        finder: "det.onnx",
        sees: DET_MAX,
    },
    Reader {
        key: "cjk",
        name: key("Neural: Chinese & Japanese"),
        on_card: key("Neural OCR for Chinese, Japanese and English, running on the graphics card."),
        on_processor: key("Neural OCR for Chinese, Japanese and English, running on the processor."),
        pack: CJK,
        finder: "det.onnx",
        sees: DET_MAX,
    },
    Reader {
        key: "korean",
        name: key("Neural: Korean"),
        on_card: key("Neural OCR for Korean and English, running on the graphics card."),
        on_processor: key("Neural OCR for Korean and English, running on the processor."),
        pack: KOREAN,
        finder: "det.onnx",
        sees: DET_MAX,
    },
    Reader {
        key: "cyrillic",
        name: key("Neural: Cyrillic"),
        on_card: key("Neural OCR for Cyrillic-script languages, running on the graphics card."),
        on_processor: key("Neural OCR for Cyrillic-script languages, running on the processor."),
        pack: CYRILLIC,
        finder: "det.onnx",
        sees: DET_MAX,
    },
    Reader {
        key: "large",
        name: key("Neural: Large, Chinese & Japanese"),
        on_card: key("Neural OCR for Chinese, Japanese and English with the large models, running on the graphics card."),
        on_processor: key("Neural OCR for Chinese, Japanese and English with the large models, running on the processor."),
        pack: LARGE,
        finder: "det-large.onnx",
        sees: DET_LARGE,
    },
];

fn reader(kind: Kind) -> Option<&'static Reader> {
    match kind {
        Kind::Windows => None,
        Kind::Neural(n) => READERS.get(n as usize),
    }
}

pub fn packs(kind: Kind) -> Vec<&'static Pack> {
    reader(kind).map_or(Vec::new(), |r| vec![&RUNTIME, &r.pack])
}

/// Everything an engine loads is in the list of known files, or it could neither be put there nor removed.
#[test]
fn every_reader_has_its_files() {
    use crate::cache_guard::{MODELS, known_mark};
    for (n, r) in READERS.iter().enumerate() {
        let packs = packs(Kind::Neural(n as u8));
        let has = |name: &str| MODELS.iter().any(|m| m.1 == name && packs.iter().any(|p| p.file == m.0));
        for name in [r.finder, &format!("rec-{}.onnx", r.key), &format!("rec-{}.txt", r.key), "onnxruntime.dll"] {
            assert!(has(name), "{}: no pack of it has {name}", r.key);
        }
        assert!(packs.iter().all(|p| known_mark(&format!("{}.ok", p.file), p.sha256)), "{}", r.key);
        assert_eq!(READERS.iter().filter(|o| o.key == r.key).count(), 1);
    }
}

pub fn dir() -> PathBuf {
    crate::ocr::data_dir().join("ocr")
}

/// Packs that were found damaged since Shorui started, by their folder.
static DAMAGED: Mutex<Vec<(PathBuf, &'static str)>> = Mutex::new(Vec::new());

pub fn is_damaged(dir: &Path, p: &Pack) -> bool {
    DAMAGED.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|d| d.0 == dir && d.1 == p.file)
}

pub fn set_damaged(dir: &Path, p: &Pack, yes: bool) {
    let mut all = DAMAGED.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|d| d.0 != dir || d.1 != p.file);
    if yes {
        all.push((dir.to_path_buf(), p.file));
    }
}

/// Its mark, and every one of its files there at its size: a file an antivirus took, or one cut short, makes it
/// download again instead of an engine that can never start. (Sizes only: this is asked while Settings is drawn. One
/// that was found damaged when it was to be used isn't whole either.)
pub fn pack_whole(dir: &Path, p: &Pack) -> bool {
    !is_damaged(dir, p)
        && std::fs::read_to_string(dir.join(format!("{}.ok", p.file))).is_ok_and(|s| s.trim() == p.sha256)
        && crate::cache_guard::models().filter(|m| m.0 == p.file).all(|(_, name, size, _)| {
            dir.join(name).symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == size)
        })
}

#[test]
fn a_pack_with_a_file_missing_is_downloaded_again() {
    let dir = std::env::temp_dir().join(format!("scan-pack-{}", std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(format!("{}.ok", LATIN.file)), LATIN.sha256).unwrap();
    let files: Vec<_> = crate::cache_guard::MODELS.iter().filter(|m| m.0 == LATIN.file).collect();
    assert!(!files.is_empty());
    for (_, name, size, _) in &files {
        std::fs::File::create(dir.join(name)).unwrap().set_len(*size).unwrap();
    }
    assert!(pack_whole(&dir, &LATIN));
    std::fs::File::options().write(true).open(dir.join(files[0].1)).unwrap().set_len(files[0].2 - 1).unwrap();
    assert!(!pack_whole(&dir, &LATIN));
    std::fs::remove_file(dir.join(files[0].1)).unwrap();
    assert!(!pack_whole(&dir, &LATIN));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Damaged, but as long as before: it isn't started, and the settings offer to download it again.
#[test]
fn a_damaged_engine_is_found_out() {
    let dir = crate::testing::folder().join("damaged-engine");
    std::fs::create_dir_all(&dir).unwrap();
    let latin = Kind::from_key("latin").unwrap();
    for p in packs(latin) {
        std::fs::write(dir.join(format!("{}.ok", p.file)), p.sha256).unwrap();
        for m in crate::cache_guard::models().filter(|m| m.0 == p.file) {
            std::fs::File::create(dir.join(m.1)).unwrap().set_len(m.2).unwrap();
        }
    }
    assert!(packs(latin).iter().all(|p| pack_whole(&dir, p)));
    let why = Neural::load(&dir, latin).err().unwrap();
    assert!(why.contains("damaged"), "{why}");
    assert!(!packs(latin).iter().any(|p| pack_whole(&dir, p)));
}

/// By a click it comes again, also if nobody noticed before. The same with the mark damaged.
#[test]
fn a_damaged_pack_is_fetched_again() {
    use crate::dictionary::made;
    let (dir, from) = (crate::testing::folder().join("damaged-pack"), crate::testing::folder().join("damaged-pack-server"));
    let p: &'static Pack = &Box::leak(Box::new(made::edition("engine", "", b"a made-up engine"))).pack;
    std::fs::create_dir_all(&from).unwrap();
    std::fs::write(from.join(p.file), made::packed("jmdict-engine.bin", b"a made-up engine")).unwrap();
    let here = format!("file:///{}/", from.display().to_string().replace('\\', "/"));
    let (tx, rx) = std::sync::mpsc::channel();
    let get = || fetch(&dir, Some(&here), vec![p], [Problem::ReaderDownload, Problem::ReaderDamaged, Problem::ReaderSave], &tx, &egui::Context::default());
    let (file, mark) = (dir.join("jmdict-engine.bin"), dir.join(format!("{}.ok", p.file)));
    get().unwrap();
    for damaged in [&file, &mark] {
        let whole = std::fs::read(damaged).unwrap();
        std::fs::write(damaged, vec![b'x'; whole.len()]).unwrap();
        get().unwrap();
        assert_eq!(std::fs::read(damaged).unwrap(), whole);
        assert!(pack_whole(&dir, p) && rx.try_iter().count() > 0);
    }
    // Whole, it isn't fetched once more.
    get().unwrap();
    assert_eq!(rx.try_iter().count(), 0);
    // Under its mark a damaged one is taken away, too. Without the mark it could be anybody's.
    std::fs::write(&file, vec![b'x'; 16]).unwrap();
    assert!(crate::cache_guard::engines(&dir, false));
    std::fs::write(&file, vec![b'x'; 16]).unwrap();
    assert!(get().is_err() && !crate::cache_guard::engines(&dir, false) && file.exists());
}

pub fn installed(kind: Kind) -> bool {
    packs(kind).into_iter().all(|p| pack_whole(&dir(), p))
}

/// Bytes still to download before `kind` can run.
pub fn download_size(kind: Kind) -> u64 {
    packs(kind).into_iter().filter(|p| !pack_whole(&dir(), p)).map(|p| p.bytes).sum()
}

pub enum Progress {
    Bytes { done: u64, total: u64 },
    Done(Kind),
    Dictionary,
    Failed(String),
}

fn put_once(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    use std::{
        fs::File,
        io::Write,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };
    let path = dir.join(name);
    // Marks the file open through `f` for deletion when it closes: a file of ours that was only half written.
    let drop_ours = |f: &File| {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::{FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle}};
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the handle and the info both live through the call.
        let _ = unsafe { SetFileInformationByHandle(HANDLE(f.as_raw_handle()), FileDispositionInfo, (&info as *const FILE_DISPOSITION_INFO).cast(), size_of::<FILE_DISPOSITION_INFO>() as u32) };
    };
    // GENERIC_WRITE and DELETE: what this writes, it can take away again through the same handle.
    let create = || File::options().write(true).create_new(true).access_mode(0x4000_0000 | 0x0001_0000).open(&path);
    match create() {
        Ok(mut f) => f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| {
            // A full disk, say: what was written is ours and goes, so the next try starts clean.
            drop_ours(&f);
            e.to_string()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let file = File::options()
                .access_mode(0x8000_0000 | 0x0001_0000)
                .share_mode(1)
                .custom_flags(0x0020_0000)
                .open(&path)
                .map_err(|e| e.to_string())?;
            let m = file.metadata().map_err(|e| e.to_string())?;
            let mut prior = Vec::new();
            if m.file_attributes() & 0x400 != 0 || !m.is_file() || m.len() > bytes.len() as u64 || (&file).take(m.len() + 1).read_to_end(&mut prior).is_err() {
                return Err(tr("There is a different file in the OCR folder. Check it before trying again.").into());
            }
            if prior == bytes {
                return Ok(());
            }
            // The start of this very file, cut short (a crash, or the power going while it was written): ours.
            // It goes, and the file is written whole.
            if bytes.starts_with(&prior) {
                drop_ours(&file);
                drop(file);
                let mut f = create().map_err(|e| e.to_string())?;
                return f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| {
                    drop_ours(&f);
                    e.to_string()
                });
            }
            Err(tr("There is a different file in the OCR folder. Check it before trying again.").into())
        }
        Err(e) => Err(e.to_string()),
    }
}

#[test]
fn a_pack_never_replaces_a_different_file() {
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("scan-check-{stamp}"));
    std::fs::create_dir(&dir).unwrap();
    put_once(&dir, "sample.txt", b"mine").unwrap();
    assert!(put_once(&dir, "sample.txt", b"ours").is_err());
    put_once(&dir, "sample.txt", b"mine").unwrap();
    assert_eq!(std::fs::read(dir.join("sample.txt")).unwrap(), b"mine");
    // One cut short while it was written is ours: it is written whole now.
    std::fs::write(dir.join("engine.bin"), b"half").unwrap();
    put_once(&dir, "engine.bin", b"half and the rest").unwrap();
    assert_eq!(std::fs::read(dir.join("engine.bin")).unwrap(), b"half and the rest");
    std::fs::write(dir.join("other.bin"), b"else").unwrap();
    assert!(put_once(&dir, "other.bin", b"half and the rest").is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Downloads, checks and unpacks what `kind` still needs, reporting progress as it goes.
pub fn install(kind: Kind, tx: std::sync::mpsc::Sender<Progress>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let result = install_into(&dir(), std::env::var("SHORUI_OCR_URL").ok().as_deref(), kind, &tx, &ctx);
        let _ = tx.send(match result {
            Ok(()) => Progress::Done(kind),
            Err(e) => Progress::Failed(e),
        });
        ctx.request_repaint();
    });
}

/// The same for the newest dictionary. An older one there is used until the new one is, and goes then.
pub fn install_dictionary(shelf: std::sync::Arc<crate::dictionary::Shelf>, tx: std::sync::mpsc::Sender<Progress>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let result = dictionary_into(&shelf, std::env::var("SHORUI_OCR_URL").ok().as_deref(), &tx, &ctx);
        let _ = tx.send(result.map_or_else(Progress::Failed, |()| Progress::Dictionary));
        ctx.request_repaint();
    });
}

pub fn dictionary_into(shelf: &crate::dictionary::Shelf, from: Option<&str>, tx: &std::sync::mpsc::Sender<Progress>, ctx: &egui::Context) -> Result<(), String> {
    fetch(shelf.dir(), from, vec![&shelf.newest().pack], [Problem::DictionaryDownload, Problem::DictionaryDamaged, Problem::DictionarySave], tx, ctx).map_err(|why| {
        // These name the other folder.
        if crate::words::is(&why, "There is a different file in the OCR folder. Check it before trying again.") {
            tr("There is a different file in the dictionary folder. Check it before trying again.").into()
        } else if crate::words::is(&why, "Close Shorui and open it again to finish removing the previous engine.") {
            tr("Close Shorui and open it again to finish removing the dictionary.").into()
        } else {
            why
        }
    })?;
    shelf.renew();
    shelf.open().map(drop).map_err(|no| no.why().into())
}

/// What there is to say when curl ended with this. 22: the server answered, but with an error, as when a file isn't there.
fn why_not(code: Option<i32>) -> &'static str {
    if code == Some(22) { tr("The server doesn't have this file right now. Try again later.") } else { tr("The download failed. Check the connection and try again.") }
}

#[test]
fn a_file_the_server_lacks_is_not_the_connection() {
    assert!(why_not(Some(22)).contains("server") && !why_not(Some(22)).contains("connection"));
    assert!([None, Some(6), Some(7), Some(28), Some(37)].into_iter().all(|c| why_not(c).contains("connection")));
}

/// `from`: another address than the releases, for tests.
fn install_into(dir: &Path, from: Option<&str>, kind: Kind, tx: &std::sync::mpsc::Sender<Progress>, ctx: &egui::Context) -> Result<(), String> {
    fetch(dir, from, packs(kind), [Problem::ReaderDownload, Problem::ReaderDamaged, Problem::ReaderSave], tx, ctx)
}

/// `problems`: what is noted when the download stops, is damaged, or can't be saved.
fn fetch(dir: &Path, from: Option<&str>, packs: Vec<&'static Pack>, problems: [Problem; 3], tx: &std::sync::mpsc::Sender<Progress>, ctx: &egui::Context) -> Result<(), String> {
    let [stopped, damaged, unsaved] = problems;
    let unsaved = |e: &std::io::Error| note(unsaved, e);
    std::fs::create_dir_all(dir)
        .inspect_err(unsaved)
        .map_err(|e| fill("Can't create {folder}. {why}", &[("folder", &dir.display()), ("why", &e)]))?;
    let _held = crate::cache_guard::hold_chain(dir).map_err(|e| e.to_string())?;
    // A removal still to be finished: the files it waits for are in use by this very Shorui. The next start
    // finishes it (`finish_removal`), also from a note cut short by a crash.
    if !matches!(dir.join("shorui-ocr.pending").try_exists(), Ok(false)) {
        return Err(tr("Close Shorui and open it again to finish removing the previous engine.").into());
    }
    // Asked for by a click, so it is worth reading them all: by its size alone a damaged one would never come again.
    let missing: Vec<&Pack> = packs.into_iter().filter(|p| !pack_whole(dir, p) || !crate::cache_guard::sound(dir, p.file)).collect();
    let total: u64 = missing.iter().map(|p| p.bytes).sum();
    let mut before = 0;
    for p in missing {
        let base = from.map_or_else(|| format!("{}/releases/download/{}/", crate::settings::REPO_URL, p.release), str::to_string);
        // Given up only when nothing comes for half a minute: a slow line takes its time.
        // Download on this worker into bounded memory. No output pathname to reuse or redirect.
        let mut command = crate::updates::curl("=https,file");
        command
            .args(["--fail", "--speed-limit", "1000", "--speed-time", "30", "--max-time", "7200", "--max-filesize", &p.bytes.to_string()])
            .arg(format!("{base}{}", p.file))
            .stdout(Stdio::piped());
        let mut child = quietly(|| command.spawn()).map_err(|e| e.to_string())?;
        let mut pipe = child.stdout.take().ok_or(tr("No download stream."))?.take(p.bytes + 1);
        let mut bytes = Vec::new();
        let mut buf = [0; 65536];
        let result = loop {
            match pipe.read(&mut buf) {
                Ok(0) => break true,
                Err(_) => break false,
                Ok(n) => bytes.extend_from_slice(&buf[..n]),
            }
            let _ = tx.send(Progress::Bytes {
                done: before + (bytes.len() as u64).min(p.bytes),
                total,
            });
            ctx.request_repaint();
        };
        drop(pipe);
        let end = child.wait();
        if !end.as_ref().is_ok_and(|s| s.success()) || !result {
            note(stopped, Detail::None);
            return Err(why_not(end.ok().and_then(|s| s.code())).into());
        }
        if bytes.len() as u64 != p.bytes || format!("{:x}", Sha256::digest(&bytes)) != p.sha256 {
            note(damaged, Detail::None);
            return Err(tr("The download didn't match its checksum.").into());
        }
        let zip = crate::books::zip::Zip::of(std::io::Cursor::new(bytes)).ok_or(tr("Can't read the download."))?;
        crate::cache_guard::clear_damaged(dir, p.file);
        let mut count = 0;
        for (pack, name, len, hash) in crate::cache_guard::models().filter(|m| m.0 == p.file) {
            let data = zip.read_large(name, len).ok_or_else(|| fill("Missing file in {pack}.", &[("pack", &pack)]))?;
            if data.len() as u64 != len || format!("{:x}", Sha256::digest(&data)) != hash {
                return Err(tr("A file in the OCR pack didn't match its checksum.").into());
            }
            put_once(dir, name, &data)?;
            count += 1;
        }
        if count == 0 {
            return Err(tr("Unknown OCR pack.").into());
        }
        put_once(dir, &format!("{}.ok", p.file), p.sha256.as_bytes())?;
        set_damaged(dir, p, false);
        before += p.bytes;
    }
    Ok(())
}

/// No net, half a file, a damaged one, one that isn't there: each is said, and nothing is left behind.
#[test]
fn a_download_that_fails_leaves_nothing() {
    let root = std::env::temp_dir().join(format!("shorui-packs-{}", std::process::id()));
    let (dir, from) = (root.join("Shorui").join("ocr"), root.join("from"));
    std::fs::create_dir_all(&from).unwrap();
    let kind = Kind::from_key("cyrillic").unwrap();
    // The runtime comes first, so that is the file the server has.
    let file = from.join(RUNTIME.file);
    let here = format!("file:///{}/", from.display().to_string().replace('\\', "/"));
    let (tx, rx) = std::sync::mpsc::channel();
    let fails = |address: &str, why: &str, what: &str| {
        let said = install_into(&dir, Some(address), kind, &tx, &egui::Context::default());
        assert_eq!(said, Err(why.to_string()), "{what}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "{what}");
        assert!(rx.try_iter().all(|p| matches!(p, Progress::Bytes { done, total } if done <= total && total == RUNTIME.bytes + CYRILLIC.bytes)), "{what}");
    };
    let failed = "The download failed. Check the connection and try again.";
    let damaged = "The download didn't match its checksum.";
    fails("https://127.0.0.1:9/", failed, "nobody answers");
    fails("https://shorui.invalid/", failed, "no such address");
    fails(&here, failed, "no such file");
    std::fs::File::create(&file).unwrap().set_len(RUNTIME.bytes / 2).unwrap();
    fails(&here, damaged, "half of it");
    std::fs::File::create(&file).unwrap().set_len(RUNTIME.bytes).unwrap();
    fails(&here, damaged, "as long, but damaged");
    std::fs::File::create(&file).unwrap().set_len(RUNTIME.bytes + 1).unwrap();
    fails(&here, failed, "too long");
    std::fs::remove_dir_all(&root).unwrap();
}

/// Not a test: with the real packs in the folder SHORUI_OCR_PACKS. Someone has the first packs, takes the new ones, and
/// everything goes on working; then all of it is taken away again.
#[test]
#[ignore = "needs the packs"]
fn new_packs_beside_the_old_ones() {
    let root = std::env::temp_dir().join(format!("shorui-real-packs-{}", std::process::id()));
    let (dir, half) = (root.join("Shorui").join("ocr"), root.join("half"));
    std::fs::create_dir_all(&half).unwrap();
    let from = std::env::var("SHORUI_OCR_PACKS").unwrap();
    let here = format!("file:///{}/", from.replace('\\', "/"));
    let (tx, _rx) = std::sync::mpsc::channel();
    let put = |key: &str, address: &str| install_into(&dir, Some(address), Kind::from_key(key).unwrap(), &tx, &egui::Context::default());
    let whole = |key: &str| packs(Kind::from_key(key).unwrap()).into_iter().all(|p| pack_whole(&dir, p));
    let times = || std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap()).map(|f| (f.file_name(), f.metadata().unwrap().modified().unwrap())).collect::<Vec<_>>();
    put("latin", &here).unwrap();
    put("cjk", &here).unwrap();
    let old = times();
    for (n, r) in READERS.iter().enumerate().skip(2) {
        assert!(!whole(r.key));
        // First a net that breaks off: half the new pack.
        let data = std::fs::read(Path::new(&from).join(r.pack.file)).unwrap();
        std::fs::write(half.join(r.pack.file), &data[..data.len() / 2]).unwrap();
        let before = times();
        assert!(put(r.key, &format!("file:///{}/", half.display().to_string().replace('\\', "/"))).is_err());
        assert_eq!(times(), before);
        // A file that was cut short while it was written the last time.
        let model = crate::cache_guard::MODELS.iter().find(|m| m.1 == format!("rec-{}.onnx", r.key)).unwrap();
        let zip = crate::books::zip::Zip::of(std::io::Cursor::new(data)).unwrap();
        std::fs::write(dir.join(model.1), &zip.read_large(model.1, model.2).unwrap()[..1000]).unwrap();
        put(r.key, &here).unwrap();
        assert!(READERS[..=n].iter().all(|r| whole(r.key)), "{}", r.key);
    }
    // What was there before wasn't touched, and isn't fetched again.
    assert!(old.iter().all(|o| times().contains(o)));
    // One byte of a model is another one, on the disk: it isn't started, comes again, and starts.
    let model = dir.join("rec-cyrillic.onnx");
    let mut data = std::fs::read(&model).unwrap();
    let at = data.len() / 2;
    data[at] ^= 1;
    std::fs::write(&model, data).unwrap();
    let cyrillic = Kind::from_key("cyrillic").unwrap();
    assert!(whole("cyrillic") && Neural::load(&dir, cyrillic).err().unwrap().contains("damaged") && !whole("cyrillic"));
    put("cyrillic", &here).unwrap();
    assert!(whole("cyrillic") && packs(cyrillic).iter().all(|p| crate::cache_guard::sound(&dir, p.file)));
    put("latin", "https://127.0.0.1:9/").unwrap();
    assert!(crate::cache_guard::engines(&dir, false), "{:?}", times());
    std::fs::remove_dir_all(&root).unwrap();
}

/// Retain everything outside the trusted per-file inventory.
pub fn remove() -> bool {
    READERS.iter().map(|r| &r.pack).chain([&RUNTIME]).for_each(|p| set_damaged(&dir(), p, false));
    crate::cache_guard::engines(&dir(), true)
}

/// The same for the dictionary.
pub fn remove_dictionary(dir: &Path) -> bool {
    crate::cache_guard::engines(dir, true)
}

pub fn finish_removal() {
    finish_removal_in(&dir());
    finish_removal_in(crate::dictionary::shelf().dir());
}

fn finish_removal_in(folder: &Path) {
    let Ok(_held) = crate::cache_guard::hold_chain(folder) else {
        return;
    };
    let flag = folder.join("shorui-ocr.pending");
    use std::os::windows::fs::MetadataExt;
    // Also a note that is empty or cut short: a crash while it was written. Either way the removal is
    // finished, and the note goes with it.
    if flag
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.file_attributes() & 0x400 == 0 && m.len() < 100)
        && std::fs::read(flag).is_ok_and(|b| crate::cache_guard::pending_note(&b))
    {
        crate::cache_guard::engines(folder, true);
    }
}

// ------------------------------------------------------------------ the engine

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// ONNX Runtime allows one environment per process; it is created on first use and kept.
fn environment(dir: &Path) -> Result<Environment, String> {
    static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        // Load the DirectML that came with the runtime first, so Windows doesn't hand ONNX
        // Runtime the older copy in System32.
        let dml: Vec<u16> = dir.join("DirectML.dll").as_os_str().encode_wide_z();
        unsafe {
            let _ = windows::Win32::System::LibraryLoader::LoadLibraryW(windows::core::PCWSTR(dml.as_ptr()));
        }
        let lib = dir.join("onnxruntime.dll");
        if !lib.exists() {
            return Err(tr("The neural OCR files are missing. Download them again in Settings.").into());
        }
        ort::init_from(&lib)
            .map_err(|e| fill("Can't load ONNX Runtime. {why}", &[("why", &e)]))?
            .with_name("Shorui")
            .with_telemetry(false)
            .build()
            .map_err(s)
    })
    .clone()
}

trait EncodeWideZ {
    fn encode_wide_z(&self) -> Vec<u16>;
}

impl EncodeWideZ for std::ffi::OsStr {
    fn encode_wide_z(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain(Some(0)).collect()
    }
}

fn session(env: &Environment, model: &Path, gpu: bool) -> Result<Session, String> {
    let mut b = Session::builder(env)
        .map_err(s)?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(s)?
        .with_log_level(LogLevel::Fatal)
        .map_err(s)?;
    if gpu {
        b = b
            .with_memory_pattern(false)
            .map_err(s)?
            .with_parallel_execution(false)
            .map_err(s)?
            .with_execution_providers([ep::DirectML::default().build().error_on_failure()])
            .map_err(s)?;
    } else {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        b = b.with_intra_threads((cores / 2).clamp(1, 8)).map_err(s)?;
    }
    b.commit_from_file(model).map_err(s)
}

/// A detected text line: centre, direction along the line, and half its length and height.
#[derive(Clone, Copy)]
struct LineBox {
    cx: f32,
    cy: f32,
    ux: f32,
    uy: f32,
    half_len: f32,
    half_h: f32,
}

impl LineBox {
    /// The image position at `t` along the line and `s` across it, both from -1 to 1.
    fn at(&self, t: f32, s: f32) -> (f32, f32) {
        let (a, b) = (t * self.half_len, s * self.half_h);
        (self.cx + self.ux * a - self.uy * b, self.cy + self.uy * a + self.ux * b)
    }

    /// Its length in pixels at the recogniser's height.
    fn wide(&self) -> f32 {
        REC_H as f32 * self.half_len / self.half_h
    }

    fn top(&self) -> f32 {
        self.cy - self.half_h
    }
}

pub struct Neural {
    det: Session,
    rec: Session,
    dict: Vec<String>,
    gpu: bool,
    reader: &'static Reader,
    dir: PathBuf,
}

impl Neural {
    pub fn load(dir: &Path, kind: Kind) -> Result<Self, String> {
        if std::env::var_os("SHORUI_OCR_UNCHECKED").is_none() {
            if packs(kind).into_iter().any(|p| !pack_whole(dir, p)) {
                return Err(tr("Its files aren't downloaded yet.").into());
            }
            // A damaged model can start all the same and read nonsense, and a damaged DLL would be run. This takes a
            // moment with the largest one, starting it takes longer.
            let bad: Vec<_> = packs(kind).into_iter().filter(|p| !crate::cache_guard::sound(dir, p.file)).collect();
            if !bad.is_empty() {
                bad.into_iter().for_each(|p| set_damaged(dir, p, true));
                return Err(tr("Its files are damaged. Download them again in Settings.").into());
            }
        }
        let reader = reader(kind).ok_or(tr("Its files aren't downloaded yet."))?;
        let env = environment(dir)?;
        let rec_name = format!("rec-{}", reader.key);
        let dict_text = std::fs::read_to_string(dir.join(format!("{rec_name}.txt"))).map_err(s)?;
        // Index 0 is the CTC blank; the dictionary follows, then a space.
        let mut dict: Vec<String> = dict_text.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
        dict.push(" ".into());
        let want_gpu = std::env::var_os("SHORUI_OCR_CPU").is_none();
        let det_path = dir.join(reader.finder);
        let rec_path = dir.join(format!("{rec_name}.onnx"));
        if want_gpu {
            if let (Ok(det), Ok(rec)) = (session(&env, &det_path, true), session(&env, &rec_path, true)) {
                return Ok(Self { det, rec, dict, gpu: true, reader, dir: dir.to_path_buf() });
            }
        }
        let det = session(&env, &det_path, false)?;
        let rec = session(&env, &rec_path, false)?;
        Ok(Self { det, rec, dict, gpu: false, reader, dir: dir.to_path_buf() })
    }

    pub fn describe(&self) -> &'static str {
        tr(if self.gpu { self.reader.on_card } else { self.reader.on_processor })
    }

    /// Switches to the processor after the graphics card failed mid-run.
    fn fall_back(&mut self) -> bool {
        if !self.gpu {
            return false;
        }
        let Ok(env) = environment(&self.dir) else { return false };
        let rec_path = self.dir.join(format!("rec-{}.onnx", self.reader.key));
        match (session(&env, &self.dir.join(self.reader.finder), false), session(&env, &rec_path, false)) {
            (Ok(det), Ok(rec)) => {
                (self.det, self.rec, self.gpu) = (det, rec, false);
                true
            }
            _ => false,
        }
    }

    fn detect(&mut self, img: &Image) -> Result<Vec<LineBox>, String> {
        let (w, h) = (img.w as f32, img.h as f32);
        let k = (self.reader.sees as f32 / w.max(h)).min(1.0);
        let nw = (((w * k) / 32.0).round() as usize * 32).max(32);
        let nh = (((h * k) / 32.0).round() as usize * 32).max(32);
        let (sx, sy) = (w / nw as f32, h / nh as f32);
        // Normalised the way the model was trained: BGR order, ImageNet mean and deviation.
        const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
        const STD: [f32; 3] = [0.229, 0.224, 0.225];
        let plane = nw * nh;
        let mut input = vec![0f32; 3 * plane];
        for y in 0..nh {
            let fy = (y as f32 + 0.5) * sy - 0.5;
            for x in 0..nw {
                let px = img.sample((x as f32 + 0.5) * sx - 0.5, fy);
                for c in 0..3 {
                    input[c * plane + y * nw + x] = (px[c] / 255.0 - MEAN[c]) / STD[c];
                }
            }
        }
        let tensor = Tensor::from_array(([1usize, 3, nh, nw], input)).map_err(s)?;
        let outputs = self.det.run(ort::inputs![tensor]).map_err(s)?;
        let (_, prob) = outputs[0].try_extract_tensor::<f32>().map_err(s)?;
        Ok(boxes_from_map(prob, nw, nh, sx, sy))
    }

    /// Reads the lines, and the crowded and long ones a second time (see `CROWDED`).
    fn recognise_lines(&mut self, img: &Image, lines: &[LineBox]) -> Result<Lines, String> {
        let mut out = self.recognise_parts(img, lines, &vec![1.0; lines.len()])?;
        let crowded = |n: &usize| lines[*n].wide() > LONGEST as f32 || lines[*n].wide() / (out[*n].0.len().max(1) as f32) < CROWDED;
        let parts: Vec<(usize, LineBox, bool)> =
            (0..lines.len()).filter(crowded).flat_map(|n| in_parts(img, &lines[n], LONGEST).into_iter().map(move |(b, gap)| (n, b, gap))).collect();
        let boxes: Vec<LineBox> = parts.iter().map(|p| p.1).collect();
        // Chinese, Japanese and Korean letters are wide enough as they are.
        let square = |n: usize| out[n].0.iter().filter(|c| cjk(c.0) || hangul(c.0)).count() * 4 > out[n].0.len();
        let stretched: Vec<f32> = parts.iter().map(|p| if square(p.0) { 1.0 } else { WIDER }).collect();
        let mut again: Vec<Option<Text>> = vec![None; lines.len()];
        for ((n, _, gap), (text, sure)) in parts.into_iter().zip(self.recognise_parts(img, &boxes, &stretched)?) {
            let line = again[n].get_or_insert_default();
            join(&mut line.0, text, gap);
            line.1 += sure;
        }
        for (line, more) in out.iter_mut().zip(again) {
            if let Some(more) = more.filter(|m| m.1 > line.1 * SURER) {
                *line = more;
            }
        }
        let mut out: Vec<_> = out.into_iter().map(|l| l.0).collect();
        if self.reader.key == "korean" {
            out.iter_mut().for_each(space_korean);
        }
        Ok(out)
    }

    /// `wider`: how much each is stretched along its line.
    fn recognise_parts(&mut self, img: &Image, boxes: &[LineBox], wider: &[f32]) -> Result<Vec<Text>, String> {
        // Each line sampled straight out of the page at the model's height.
        let widths: Vec<usize> = boxes
            .iter()
            .zip(wider)
            .map(|(b, wider)| ((b.wide() * wider).ceil() as usize).clamp(8, REC_MAX_W))
            .collect();
        let mut order: Vec<usize> = (0..boxes.len()).collect();
        order.sort_by_key(|&i| widths[i]);
        let batch_size = if self.gpu { 16 } else { 8 };
        let mut out = vec![Text::default(); boxes.len()];
        for chunk in order.chunks(batch_size) {
            let max_w = chunk.iter().map(|&i| widths[i]).max().unwrap_or(8).div_ceil(32) * 32;
            let plane = REC_H * max_w;
            // Padding stays 0, which is mid-grey after normalisation, as in training.
            let mut input = vec![0f32; chunk.len() * 3 * plane];
            for (n, &i) in chunk.iter().enumerate() {
                let (b, w) = (&boxes[i], widths[i]);
                let base = n * 3 * plane;
                for y in 0..REC_H {
                    let s = (y as f32 + 0.5) / REC_H as f32 * 2.0 - 1.0;
                    for x in 0..w {
                        let t = (x as f32 + 0.5) / w as f32 * 2.0 - 1.0;
                        let (px, py) = b.at(t, s);
                        let v = img.sample(px - 0.5, py - 0.5);
                        for c in 0..3 {
                            input[base + c * plane + y * max_w + x] = v[c] / 127.5 - 1.0;
                        }
                    }
                }
            }
            let tensor = Tensor::from_array(([chunk.len(), 3, REC_H, max_w], input)).map_err(s)?;
            let outputs = self.rec.run(ort::inputs![tensor]).map_err(s)?;
            let (shape, probs) = outputs[0].try_extract_tensor::<f32>().map_err(s)?;
            let (steps, classes) = (shape[1] as usize, shape[2] as usize);
            for (n, &i) in chunk.iter().enumerate() {
                let seq = &probs[n * steps * classes..(n + 1) * steps * classes];
                out[i] = decode(&self.dict, seq, steps, classes, widths[i], max_w, &boxes[i]);
            }
        }
        Ok(out)
    }

    fn read(&mut self, img: &Image) -> Result<Lines, String> {
        let mut boxes = self.detect(img)?;
        // Reading order: top to bottom, then left to right among lines that share a row.
        boxes.sort_by(|a, b| a.top().total_cmp(&b.top()));
        let mut rows: Vec<Vec<LineBox>> = Vec::new();
        for b in boxes {
            match rows.last_mut() {
                Some(row) if (row[0].cy - b.cy).abs() < 0.5 * row[0].half_h.min(b.half_h) => row.push(b),
                _ => rows.push(vec![b]),
            }
        }
        let mut ordered = Vec::new();
        for mut row in rows {
            row.sort_by(|a, b| (a.cx - a.half_len).total_cmp(&(b.cx - b.half_len)));
            ordered.extend(row);
        }
        let lines = self.recognise_lines(img, &ordered)?;
        Ok(lines.into_iter().filter(|l| !l.is_empty()).collect())
    }
}

/// A line taken apart where it is longer than `longest` pixels at the recogniser's height, each part with whether a
/// space's room was before it. The cuts go through the clearest gap near where one is due.
fn in_parts(img: &Image, b: &LineBox, longest: usize) -> Vec<(LineBox, bool)> {
    let width = b.wide().ceil() as usize;
    let count = width.div_ceil(longest);
    if count < 2 {
        return vec![(*b, false)];
    }
    // How dark each column of the line is. Its upper and lower edge may touch the lines beside it.
    let dark: Vec<f32> = (0..width)
        .map(|x| {
            let t = (x as f32 + 0.5) / width as f32 * 2.0 - 1.0;
            (6..REC_H - 6).map(|y| {
                let (px, py) = b.at(t, (y as f32 + 0.5) / REC_H as f32 * 2.0 - 1.0);
                255.0 - img.sample(px - 0.5, py - 0.5).iter().sum::<f32>() / 3.0
            }).sum::<f32>() / (REC_H - 12) as f32
        })
        .collect();
    // Seen a little wider, so a gap between words wins over one between letters, and over grain.
    const AROUND: usize = 4;
    let soft: Vec<f32> = (0..width).map(|x| {
        let near = &dark[x.saturating_sub(AROUND)..(x + AROUND + 1).min(width)];
        near.iter().sum::<f32>() / near.len() as f32
    }).collect();
    let usual = dark.iter().sum::<f32>() / width as f32;
    let paper = soft.iter().copied().fold(f32::MAX, f32::min);
    let empty = |x: usize| dark[x] < paper + 0.3 * (usual - paper);
    let (step, mut cuts) = (width / count, vec![(0, false)]);
    for n in 1..count {
        let due = n * step;
        let reach = step / 4;
        let at = (due - reach..due + reach).min_by(|x, y| soft[*x].total_cmp(&soft[*y])).unwrap_or(due);
        let free = (0..at).rev().take_while(|x| empty(*x)).count() + (at..width).take_while(|x| empty(*x)).count();
        cuts.push((at, free >= REC_H / 8));
    }
    let ends = cuts.iter().skip(1).map(|c| c.0).chain([width]);
    cuts.iter().zip(ends).map(|(&(from, gap), to)| {
        let (t0, t1) = (from as f32 / width as f32 * 2.0 - 1.0, to as f32 / width as f32 * 2.0 - 1.0);
        let (cx, cy) = b.at((t0 + t1) / 2.0, 0.0);
        (LineBox { cx, cy, half_len: b.half_len * (t1 - t0) / 2.0, ..*b }, gap)
    }).collect()
}

/// Puts the next part of a line behind what was read of it, with a space where there was one.
fn join(line: &mut Vec<(char, [f32; 4])>, next: Vec<(char, [f32; 4])>, gap: bool) {
    let (Some(last), Some(first)) = (line.last(), next.first()) else { return line.extend(next) };
    if gap && last.0 != ' ' && first.0 != ' ' && !cjk(last.0) && !cjk(first.0) {
        line.push((' ', [0.0; 4]));
    }
    line.extend(next);
}

fn hangul(c: char) -> bool {
    ('\u{ac00}'..='\u{d7a3}').contains(&c)
}

/// The Korean reader leaves out the space after a comma or a full stop. Behind a Korean word there always is one.
fn space_korean(line: &mut Vec<(char, [f32; 4])>) {
    for at in (2..line.len()).rev() {
        if hangul(line[at - 2].0) && matches!(line[at - 1].0, '.' | ',' | '?' | '!') && (hangul(line[at].0) || line[at].0.is_ascii_digit()) {
            line.insert(at, (' ', [0.0; 4]));
        }
    }
}

#[test]
fn korean_gets_its_spaces_back() {
    let spaced = |text: &str| {
        let mut line = text.chars().map(|c| (c, [1.0; 4])).collect();
        space_korean(&mut line);
        line.into_iter().map(|c| c.0).collect::<String>()
    };
    assert_eq!(spaced("있었고,배들은 떠났다.1908년에는 1,250원,3.5배. 왜?몰라"), "있었고, 배들은 떠났다. 1908년에는 1,250원, 3.5배. 왜? 몰라");
    assert_eq!(spaced("서울.kr 3.가 끝."), "서울.kr 3.가 끝.");
}

/// A long line, level and askew, is cut in its gaps and nowhere else, and the parts together are the line.
#[test]
fn long_lines_are_cut_between_words() {
    // Words are black blocks 40 wide and 20 high, 10 apart, with thin gaps of 2 for letters.
    let (w, h) = (3000usize, 200usize);
    for lean in [0.0f32, 0.03] {
        let mut px = vec![255u8; w * h * 4];
        let word = |x: usize| (50..2950).contains(&x) && (x - 50) % 50 < 40 && (x - 50) % 50 % 10 < 8;
        for x in 0..w {
            let y0 = (60.0 + x as f32 * lean) as usize;
            for y in y0..y0 + 20 {
                if word(x) {
                    px[(y * w + x) * 4..][..3].fill(0);
                }
            }
        }
        let img = Image { px: &px, w, h };
        let long = (1.0 + lean * lean).sqrt();
        let b = LineBox { cx: 1500.0, cy: 70.0 + 1500.0 * lean, ux: 1.0 / long, uy: lean / long, half_len: 1460.0 * long, half_h: 14.0 };
        assert_eq!(in_parts(&img, &LineBox { half_len: 300.0, ..b }, 1200).len(), 1);
        let parts = in_parts(&img, &b, 1200);
        assert_eq!(parts.len(), 5, "{lean}");
        assert!(!parts[0].1 && parts[1..].iter().all(|p| p.1), "{lean}");
        for pair in parts.windows(2) {
            let (end, start) = (pair[0].0.at(1.0, 0.0), pair[1].0.at(-1.0, 0.0));
            assert!((end.0 - start.0).abs() < 0.1 && (end.1 - start.1).abs() < 0.1);
            let x = (end.0 - 50.0) % 50.0;
            assert!((40.0..50.0).contains(&x), "{lean}: cut at {x} of a word");
        }
        let (first, last) = (parts[0].0.at(-1.0, 0.0), parts[4].0.at(1.0, 0.0));
        assert!((first.0 - b.at(-1.0, 0.0).0).abs() < 0.1 && (last.0 - b.at(1.0, 0.0).0).abs() < 0.1);
    }
    let text = |s: &str| s.chars().map(|c| (c, [1.0; 4])).collect::<Vec<_>>();
    for (a, b, gap, want) in [("one", "two", true, "one two"), ("on", "e", false, "one"), ("日本、", "東京", true, "日本、東京"), ("one ", "two", true, "one two"), ("", "two", true, "two")] {
        let mut line = text(a);
        join(&mut line, text(b), gap);
        assert_eq!(line.into_iter().map(|c| c.0).collect::<String>(), want);
    }
}

/// What was read of a line, and how sure the recogniser is of each letter, added up.
type Text = (Vec<(char, [f32; 4])>, f32);

/// Greedy CTC decoding. Returns the line's characters with boxes in image pixels, or
/// nothing if the recogniser wasn't confident.
#[allow(clippy::too_many_arguments)]
fn decode(dict: &[String], seq: &[f32], steps: usize, classes: usize, width: usize, max_w: usize, b: &LineBox) -> Text {
    let step_px = max_w as f32 / steps as f32;
    let used = ((width as f32 / step_px).ceil() as usize).min(steps);
    // Runs of the same class: (class, first step, last step, best probability).
    let mut runs: Vec<(usize, usize, usize, f32)> = Vec::new();
    let mut prev = 0;
    for t in 0..used {
        let row = &seq[t * classes..(t + 1) * classes];
        let (mut best, mut p) = (0, row[0]);
        for (c, &v) in row.iter().enumerate().skip(1) {
            if v > p {
                (best, p) = (c, v);
            }
        }
        if best != 0 && best == prev {
            if let Some(r) = runs.last_mut() {
                r.2 = t;
                r.3 = r.3.max(p);
            }
        } else if best != 0 {
            runs.push((best, t, t, p));
        }
        prev = best;
    }
    runs.retain(|r| r.0 <= dict.len());
    let sure = runs.iter().map(|r| r.3).sum::<f32>();
    if runs.is_empty() || sure / (runs.len() as f32) < MIN_SCORE {
        return Text::default();
    }
    // Each character owns the stretch of line from halfway after the previous one to
    // halfway before the next one. The recogniser sees a character near its middle, so the
    // first and last reach out by half an average character.
    let half = (runs[runs.len() - 1].2 + 1 - runs[0].1) as f32 / runs.len() as f32 / 2.0;
    let mut out = Vec::new();
    for (k, r) in runs.iter().enumerate() {
        let left = if k == 0 { r.1 as f32 - half } else { (runs[k - 1].2 as f32 + 1.0 + r.1 as f32) / 2.0 };
        let right = if k + 1 == runs.len() { r.2 as f32 + 1.0 + half } else { (r.2 as f32 + 1.0 + runs[k + 1].1 as f32) / 2.0 };
        let to_t = |step: f32| ((step * step_px) / width as f32).clamp(0.0, 1.0) * 2.0 - 1.0;
        let (t0, t1) = (to_t(left), to_t(right));
        let text = &dict[r.0 - 1];
        let n = text.chars().count().max(1) as f32;
        for (j, c) in text.chars().enumerate() {
            let (a, z) = (t0 + (t1 - t0) * j as f32 / n, t0 + (t1 - t0) * (j + 1) as f32 / n);
            let corners = [b.at(a, -1.0), b.at(z, -1.0), b.at(a, 1.0), b.at(z, 1.0)];
            let x0 = corners.iter().map(|p| p.0).fold(f32::MAX, f32::min);
            let x1 = corners.iter().map(|p| p.0).fold(f32::MIN, f32::max);
            let y0 = corners.iter().map(|p| p.1).fold(f32::MAX, f32::min);
            let y1 = corners.iter().map(|p| p.1).fold(f32::MIN, f32::max);
            out.push((c, [x0, y0, x1, y1]));
        }
    }
    (out, sure)
}


impl Engine for Neural {
    fn recognise(&mut self, bgra: &[u8], width: u32, height: u32) -> Option<Lines> {
        let img = Image { px: bgra, w: width as usize, h: height as usize };
        match self.read(&img) {
            Ok(lines) => Some(lines),
            // A graphics card can disappear (driver update, sleep): try once more on the processor.
            Err(_) if self.fall_back() => self.read(&img).ok(),
            Err(_) => None,
        }
    }
}

/// A BGRA page image.
struct Image<'a> {
    px: &'a [u8],
    w: usize,
    h: usize,
}

impl Image<'_> {
    /// Bilinear sample at pixel coordinates (centres at integers). Outside the page is white.
    fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as isize, y0 as isize);
        let get = |xx: isize, yy: isize| -> [f32; 3] {
            if xx < 0 || yy < 0 || xx >= self.w as isize || yy >= self.h as isize {
                return [255.0; 3];
            }
            let o = (yy as usize * self.w + xx as usize) * 4;
            [self.px[o] as f32, self.px[o + 1] as f32, self.px[o + 2] as f32]
        };
        let (a, b, c, d) = (get(x0, y0), get(x0 + 1, y0), get(x0, y0 + 1), get(x0 + 1, y0 + 1));
        let mut out = [0.0; 3];
        for i in 0..3 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            out[i] = top + (bottom - top) * fy;
        }
        out
    }
}

/// Turns the detection probability map into line boxes in image pixels.
fn boxes_from_map(prob: &[f32], w: usize, h: usize, sx: f32, sy: f32) -> Vec<LineBox> {
    const THRESH: f32 = 0.3;
    const BOX_THRESH: f32 = 0.6;
    const UNCLIP: f32 = 1.5;
    let mut seen = vec![false; w * h];
    let mut stack = Vec::new();
    let mut pixels: Vec<(u32, u32)> = Vec::new();
    let mut out = Vec::new();
    for start in 0..w * h {
        if seen[start] || prob[start] <= THRESH {
            continue;
        }
        // Flood fill one region, four-connected.
        pixels.clear();
        stack.push(start);
        seen[start] = true;
        let mut sum = 0.0f32;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            pixels.push((x as u32, y as u32));
            sum += prob[i];
            let mut push = |j: usize| {
                if !seen[j] && prob[j] > THRESH {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 {
                push(i - 1);
            }
            if x + 1 < w {
                push(i + 1);
            }
            if y > 0 {
                push(i - w);
            }
            if y + 1 < h {
                push(i + w);
            }
        }
        if pixels.len() < 10 || sum / (pixels.len() as f32) < BOX_THRESH || out.len() >= 1000 {
            continue;
        }
        // The region's direction from its second moments, in image pixels.
        let n = pixels.len() as f32;
        let pts = pixels.iter().map(|&(x, y)| ((x as f32 + 0.5) * sx, (y as f32 + 0.5) * sy));
        let (mx, my) = pts.clone().fold((0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n));
        let (mut cxx, mut cyy, mut cxy) = (0.0f32, 0.0f32, 0.0f32);
        for (x, y) in pts.clone() {
            let (dx, dy) = (x - mx, y - my);
            cxx += dx * dx;
            cyy += dy * dy;
            cxy += dx * dy;
        }
        let mut angle = 0.5 * (2.0 * cxy).atan2(cxx - cyy);
        let (l1, l2) = {
            let tr = cxx + cyy;
            let det = cxx * cyy - cxy * cxy;
            let d = (tr * tr / 4.0 - det).max(0.0).sqrt();
            (tr / 2.0 + d, (tr / 2.0 - d).max(1e-6))
        };
        // Short or steep regions are read level: their direction isn't reliable.
        if (l1 / l2).sqrt() < 2.0 || angle.abs() > std::f32::consts::FRAC_PI_4 {
            angle = 0.0;
        }
        let (ux, uy) = (angle.cos(), angle.sin());
        let (mut a0, mut a1, mut b0, mut b1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for (x, y) in pts {
            let (dx, dy) = (x - mx, y - my);
            let (a, b) = (dx * ux + dy * uy, -dx * uy + dy * ux);
            a0 = a0.min(a);
            a1 = a1.max(a);
            b0 = b0.min(b);
            b1 = b1.max(b);
        }
        let (len, height) = (a1 - a0 + sx, b1 - b0 + sy);
        if len.min(height) < 3.0 {
            continue;
        }
        // The model marks a shrunken core of each line; grow it back out.
        let d = len * height * UNCLIP / (2.0 * (len + height));
        let (ca, cb) = ((a0 + a1) / 2.0, (b0 + b1) / 2.0);
        out.push(LineBox {
            cx: mx + ux * ca - uy * cb,
            cy: my + uy * ca + ux * cb,
            ux,
            uy,
            half_len: len / 2.0 + d,
            half_h: height / 2.0 + d,
        });
    }
    out
}
