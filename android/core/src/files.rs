// SPDX-License-Identifier: GPL-3.0-only

//! Takes the place of src/books/files.rs. Books in a folder you picked belong to Android's file
//! manager: they are known by an address, "content://...", and only the app's Kotlin side can open
//! it (Files.kt). After a "#" comes the path to show, "/Books/Sea stories/Moby Dick.epub", so the
//! name of the file is at the end, as in a real path.

use std::{
    collections::HashSet,
    fs::File,
    io::{Error, ErrorKind},
    os::fd::FromRawFd,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JClass, JObject, JString, JValue},
};

static JAVA: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();
/// What the folders held when they were last looked through. Asking for one book after the other
/// is slow.
static SEEN: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

pub fn init(env: &mut JNIEnv, class: JClass) -> bool {
    let (Ok(vm), Ok(class)) = (env.get_java_vm(), env.new_global_ref(class)) else { return false };
    JAVA.set((vm, class)).is_ok()
}

fn address(path: &Path) -> Option<&str> {
    path.to_str().filter(|p| p.starts_with("content://"))
}

/// Calls a static method of Native.kt that takes a text.
fn ask<T>(name: &str, kind: &str, arg: &str, get: impl FnOnce(&mut JNIEnv, jni::objects::JValueOwned) -> jni::errors::Result<T>) -> Option<T> {
    let (vm, class) = JAVA.get()?;
    let mut env = vm.attach_current_thread().ok()?;
    let out = env.with_local_frame(16, |env| {
        let arg = JObject::from(env.new_string(arg)?);
        let class: &JClass = class.as_obj().into();
        let v = env.call_static_method(class, name, kind, &[JValue::Object(&arg)])?;
        get(env, v)
    });
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    out.ok()
}

pub fn open(path: &Path) -> std::io::Result<File> {
    let Some(a) = address(path) else { return File::open(path) };
    match ask("open", "(Ljava/lang/String;)I", a, |_, v| v.i()) {
        // Ours alone: Kotlin let go of it.
        Some(fd) if fd >= 0 => Ok(unsafe { File::from_raw_fd(fd) }),
        _ => Err(Error::new(ErrorKind::NotFound, crate::words::tr("The file can't be read."))),
    }
}

pub fn exists(path: &Path) -> bool {
    if address(path).is_none() {
        return path.is_file();
    }
    if SEEN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.contains(path)) {
        return true;
    }
    open(path).is_ok()
}

pub fn absolute(path: &Path) -> PathBuf {
    path.to_path_buf()
}

pub fn list(folder: &Path, most: usize, wanted: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let Some(a) = address(folder) else { return Vec::new() };
    let all = ask("list", "(Ljava/lang/String;)Ljava/lang/String;", a, |env, v| {
        let s = JString::from(v.l()?);
        Ok(env.get_string(&s)?.into())
    });
    let all: String = all.unwrap_or_default();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_default();
    // What is gone from this folder is gone.
    let inside = format!("{}/", a.split_once('#').map_or(a, |f| f.1));
    seen.retain(|p| !p.to_str().and_then(|p| p.split_once('#')).is_some_and(|f| f.1.starts_with(&inside)));
    seen.extend(all.lines().map(PathBuf::from));
    all.lines().map(PathBuf::from).filter(|p| wanted(p)).take(most).collect()
}
