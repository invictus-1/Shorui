#[path = "assets/version.rs"]
mod version;

use std::{env, fs, path::PathBuf};

// Copies the vendored PDFium library next to the built executable.
fn main() {
    println!("cargo:rerun-if-changed=vendor/pdfium/pdfium.dll");
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    version::embed(&root, "Shorui", "shorui.exe");
    let src = root.join("vendor/pdfium/pdfium.dll");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    // OUT_DIR is target/<profile>/build/<pkg>-<hash>/out
    if let Some(profile_dir) = out.ancestors().nth(3) {
        let dst = profile_dir.join("pdfium.dll");
        if fs::read(&src).ok() != fs::read(&dst).ok() {
            fs::copy(&src, &dst).expect("copy pdfium.dll next to the executable");
        }
    }
}
