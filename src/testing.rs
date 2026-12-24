//! For tests: a folder of their own in place of the user's, and made-up PDFs.

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock},
};

/// Settings, kept scans and made-up files go here, in the build folder. Call it before anything looks for them.
pub fn folder() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let dir = exe.ancestors().nth(2).unwrap().join("shorui-tests");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // No test looks for updates.
        std::fs::write(dir.join("settings.txt"), "auto_update=false\nlanguage=en\n").unwrap();
        unsafe { std::env::set_var("SHORUI_CONFIG_DIR", &dir) };
        dir
    })
    .clone()
}

/// PDFium is there once, and can't do two things at once: tests that use it take turns.
pub fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn pdfium() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/pdfium/pdfium.dll")
}

/// What a page of a made-up PDF shows.
#[derive(Clone, Copy)]
pub enum Page<'a> {
    Text(&'a str),
    /// What the page draws, as it is written in the file.
    Raw(&'a str),
    /// The same inside a form that is drawn at half its size, 50 points to the right.
    Form(&'a str),
    /// A grey picture of this many dots each way, like a scan.
    Scan(u32),
}

/// A PDF with these pages, each 400 by 600 points. `signed`: with a signature. `more`: bytes nobody needs, in the
/// middle of the file.
pub fn pdf(pages: &[Page], signed: bool, more: usize) -> Vec<u8> {
    pdf_with(pages, signed, more, &With::default())
}

/// What else is in a made-up PDF, as it is written in the file. Page `k` is object 7 + 3 * k, and `parts` come after
/// the pages.
pub struct With<'a> {
    pub page: &'a dyn Fn(usize) -> String,
    pub all_pages: &'a str,
    pub root: &'a str,
    pub parts: &'a [&'a str],
}

impl Default for With<'_> {
    fn default() -> Self {
        Self { page: &|_| "/MediaBox[0 0 400 600]".into(), all_pages: "", root: "", parts: &[] }
    }
}

pub fn pdf_with(pages: &[Page], signed: bool, more: usize, with: &With) -> Vec<u8> {
    let text = |s: String| s.into_bytes();
    let stream = |head: &str, data: &[u8]| {
        let mut p = format!("<<{head}/Length {}>>stream\n", data.len()).into_bytes();
        p.extend_from_slice(data);
        p.extend_from_slice(b"\nendstream");
        p
    };
    let first = 7;
    let kids: String = (0..pages.len()).map(|k| format!("{} 0 R ", first + 3 * k)).collect();
    let form = if signed { "/AcroForm<</Fields[4 0 R]/SigFlags 3>>" } else { "" };
    let mut parts = vec![
        text(format!("<</Type/Catalog/Pages 2 0 R{form}{}>>", with.root)),
        text(format!("<</Type/Pages/Kids[{kids}]/Count {}{}>>", pages.len(), with.all_pages)),
        text("<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".into()),
        text("<</FT/Sig/T(Signed)/V 5 0 R>>".into()),
        text("<</Type/Sig/Filter/Adobe.PPKLite/SubFilter/adbe.pkcs7.detached/ByteRange[0 9 20 9]/Contents<30820101>>>".into()),
        stream("", &vec![b'x'; more]),
    ];
    for (k, p) in pages.iter().enumerate() {
        let n = first + 3 * k;
        parts.push(text(format!(
            "<</Type/Page/Parent 2 0 R{}/Resources<</Font<</F 3 0 R>>/XObject<</I {} 0 R>>>>/Contents {} 0 R>>",
            (with.page)(k),
            n + 2,
            n + 1
        )));
        match p {
            Page::Text(t) => {
                parts.push(stream("", format!("BT /F 20 Tf 40 500 Td ({t}) Tj ET").as_bytes()));
                parts.push(text("null".into()));
            }
            Page::Raw(t) => {
                parts.push(stream("", t.as_bytes()));
                parts.push(text("null".into()));
            }
            Page::Form(t) => {
                parts.push(stream("", b"q 1 0 0 1 50 0 cm /I Do Q"));
                parts.push(stream("/Type/XObject/Subtype/Form/BBox[0 0 400 600]/Matrix[.5 0 0 .5 0 0]", t.as_bytes()));
            }
            Page::Scan(side) => {
                parts.push(stream("", b"q 400 0 0 600 0 0 cm /I Do Q"));
                let head = format!("/Type/XObject/Subtype/Image/Width {side}/Height {side}/ColorSpace/DeviceGray/BitsPerComponent 8");
                parts.push(stream(&head, &vec![200; (side * side) as usize]));
            }
        }
    }
    parts.extend(with.parts.iter().map(|p| text(p.to_string())));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut at = Vec::new();
    for (k, p) in parts.iter().enumerate() {
        at.push(out.len());
        out.extend(format!("{} 0 obj", k + 1).into_bytes());
        out.extend_from_slice(p);
        out.extend_from_slice(b"endobj\n");
    }
    let start = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).into_bytes());
    at.iter().for_each(|a| out.extend(format!("{a:010} 00000 n \n").into_bytes()));
    out.extend(format!("trailer<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF", at.len() + 1).into_bytes());
    out
}

/// The same as a file with this name.
pub fn file(name: &str, pages: &[Page], signed: bool, more: usize) -> PathBuf {
    let path = folder().join(name);
    std::fs::write(&path, pdf(pages, signed, more)).unwrap();
    path
}
