//! The icon and version details of both exes, for their build scripts.

use std::{env, fs, path::PathBuf};

/// `root` is the folder with `assets`. `name` is what Windows shows, `file` the exe's name.
pub fn embed(root: &std::path::Path, name: &str, file: &str) {
    let icon = root.join("assets/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed={}", root.join("assets/version.rs").display());
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = format!("{},0", version.replace('.', ","));
    let values = [
        ("CompanyName", "invictus-1"),
        ("FileDescription", name),
        ("FileVersion", &version),
        ("LegalCopyright", "Copyright (c) 2026 invictus-1. GPLv3 with additional terms."),
        ("OriginalFilename", file),
        ("ProductName", "Shorui"),
        ("ProductVersion", &version),
    ];
    let values: String = values.iter().map(|(k, v)| format!("VALUE \"{k}\", \"{v}\"\n")).collect();
    let rc = format!(
        "#pragma code_page(65001)\n1 ICON \"{}\"\n1 VERSIONINFO\nFILEVERSION {numbers}\nPRODUCTVERSION {numbers}\nFILEOS 0x40004\nFILETYPE 1\n\
         BEGIN\nBLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904b0\"\nBEGIN\n{values}END\nEND\n\
         BLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x409, 1200\nEND\nEND\n",
        icon.display().to_string().replace('\\', "/")
    );
    let path = PathBuf::from(env::var("OUT_DIR").unwrap()).join("app.rc");
    fs::write(&path, rc).unwrap();
    embed_resource::compile(&path, embed_resource::NONE).manifest_optional().unwrap();
}
