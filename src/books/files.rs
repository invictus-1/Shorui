//! Where books are read from. On Android they can belong to another app, and then have an address
//! instead of a path: see android/core/src/files.rs, which takes the place of this file there.

use std::{
    fs::File,
    path::{Path, PathBuf},
};

pub fn open(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

pub fn exists(path: &Path) -> bool {
    path.is_file()
}

pub fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Every file in a folder and the folders in it, until `most` are found that `wanted` likes.
pub fn list(folder: &Path, most: usize, wanted: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let (mut out, mut todo) = (Vec::new(), vec![(folder.to_path_buf(), 0)]);
    while let Some((dir, depth)) = todo.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            // Links could go round in circles.
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() && depth < 8 {
                todo.push((e.path(), depth + 1));
            } else if kind.is_file() && wanted(&e.path()) {
                out.push(e.path());
            }
        }
        if out.len() > most {
            break;
        }
    }
    out
}
