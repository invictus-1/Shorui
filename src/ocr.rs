//! Text recognition for scanned pages.
//!
//! Two engines read a rendered page and return lines of characters with their boxes:
//! - the OCR engine built into Windows: offline, nothing to download, languages installed in Windows;
//! - the neural engine in [`crate::neural`]: PP-OCRv5 models through ONNX Runtime, downloaded only
//!   when the user turns it on, on the graphics card when there is one.
//!
//! Recognition runs on its own thread, so a slow page never holds up rendering. The PDFium worker
//! renders the page, hands the pixels over, and gets the result back as [`Req::Ocr`].

use crate::words::{fill, tr};
use std::{
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crossbeam_channel::{Receiver, Sender, unbounded};
use sha2::{Digest, Sha256};
use windows::{
    Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
};

use crate::{
    columns,
    neural::READERS,
    render::{DocId, Req, cjk},
};

/// Lines of recognised characters, each with its box in image pixels: x0, y0, x1, y1.
pub type Lines = Vec<Vec<(char, [f32; 4])>>;

/// Characters and their boxes in top-left page points, ready for the text layer.
pub type Recognised = (Vec<char>, Vec<[f32; 4]>);

pub trait Engine {
    /// Reads a BGRA image.
    fn recognise(&mut self, bgra: &[u8], width: u32, height: u32) -> Option<Lines>;
}

/// Which engine reads scanned pages.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Windows,
    /// Neural: this one of [`READERS`].
    Neural(u8),
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::Windows => "windows",
            Kind::Neural(n) => READERS[n as usize].key,
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::all().find(|k| k.key() == key)
    }

    pub fn all() -> impl Iterator<Item = Self> {
        std::iter::once(Kind::Windows).chain((0..READERS.len() as u8).map(Kind::Neural))
    }

    pub fn neural(self) -> bool {
        self != Kind::Windows
    }
}

// ------------------------------------------------------------------ Windows engine

pub struct Windows {
    pub engine: OcrEngine,
    /// The largest image side the engine accepts, in pixels.
    pub max_dim: u32,
    /// Small letters are enlarged and read once more.
    pub enlarge: bool,
}

/// Letters lower than this, in pixels, are small. At the size pages are drawn for reading that is print below 9 points.
const SMALL: f32 = 18.0;
/// The most pixels an enlarged page may have.
const LARGEST: u64 = 24_000_000;

impl Windows {
    /// The engine for the user's Windows languages, if any of them supports OCR.
    pub fn new() -> Option<Self> {
        let engine = OcrEngine::TryCreateFromUserProfileLanguages().ok()?;
        let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600);
        Some(Self { engine, max_dim, enlarge: true })
    }
}

/// How many letters there are, and how high one of the middle ones is.
fn letters(lines: &Lines) -> (usize, f32) {
    let mut high: Vec<f32> = lines.iter().flatten().filter(|(c, _)| !c.is_whitespace()).map(|(_, b)| b[3] - b[1]).collect();
    high.sort_by(f32::total_cmp);
    (high.len(), high.get(high.len() / 2).copied().unwrap_or(0.0))
}

/// The page in grey, twice as large, with soft edges.
fn twice(bgra: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let grey = bgra.chunks_exact(4).map(|p| ((u32::from(p[0]) * 29 + u32::from(p[1]) * 150 + u32::from(p[2]) * 77) >> 8) as u8).collect();
    let image = image::GrayImage::from_raw(width, height, grey)?;
    let large = image::imageops::resize(&image, width * 2, height * 2, image::imageops::FilterType::CatmullRom);
    Some(large.as_raw().iter().flat_map(|g| [*g, *g, *g, 255]).collect())
}

impl Engine for Windows {
    /// Small letters, or none found at all, get a second look at twice the size. On made-up bad scans that reads 62 of
    /// 100 letters where one look reads 56, and none of them got worse (`bad_scans_enlarged` in render_scans_tests.rs).
    fn recognise(&mut self, bgra: &[u8], width: u32, height: u32) -> Option<Lines> {
        let lines = self.look(bgra, width, height)?;
        let (count, high) = letters(&lines);
        let fits = width.max(height) * 2 <= self.max_dim && u64::from(width) * u64::from(height) * 4 <= LARGEST;
        if !self.enlarge || high >= SMALL || !fits {
            return Some(lines);
        }
        let Some(mut more) = twice(bgra, width, height).and_then(|large| self.look(&large, width * 2, height * 2)) else { return Some(lines) };
        if letters(&more).0 < count {
            return Some(lines);
        }
        more.iter_mut().flatten().for_each(|(_, b)| *b = b.map(|v| v / 2.0));
        Some(more)
    }
}

impl Windows {
    fn look(&mut self, bgra: &[u8], width: u32, height: u32) -> Option<Lines> {
        // Shrink pages larger than the engine accepts; boxes are scaled back afterwards.
        let k = (self.max_dim as f32 / width.max(height) as f32).min(1.0);
        let small;
        let (pixels, w, h) = if k < 1.0 {
            small = downscale(bgra, width, height, k);
            (&small.0[..], small.1, small.2)
        } else {
            (bgra, width, height)
        };
        let writer = DataWriter::new().ok()?;
        writer.WriteBytes(pixels).ok()?;
        let buffer = writer.DetachBuffer().ok()?;
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            w as i32,
            h as i32,
            BitmapAlphaMode::Premultiplied,
        )
        .ok()?;
        let result = self.engine.RecognizeAsync(&bitmap).ok()?.join().ok()?;
        let back = 1.0 / k;
        let mut lines = Vec::new();
        for line in result.Lines().ok()? {
            let mut out = Vec::new();
            for word in line.Words().ok()? {
                let (Ok(text), Ok(r)) = (word.Text(), word.BoundingRect()) else { continue };
                add_word(&mut out, &text.to_string(), [r.X * back, r.Y * back, (r.X + r.Width) * back, (r.Y + r.Height) * back]);
            }
            if !out.is_empty() {
                lines.push(out);
            }
        }
        Some(lines)
    }
}

/// Puts a word at the end of a line, after a space. Windows takes Japanese and Chinese apart, mostly letter by
/// letter: no space goes between those.
fn add_word(line: &mut Vec<(char, [f32; 4])>, text: &str, [x0, y0, x1, y1]: [f32; 4]) {
    let joined = line.last().is_some_and(|l| cjk(l.0)) && text.chars().next().is_some_and(cjk);
    if !line.is_empty() && !joined {
        line.push((' ', [0.0; 4]));
    }
    // The engine gives one box per word: share it out evenly between the letters.
    let n = text.chars().count().max(1) as f32;
    for (i, c) in text.chars().enumerate() {
        let a = x0 + (x1 - x0) * i as f32 / n;
        let b = x0 + (x1 - x0) * (i + 1) as f32 / n;
        line.push((c, [a, y0, b, y1]));
    }
}

/// Shrinks a BGRA image by `k` (< 1) with an area average.
fn downscale(bgra: &[u8], w: u32, h: u32, k: f32) -> (Vec<u8>, u32, u32) {
    let (nw, nh) = (((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        let (sy0, sy1) = ((y * h / nh) as usize, (((y + 1) * h).div_ceil(nh)).min(h) as usize);
        for x in 0..nw {
            let (sx0, sx1) = ((x * w / nw) as usize, (((x + 1) * w).div_ceil(nw)).min(w) as usize);
            let mut acc = [0u32; 4];
            for sy in sy0..sy1 {
                let row = &bgra[sy * w as usize * 4..];
                for sx in sx0..sx1 {
                    for c in 0..4 {
                        acc[c] += row[sx * 4 + c] as u32;
                    }
                }
            }
            let n = ((sy1 - sy0) * (sx1 - sx0)).max(1) as u32;
            let o = ((y * nw + x) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (acc[c] / n) as u8;
            }
        }
    }
    (out, nw, nh)
}

// ------------------------------------------------------------------ the OCR thread

/// A page to read, rendered by the PDFium worker. `scale` is image pixels per page point.
pub struct Job {
    pub id: DocId,
    pub page: u32,
    pub epoch: u64,
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
}

pub enum Msg {
    Read(Job),
    /// Switch engines, or start this one anew. Pages read before are thrown away by the worker.
    Use(Kind),
}

/// The engine in use and how it is running, for Settings.
#[derive(Clone, Default)]
pub struct Status {
    pub text: String,
    pub error: bool,
}

pub type SharedStatus = Arc<Mutex<Status>>;

pub fn spawn(back: Sender<Req>, status: SharedStatus, ctx: egui::Context) -> Sender<Msg> {
    let (tx, rx) = unbounded();
    std::thread::Builder::new()
        .name("ocr".into())
        .spawn(move || run(rx, back, status, ctx))
        .expect("spawn ocr thread");
    tx
}

fn set(status: &SharedStatus, text: impl Into<String>, error: bool) {
    if let Ok(mut s) = status.lock() {
        *s = Status { text: text.into(), error };
    }
}

fn run(rx: Receiver<Msg>, back: Sender<Req>, status: SharedStatus, ctx: egui::Context) {
    let mut kind = Kind::Windows;
    // Created the first time a page needs reading, so starting Shorui costs nothing.
    let mut engine: Option<Box<dyn Engine>> = None;
    let mut tried = false;
    // Whether Windows' engine reads because the chosen one couldn't start.
    let mut stand_in = false;
    for msg in rx {
        match msg {
            Msg::Use(k) => {
                // Also the same one: its files may be there only now.
                (kind, engine, tried, stand_in) = (k, None, false, false);
            }
            Msg::Read(job) => {
                if !tried {
                    tried = true;
                    (engine, stand_in) = load(kind, &status);
                    ctx.request_repaint();
                }
                let lines = engine.as_mut().and_then(|e| e.recognise(&job.bgra, job.width, job.height));
                let result = lines.map(|lines| columns::arrange(to_points(lines, job.scale)));
                let _ = back.send(Req::Ocr { id: job.id, page: job.page, epoch: job.epoch, kind, stand_in, result });
            }
        }
    }
}

/// The engine, and whether it only stands in for the chosen one.
fn load(kind: Kind, status: &SharedStatus) -> (Option<Box<dyn Engine>>, bool) {
    if kind.neural() {
        match crate::neural::Neural::load(&crate::neural::dir(), kind) {
            Ok(n) => {
                set(status, n.describe(), false);
                return (Some(Box::new(n)), false);
            }
            Err(e) => {
                // Not for the problem log: it's only started when someone reads a scan.
                set(status, fill("Neural OCR didn't start, so Windows OCR is reading instead. {why}", &[("why", &e)]), true);
            }
        }
    } else {
        set(status, tr("Windows OCR, in the languages installed in Windows."), false);
    }
    match Windows::new() {
        Some(w) => (Some(Box::new(w)), kind.neural()),
        None => {
            set(status, tr("No OCR language is installed in Windows."), true);
            (None, kind.neural())
        }
    }
}

/// Flattens lines into the text layer's characters, in page points, with a line break after each.
pub fn to_points(lines: Lines, scale: f32) -> Recognised {
    let (mut chars, mut boxes) = (Vec::new(), Vec::new());
    for line in lines {
        for (c, b) in line {
            chars.push(c);
            boxes.push(if b == [0.0; 4] { b } else { [b[0] / scale, b[1] / scale, b[2] / scale, b[3] / scale] });
        }
        chars.extend(['\r', '\n']);
        boxes.extend([[0.0; 4], [0.0; 4]]);
    }
    (chars, boxes)
}

// ------------------------------------------------------------------ disk cache

/// Where downloaded engines and cached text live: `%LOCALAPPDATA%\Shorui`, or the folder of a portable copy.
pub fn data_dir() -> PathBuf {
    crate::place::data().unwrap_or_else(|| std::env::temp_dir().join("Shorui"))
}

const CACHE_MAGIC: &[u8; 8] = b"SHOCR01\n";
/// The cache is trimmed, oldest files first, when it grows past this.
const CACHE_LIMIT: u64 = 256 << 20;

/// Identifies a file's contents cheaply: its size plus the first and last mebibyte.
pub fn file_key(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut h = Sha256::new();
    h.update(len.to_le_bytes());
    let mut buf = vec![0u8; 1 << 20];
    let n = f.read(&mut buf).ok()?;
    h.update(&buf[..n]);
    if len > buf.len() as u64 {
        f.seek(SeekFrom::Start(len - buf.len() as u64)).ok()?;
        let n = f.read(&mut buf).ok()?;
        h.update(&buf[..n]);
    }
    Some(h.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect())
}

fn cache_path(key: &str, kind: Kind) -> PathBuf {
    // Windows' engine wrote "windows" up to 1.5.1. Those texts have a space after every Japanese letter: they are read again.
    let mark = if kind == Kind::Windows { "windows2" } else { kind.key() };
    data_dir().join("ocr-cache").join(format!("{key}-{mark}.bin"))
}

/// Every page recognised earlier for this file by this engine.
pub fn cache_load(key: &str, kind: Kind) -> Vec<(u32, Recognised)> {
    let mut out = Vec::new();
    let Ok(data) = std::fs::read(cache_path(key, kind)) else { return out };
    if !data.starts_with(CACHE_MAGIC) {
        return out;
    }
    let mut at = CACHE_MAGIC.len();
    let u32_at = |i: usize| data.get(i..i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    while let (Some(page), Some(n)) = (u32_at(at), u32_at(at + 4)) {
        let n = n as usize;
        let end = at + 8 + n * 20;
        if end > data.len() {
            break; // a record cut short by a crash
        }
        let (mut chars, mut boxes) = (Vec::with_capacity(n), Vec::with_capacity(n));
        for k in 0..n {
            let r = at + 8 + k * 20;
            let f = |i: usize| f32::from_le_bytes(data[r + 4 + i * 4..r + 8 + i * 4].try_into().unwrap());
            chars.push(char::from_u32(u32_at(r).unwrap_or(0xfffd)).unwrap_or('\u{fffd}'));
            boxes.push([f(0), f(1), f(2), f(3)]);
        }
        // Kept by 1.6.1 or older, columns may still be mixed.
        out.push((page, columns::arrange((chars, boxes))));
        at = end;
    }
    out
}

/// Appends one recognised page to the file's cache.
pub fn cache_store(key: &str, kind: Kind, page: u32, r: &Recognised) {
    let path = cache_path(key, kind);
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let new = !path.exists();
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
    let mut buf = Vec::with_capacity(8 + r.0.len() * 20 + if new { 8 } else { 0 });
    if new {
        buf.extend_from_slice(CACHE_MAGIC);
    }
    buf.extend_from_slice(&page.to_le_bytes());
    buf.extend_from_slice(&(r.0.len() as u32).to_le_bytes());
    for (c, b) in r.0.iter().zip(&r.1) {
        buf.extend_from_slice(&(*c as u32).to_le_bytes());
        for v in b {
            buf.extend_from_slice(&v.to_le_bytes());
        }
    }
    let _ = f.write_all(&buf);
}

/// Deletes what was read of this file, by whichever engine.
pub fn cache_forget(key: &str) {
    forget_in(&data_dir().join("ocr-cache"), key);
}

/// Under every name an engine ever had, so none that came later is forgotten here, nor what an older Shorui kept.
fn forget_in(dir: &Path, key: &str) {
    for by in crate::cache_guard::READ_BY {
        crate::cache_guard::remove_scan(&dir.join(format!("{key}-{by}.bin")));
    }
}

/// Deletes the oldest cache files while the cache is larger than its limit.
pub fn cache_trim() {
    let Ok(entries) = std::fs::read_dir(data_dir().join("ocr-cache")) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            if !crate::cache_guard::scan_name(&e.path()) { return None; }
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, len, path) in files {
        if total <= CACHE_LIMIT {
            break;
        }
        // One that can't go (held, or not recognised) is left out of the count too: otherwise it would make
        // every start take all the others.
        let _ = crate::cache_guard::remove_scan(&path);
        total -= len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn japanese_words_have_no_spaces() {
        let line = |words: &[&str]| {
            let mut out = Vec::new();
            words.iter().enumerate().for_each(|(k, w)| add_word(&mut out, w, [k as f32 * 20.0, 0.0, k as f32 * 20.0 + 10.0, 10.0]));
            out
        };
        let text = |words: &[&str]| line(words).into_iter().map(|c| c.0).collect::<String>();
        assert_eq!(text(&["日", "本", "語", "を", "、", "読む"]), "日本語を、読む");
        assert_eq!(text(&["two", "words"]), "two words");
        assert_eq!(text(&["日本", "PDF", "語"]), "日本 PDF 語");
        assert_eq!(line(&["ab"])[1].1, [5.0, 0.0, 10.0, 10.0]);
    }

    /// After a redaction nothing that was read of the old file stays, whichever engine read it.
    #[test]
    fn what_was_read_is_forgotten_for_every_engine() {
        let root = std::env::temp_dir().join(format!("shorui-forget-{}", std::process::id()));
        let dir = root.join("Shorui").join("ocr-cache");
        std::fs::create_dir_all(&dir).unwrap();
        let (key, other) = ("0".repeat(32), "1".repeat(32));
        let names = Kind::all().map(|k| cache_path(&key, k).file_name().unwrap().to_owned()).chain([format!("{key}-windows.bin").into()]);
        let mut kept = 0;
        for name in names {
            let mut page = CACHE_MAGIC.to_vec();
            page.extend([0; 8]);
            std::fs::write(dir.join(name), &page).unwrap();
            std::fs::write(dir.join(format!("{other}-latin.bin")), &page).unwrap();
            kept += 1;
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), kept + 1);
        forget_in(&dir, &key);
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name()).collect();
        assert_eq!(left, [std::ffi::OsString::from(format!("{other}-latin.bin"))]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// What the setup may remove has to know every name the cache uses.
    #[test]
    fn kept_text_can_be_removed() {
        let key = "0".repeat(32);
        for kind in Kind::all() {
            assert!(crate::cache_guard::scan_name(&cache_path(&key, kind)));
        }
        assert!(crate::cache_guard::scan_name(&cache_path(&key, Kind::Windows).with_file_name(format!("{key}-windows.bin"))));
    }
}
