#[path = "../assets/version.rs"]
mod version;

use std::{env, fs, path::PathBuf};

// Packs the release build of Shorui and PDFium into the installer, compressed.
fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).parent().unwrap().to_path_buf();
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let exe = root.join("target/release/shorui.exe");
    let dll = root.join("vendor/pdfium/pdfium.dll");
    version::embed(&root, "Shorui Setup", "Shorui-Setup.exe");
    // The setup runs from the Downloads folder: its libraries come from Windows, never from there.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");

    // The optional neural OCR needs Microsoft's C++ runtime, which a fresh Windows does not have.
    let runtime = ["msvcp140", "msvcp140_1", "vcruntime140", "vcruntime140_1"].map(|n| (root.join(format!("vendor/vcruntime/{n}.dll")), format!("{n}.dll.z")));
    let mut files = vec![(exe, "shorui.exe.z".to_string()), (dll, "pdfium.dll.z".to_string())];
    files.extend(runtime);
    for (src, name) in files {
        println!("cargo:rerun-if-changed={}", src.display());
        let bytes = fs::read(&src).unwrap_or_else(|_| {
            panic!("{} is missing. Build the app first: cargo build --release -p shorui", src.display())
        });
        fs::write(out.join(name), miniz_oxide::deflate::compress_to_vec(&bytes, 7)).unwrap();
    }
}
