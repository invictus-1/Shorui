//! Shorui Setup: one exe that installs, updates and removes Shorui for the current user.
//! No administrator rights, no services, nothing outside the install folder, the Start menu
//! shortcut and a handful of per-user registry keys.
//!
//!   shorui-setup.exe                     install (or update) with the window
//!   shorui-setup.exe --silent            install without a window
//!   shorui-setup.exe --uninstall         remove with the window (also: run as uninstall.exe)
//!   shorui-setup.exe --uninstall --silent
//!   --dir <folder>                       install somewhere else
//!   --no-register                        files only: no shortcuts, no registry

#![cfg_attr(not(any(debug_assertions, test)), windows_subsystem = "windows")]

mod forget;
#[path = "../../src/cache_guard.rs"]
mod cache_guard;
#[allow(dead_code)]
#[path = "../../src/theme.rs"]
mod theme;
#[allow(dead_code)]
#[path = "../../src/voice.rs"]
mod voice;
#[path = "../../src/words.rs"]
mod words;

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::{
            Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile},
            LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories},
        },
        UI::Shell::{
            DefSubclassProc, FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED,
            SHCNF_IDLIST, SHChangeNotify, SHGetKnownFolderPath, SetWindowSubclass, ShellLink,
        },
        UI::WindowsAndMessaging::{
            IDYES, MB_ICONINFORMATION, MB_OK, MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
            SetWindowPos, WM_NCCALCSIZE,
        },
    },
    core::{GUID, HSTRING, Interface},
};

use shorui_problems::quietly;

use egui::accesskit::Live;
use egui::{Color32, CornerRadius, Id, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use theme::*;
use words::{fill, key, tr};

static APP_EXE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shorui.exe.z"));
static PDFIUM_DLL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pdfium.dll.z"));
/// Microsoft's C++ runtime, for the optional neural OCR. Beside shorui.exe is where Windows looks.
static RUNTIME: [(&str, &[u8]); 4] = [
    ("msvcp140.dll", include_bytes!(concat!(env!("OUT_DIR"), "/msvcp140.dll.z"))),
    ("msvcp140_1.dll", include_bytes!(concat!(env!("OUT_DIR"), "/msvcp140_1.dll.z"))),
    ("vcruntime140.dll", include_bytes!(concat!(env!("OUT_DIR"), "/vcruntime140.dll.z"))),
    ("vcruntime140_1.dll", include_bytes!(concat!(env!("OUT_DIR"), "/vcruntime140_1.dll.z"))),
];
/// Put in a `licenses` folder beside the app.
static LICENSES: [(&str, &[u8]); 5] = [
    ("LICENSE.txt", include_bytes!("../../LICENSE")),
    ("ADDITIONAL-TERMS.md", include_bytes!("../../ADDITIONAL-TERMS.md")),
    ("THIRD_PARTY.md", include_bytes!("../../THIRD_PARTY.md")),
    ("PDFium.txt", include_bytes!("../../vendor/pdfium/LICENSE")),
    ("Rust libraries.txt", include_bytes!("../../assets/rust-libraries.txt")),
];
const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Shorui";

// ------------------------------------------------------------------ the actual work

#[derive(Clone)]
struct Opts {
    dir: PathBuf,
    register: bool,
    desktop: bool,
    remove_records: bool,
}

fn default_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Programs").join("Shorui")
}

/// Where Windows keeps a folder. The desktop may have been moved, to OneDrive for example.
fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as _));
        path.map(PathBuf::from)
    }
}

fn start_menu_link() -> Option<PathBuf> {
    Some(known_folder(&FOLDERID_Programs)?.join("Shorui.lnk"))
}

fn desktop_link() -> Option<PathBuf> {
    Some(known_folder(&FOLDERID_Desktop)?.join("Shorui.lnk"))
}

fn opens(link: &Path, exe: &Path) -> bool {
    use windows::Win32::System::Com::STGM_READ;
    if forget::is_link(link) || !forget::no_links(link) {
        return false;
    }
    let target = || -> windows::core::Result<PathBuf> {
        let mut text = [0u16; 1024];
        // SAFETY: COM is initialized on this thread and both buffers outlive the call.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell.cast::<IPersistFile>()?.Load(&HSTRING::from(link.as_os_str()), STGM_READ)?;
            shell.GetPath(&mut text, std::ptr::null_mut(), 0)?;
        }
        let end = text.iter().position(|&n| n == 0).unwrap_or(0);
        Ok(PathBuf::from(String::from_utf16_lossy(&text[..end])))
    };
    target().is_ok_and(|p| p.as_os_str().eq_ignore_ascii_case(exe))
}

fn make_link(link: &Path, target: &Path) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell.SetPath(&HSTRING::from(target.as_os_str()))?;
        shell.SetDescription(&HSTRING::from(tr("Shorui PDF reader")))?;
        shell.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
    }
}

fn system(exe: &str) -> PathBuf {
    std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| r"C:\Windows".into()).join(exe)
}

fn unpack(packed: &[u8]) -> Result<Vec<u8>, String> {
    miniz_oxide::inflate::decompress_to_vec(packed).map_err(|_| tr("The installer is damaged.").to_string())
}

fn explain(e: std::io::Error, path: &Path) -> String {
    // 32 = sharing violation, 5 = access denied: the app is running.
    if matches!(e.raw_os_error(), Some(32 | 5)) {
        tr("Shorui is open. Close it and try again.").to_string()
    } else {
        fill("Can't write {file}. {why}", &[("file", &path.display()), ("why", &e)])
    }
}

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(end);
    p.into()
}

/// Every text of `ADDITIONAL-TERMS.md` a Shorui setup has ever put in place (SHA-256, with Windows line ends
/// made plain). When the file changes, add the new text's and keep the old ones: installs of earlier versions
/// still have them, and they must stay upgradable and removable.
const KNOWN_TERMS: [&str; 1] = ["925f4f065eac440842f1854bf80999ed6a6695259533535d1521beea1cf20b58"];

/// The terms file there is one a Shorui setup wrote.
fn our_terms(dir: &Path) -> bool {
    use sha2::{Digest, Sha256};
    let terms = dir.join("licenses/ADDITIONAL-TERMS.md");
    !forget::is_link(&terms) && std::fs::metadata(&terms).is_ok_and(|m| m.is_file() && m.len() <= 128 * 1024)
        && std::fs::read(&terms).is_ok_and(|b| {
            let text = String::from_utf8_lossy(&b).replace("\r\n", "\n");
            let hash: String = Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
            KNOWN_TERMS.contains(&hash.as_str())
        })
}

fn check_files(dir: &Path, installing: bool) -> Result<(), String> {
    if !forget::ordinary_folder(dir) || !forget::ordinary_folder(&dir.join("licenses")) {
        return Err(tr("Shorui found a link, so nothing was changed.").into());
    }
    let mut occupied = false;
    let mut leftovers = Vec::new();
    let files = ["shorui.exe", "uninstall.exe", "pdfium.dll"].into_iter().chain(RUNTIME.map(|p| p.0)).map(|n| dir.join(n))
        .chain(LICENSES.map(|(name, _)| dir.join("licenses").join(name)));
    for path in files {
        // What a setup that was cut off left beside its files. A plain file of that name is one of ours, and is
        // cleared once the folder is known to be ours. A link or a folder is not.
        for left in [".new", ".old"].map(|end| beside(&path, end)).into_iter().filter(|_| installing) {
            match std::fs::symlink_metadata(&left) {
                Ok(m) if m.is_file() && !m.file_type().is_symlink() => leftovers.push(left),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err(tr("An earlier setup left something here that isn't a plain file. Check this folder before trying again.").into()),
            }
        }
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() && !forget::is_link(&path) => occupied = true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(tr("Shorui couldn't check the files here, so nothing was changed.").into()),
        }
    }
    // Ours: its terms are a text a Shorui setup wrote. Installs from before 0.6.0 have none: then the three
    // programs must all be there. A removal cut short keeps the terms till last, so it can be tried again.
    let complete = ["shorui.exe", "pdfium.dll", "uninstall.exe"].iter().all(|n| dir.join(n).is_file());
    let without_terms = !dir.join("licenses/ADDITIONAL-TERMS.md").exists();
    if occupied && !(our_terms(dir) || (without_terms && complete)) {
        return Err(tr("These files don't match a Shorui installation. Check the folder before trying again.").into());
    }
    for left in leftovers {
        if !forget::is_link(&left) {
            std::fs::remove_file(&left).map_err(|e| explain(e, &left))?;
        }
    }
    Ok(())
}

#[test]
fn setup_respects_existing_files() {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("shorui-inventory-{now}"));
    std::fs::create_dir(&dir).unwrap();
    assert!(check_files(&dir, true).is_ok());
    std::fs::File::create_new(dir.join("pdfium.dll")).unwrap();
    assert!(check_files(&dir, false).is_err() && check_files(&dir, true).is_err());
    std::fs::create_dir(dir.join("licenses")).unwrap();
    std::fs::File::create_new(dir.join("licenses/ADDITIONAL-TERMS.md")).unwrap().write_all(LICENSES[1].1).unwrap();
    for name in ["shorui.exe","uninstall.exe"] { std::fs::File::create_new(dir.join(name)).unwrap(); }
    assert!(check_files(&dir, false).is_ok());
    // A setup that was cut off: its plain leftovers go, a folder in their place stops it.
    std::fs::File::create_new(dir.join("shorui.exe.old")).unwrap();
    std::fs::File::create_new(dir.join("licenses/ADDITIONAL-TERMS.md.new")).unwrap();
    assert!(check_files(&dir, true).is_ok());
    assert!(!dir.join("shorui.exe.old").exists() && !dir.join("licenses/ADDITIONAL-TERMS.md.new").exists());
    std::fs::create_dir(dir.join("pdfium.dll.new")).unwrap();
    assert!(check_files(&dir, true).is_err() && dir.join("pdfium.dll.new").is_dir());
    std::fs::remove_dir(dir.join("pdfium.dll.new")).unwrap();
    // A removal that stopped after shorui.exe went (a DLL was held): still ours, so it can be tried again.
    std::fs::remove_file(dir.join("shorui.exe")).unwrap();
    assert!(check_files(&dir, false).is_ok() && check_files(&dir, true).is_ok());
    // Terms no Shorui setup wrote: someone else's folder.
    std::fs::write(dir.join("licenses/ADDITIONAL-TERMS.md"), "Other terms").unwrap();
    assert!(check_files(&dir, false).is_err() && check_files(&dir, true).is_err());
    // An install from before 0.6.0 had no terms file: the three programs show it's Shorui.
    std::fs::remove_file(dir.join("licenses/ADDITIONAL-TERMS.md")).unwrap();
    assert!(check_files(&dir, false).is_err());
    std::fs::File::create_new(dir.join("shorui.exe")).unwrap();
    assert!(check_files(&dir, false).is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_terms_shipped_now_are_known() {
    let dir = std::env::temp_dir().join(format!("shorui-terms-{}", std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    std::fs::create_dir_all(dir.join("licenses")).unwrap();
    let (_, text) = LICENSES.iter().find(|(n, _)| *n == "ADDITIONAL-TERMS.md").unwrap();
    std::fs::write(dir.join("licenses/ADDITIONAL-TERMS.md"), text).unwrap();
    // If this fails, ADDITIONAL-TERMS.md changed: add its new hash to KNOWN_TERMS, and keep the old ones.
    assert!(our_terms(&dir));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Puts new files in place, all or none: everything is written next to its target first, then
/// swapped. If one can't be swapped, the old files come back.
fn replace(files: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    let tidy = |end: &str| files.iter().for_each(|(p, _)| drop(std::fs::remove_file(beside(p, end))));
    for (index, (path, bytes)) in files.iter().enumerate() {
        let new = beside(path, ".new");
        let written = std::fs::File::create_new(&new).and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()));
        written.map_err(|e| {
            for (p, _) in &files[..index] {
                let _ = std::fs::remove_file(beside(p, ".new"));
            }
            fill("Can't write {file}. {why}", &[("file", &path.display()), ("why", &e)])
        })?;
    }
    // Windows lets a running exe be renamed, so see first whether it can be written.
    for (path, _) in files.iter().filter(|(p, _)| p.exists()) {
        if let Err(e) = std::fs::OpenOptions::new().write(true).open(path) {
            tidy(".new");
            return Err(explain(e, path));
        }
    }
    let mut swapped: Vec<(&Path, bool)> = Vec::new();
    for (path, _) in files {
        let (new, old) = (beside(path, ".new"), beside(path, ".old"));
        let had = path.exists();
        let kept = if had { std::fs::rename(path, &old) } else { Ok(()) };
        let result = kept.and_then(|()| {
            std::fs::rename(&new, path).inspect_err(|_| {
                if had {
                    let _ = std::fs::rename(&old, path);
                }
            })
        });
        if let Err(e) = result {
            for (path, had) in swapped.into_iter().rev() {
                let _ = std::fs::remove_file(path);
                if had {
                    let _ = std::fs::rename(beside(path, ".old"), path);
                }
            }
            tidy(".new");
            return Err(explain(e, path));
        }
        swapped.push((path, had));
    }
    tidy(".old");
    Ok(())
}

fn install(o: &Opts, progress: &dyn Fn(&'static str, f32)) -> Result<(), String> {
    progress(key("Creating folder"), 0.05);
    if !forget::ordinary_folder(&o.dir) || !forget::ordinary_folder(&o.dir.join("licenses")) {
        return Err(tr("Choose a folder that isn't a link.").into());
    }
    check_files(&o.dir, true)?;
    std::fs::create_dir_all(&o.dir).map_err(|e| fill("Can't create {folder}. {why}", &[("folder", &o.dir.display()), ("why", &e)]))?;
    let exe = o.dir.join("shorui.exe");
    let uninstaller = o.dir.join("uninstall.exe");

    progress(key("Copying Shorui"), 0.2);
    let mut files = vec![(exe.clone(), unpack(APP_EXE)?), (o.dir.join("pdfium.dll"), unpack(PDFIUM_DLL)?)];
    for (name, data) in RUNTIME {
        files.push((o.dir.join(name), unpack(data)?));
    }
    progress(key("Copying PDF engine"), 0.5);
    let licenses = o.dir.join("licenses");
    std::fs::create_dir_all(&licenses).map_err(|e| explain(e, &licenses))?;
    for (name, text) in LICENSES {
        files.push((licenses.join(name), text.to_vec()));
    }

    progress(key("Adding uninstaller"), 0.75);
    if let Ok(me) = std::env::current_exe() {
        let same = std::fs::canonicalize(&me).ok() == std::fs::canonicalize(&uninstaller).ok();
        if !same {
            files.push((uninstaller.clone(), std::fs::read(&me).map_err(|e| fill("Can't read the uninstaller. {why}", &[("why", &e)]))?));
        }
    }

    replace(&files)?;
    let size: u64 = files.iter().map(|f| f.1.len() as u64).sum();
    if o.register {
        progress(key("Adding shortcuts"), 0.85);
        let link = |to: Option<PathBuf>| -> Result<(), String> {
            let Some(to) = to else { return Ok(()) };
            if !forget::no_links(&to) || forget::is_link(&to) || (to.exists() && !opens(&to,&exe)) {
                return Ok(());
            }
            make_link(&to, &exe).map_err(|e| fill("Can't create the shortcut. {why}", &[("why", &e.message())]))
        };
        link(start_menu_link())?;
        if o.desktop {
            link(desktop_link())?;
        }
        progress(key("Registering"), 0.93);
        register(o, &exe, &uninstaller, size).map_err(|e| fill("Can't register Shorui. {why}", &[("why", &e)]))?;
    }
    progress(key("Finishing"), 1.0);
    Ok(())
}

/// Book files Shorui is offered for.
const BOOKS: [&str; 9] = [".epub", ".mobi", ".azw3", ".azw", ".fb2", ".fbz", ".cbz", ".cbr", ".cb7"];

fn register(o: &Opts, exe: &Path, uninstaller: &Path, size: u64) -> std::io::Result<()> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let open_cmd = format!("\"{}\" \"%1\"", exe.display());

    // Apps & features entry.
    let (k, _) = hkcu.create_subkey(UNINSTALL_KEY)?;
    k.set_value("DisplayName", &"Shorui")?;
    k.set_value("DisplayVersion", &VERSION)?;
    k.set_value("Publisher", &"invictus-1")?;
    k.set_value("InstallLocation", &o.dir.display().to_string())?;
    k.set_value("DisplayIcon", &exe.display().to_string())?;
    k.set_value("UninstallString", &format!("\"{}\" --uninstall", uninstaller.display()))?;
    k.set_value("QuietUninstallString", &format!("\"{}\" --uninstall --silent", uninstaller.display()))?;
    k.set_value("NoModify", &1u32)?;
    k.set_value("NoRepair", &1u32)?;
    k.set_value("EstimatedSize", &((size / 1024) as u32))?;

    // "Open with" for PDFs. This offers Shorui; it does not take over the default.
    let (k, _) = hkcu.create_subkey(r"Software\Classes\Shorui.pdf")?;
    k.set_value("", &tr("PDF document"))?;
    let (k, _) = hkcu.create_subkey(r"Software\Classes\Shorui.pdf\shell\open\command")?;
    k.set_value("", &open_cmd)?;
    let (k, _) = hkcu.create_subkey(r"Software\Classes\.pdf\OpenWithProgids")?;
    k.set_value("Shorui.pdf", &"")?;
    let (k, _) = hkcu.create_subkey(r"Software\Classes\Applications\shorui.exe\shell\open\command")?;
    k.set_value("", &open_cmd)?;
    let (k, _) = hkcu.create_subkey(r"Software\Classes\Applications\shorui.exe\SupportedTypes")?;
    k.set_value(".pdf", &"")?;

    // The same for books.
    let (k, _) = hkcu.create_subkey(r"Software\Classes\Shorui.book")?;
    k.set_value("", &tr("Book||kind of file, as Windows lists it"))?;
    let (k, _) = hkcu.create_subkey(r"Software\Classes\Shorui.book\shell\open\command")?;
    k.set_value("", &open_cmd)?;
    let (types, _) = hkcu.create_subkey(r"Software\Classes\Applications\shorui.exe\SupportedTypes")?;
    let (defaults, _) = hkcu.create_subkey(r"Software\Shorui\Capabilities\FileAssociations")?;
    for ext in BOOKS {
        let (k, _) = hkcu.create_subkey(format!(r"Software\Classes\{ext}\OpenWithProgids"))?;
        k.set_value("Shorui.book", &"")?;
        types.set_value(ext, &"")?;
        defaults.set_value(ext, &"Shorui.book")?;
    }

    // Lists Shorui on Windows' "Default apps" page, where the user can make it the default.
    let (k, _) = hkcu.create_subkey(r"Software\Shorui\Capabilities")?;
    k.set_value("ApplicationName", &"Shorui")?;
    k.set_value("ApplicationDescription", &tr("A fast PDF reader and editor, and a bookshelf."))?;
    let (k, _) = hkcu.create_subkey(r"Software\Shorui\Capabilities\FileAssociations")?;
    k.set_value(".pdf", &"Shorui.pdf")?;
    let (k, _) = hkcu.create_subkey(r"Software\RegisteredApplications")?;
    k.set_value("Shorui", &r"Software\Shorui\Capabilities")?;
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

/// Says what had to stay, or nothing.
fn uninstall(o: &Opts, progress: &dyn Fn(&'static str, f32)) -> Result<String, String> {
    uninstall_as(o, shorui_problems::raised(), progress)
}

/// Windows has Shorui registered in this very folder (letters in any case), and something of it is still there:
/// the app, the uninstaller, or the terms a removal that was cut short leaves till last.
fn belongs_here(dir: &Path, registered: Option<&Path>) -> bool {
    let same = |p: &Path| p.is_absolute() && p.as_os_str().to_string_lossy().to_lowercase() == dir.as_os_str().to_string_lossy().to_lowercase();
    registered.is_some_and(same) && (dir.join("shorui.exe").is_file() || dir.join("uninstall.exe").is_file() || our_terms(dir))
}

#[test]
fn an_empty_directory_is_not_a_registered_installation() {
    let root = std::env::temp_dir().join(format!("registered-{}", std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    std::fs::create_dir(&root).unwrap();
    assert!(!belongs_here(&root, Some(&root)));
    std::fs::File::create_new(root.join("shorui.exe")).unwrap();
    assert!(!belongs_here(&root, None));
    assert!(!belongs_here(&root, Some(&root.join("elsewhere"))));
    assert!(belongs_here(&root, Some(&root)));
    let upper = PathBuf::from(root.to_string_lossy().to_uppercase());
    assert!(belongs_here(&root, Some(&upper)));
    // A removal cut short after shorui.exe went: the uninstaller is still there to finish it.
    std::fs::remove_file(root.join("shorui.exe")).unwrap();
    std::fs::File::create_new(root.join("uninstall.exe")).unwrap();
    assert!(belongs_here(&root, Some(&root)));
    std::fs::remove_dir_all(&root).unwrap();
}

fn uninstall_as(o: &Opts, admin: bool, progress: &dyn Fn(&'static str, f32)) -> Result<String, String> {
    progress(key("Removing Shorui"), 0.15);
    // Anyone could have put the link there, to lead an administrator's rights to a folder that isn't theirs.
    let dir = std::path::absolute(&o.dir).unwrap_or_else(|_| o.dir.clone());
    if !forget::ordinary_folder(&dir) || !forget::ordinary_folder(&dir.join("licenses")) {
        return Err(fill("Shorui couldn't check {folder} or found a link there, so nothing was removed.", &[("folder", &o.dir.display())]));
    }
    // The same for what Shorui kept, and before anything goes: afterwards there would be no uninstaller left.
    let data = std::env::var_os("LOCALAPPDATA").filter(|_| o.register).map(|d| PathBuf::from(d).join("Shorui"));
    if let Some(d) = data.as_ref().filter(|d| !forget::data_folders(d)) {
        return Err(fill("Shorui couldn't check {folder} or found a link there, so nothing was removed.", &[("folder", &d.display())]));
    }
    check_files(&dir, false)?;
    let profile = std::env::var_os("APPDATA").filter(|_| o.register).map(|d| PathBuf::from(d).join("Shorui"));
    if o.register {
        use winreg::{RegKey, enums::HKEY_CURRENT_USER};
        let registered = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY)
            .and_then(|k| k.get_value::<String,_>("InstallLocation")).ok().map(PathBuf::from);
        if !belongs_here(&dir, registered.as_deref()) {
            return Err(tr("This folder doesn't match the registered Shorui installation. Nothing was removed.").into());
        }
        // The roaming folder with the bookshelf is only checked if it is to go (below): left alone, it's no stop.
        if data.is_none() {
            return Err(tr("Shorui couldn't verify its data folders. Nothing was removed.").into());
        }
    }
    let mut left = String::new();
    // shorui.exe last, and the terms after it: if a file is held and this stops, the folder is still known
    // as Shorui's, so removing (or installing) can be tried again.
    for name in ["pdfium.dll"].into_iter().chain(RUNTIME.map(|(name, _)| name)).chain(["shorui.exe"]) {
        let path = o.dir.join(name);
        // Asked every time: a link could have been put there in between.
        if path.exists() && forget::no_links(&dir.join(name)) {
            std::fs::remove_file(&path).map_err(|e| {
                if matches!(e.raw_os_error(), Some(32) | Some(5)) {
                    tr("Shorui is open. Close it and try again.").to_string()
                } else {
                    fill("Can't remove {file}. {why}", &[("file", &path.display()), ("why", &e)])
                }
            })?;
        }
    }
    let licenses = o.dir.join("licenses");
    // Check again before touching the notices.
    let mut notices: Vec<_> = LICENSES.iter().map(|(name, _)| *name).collect();
    notices.sort_by_key(|n| *n == "ADDITIONAL-TERMS.md");
    for name in notices.into_iter().filter(|_| !forget::is_link(&licenses)) {
        let _ = std::fs::remove_file(licenses.join(name));
    }
    let _ = std::fs::remove_dir(licenses);
    if o.register {
        // The list of problems, text read from scans, the neural engine, and what WebView2 kept.
        // Leave settings and the bookshelf by default, including for silent removal.
        if let Some(data) = data {
            left = forget::forget(&data, admin);
        }
        if o.remove_records {
            let expected = known_folder(&windows::Win32::UI::Shell::FOLDERID_RoamingAppData).map(|p| p.join("Shorui"));
            let same = |p: &PathBuf| expected.as_ref().is_some_and(|e| e.to_string_lossy().to_lowercase() == p.to_string_lossy().to_lowercase());
            if !profile.as_ref().is_some_and(|p| same(p) && forget::ordinary_folder(&p.join("books")) && forget::records(p)) {
                left = words::sentences(&[&left, tr("Some records could not be verified or removed.")]);
            }
        }
        progress(key("Removing shortcuts"), 0.6);
        for link in [start_menu_link(), desktop_link()].into_iter().flatten() {
            if opens(&link, &dir.join("shorui.exe")) {
                let _ = std::fs::remove_file(link);
            }
        }
        progress(key("Cleaning up"), 0.8);
        use winreg::{RegKey, enums::HKEY_CURRENT_USER};
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        // Only keys this installer created.
        let _ = hkcu.delete_subkey_all(UNINSTALL_KEY);
        let _ = hkcu.delete_subkey_all(r"Software\Classes\Shorui.pdf");
        let _ = hkcu.delete_subkey_all(r"Software\Classes\Shorui.book");
        for ext in BOOKS {
            if let Ok(k) = hkcu.open_subkey_with_flags(format!(r"Software\Classes\{ext}\OpenWithProgids"), winreg::enums::KEY_SET_VALUE) {
                let _ = k.delete_value("Shorui.book");
            }
        }
        let _ = hkcu.delete_subkey_all(r"Software\Classes\Applications\shorui.exe");
        let _ = hkcu.delete_subkey_all(r"Software\Shorui");
        if let Ok(k) = hkcu.open_subkey_with_flags(r"Software\RegisteredApplications", winreg::enums::KEY_SET_VALUE) {
            let _ = k.delete_value("Shorui");
        }
        if let Ok(k) = hkcu.open_subkey_with_flags(r"Software\Classes\.pdf\OpenWithProgids", winreg::enums::KEY_SET_VALUE) {
            let _ = k.delete_value("Shorui.pdf");
        }
    }
    progress(key("Finishing"), 1.0);
    Ok(left)
}

/// A running exe can't be deleted, but it can be moved, on the same drive. The uninstaller steps aside into
/// Windows' folder for temporary files, where Seikatsu or Windows' own cleaning takes it. Its folder goes if
/// (and only if) nothing else is left in it.
fn step_aside(dir: &Path) {
    // The second one for a Temp on another drive.
    let local = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Temp"));
    leave(dir, &[Some(std::env::temp_dir()), local].into_iter().flatten().collect::<Vec<_>>());
}

fn leave(dir: &Path, temps: &[PathBuf]) {
    let uninstaller = dir.join("uninstall.exe");
    // The window may have been open for a while since the last look.
    if !std::path::absolute(&uninstaller).is_ok_and(|u| forget::no_links(&u)) || forget::is_link(&uninstaller) {
        return;
    }
    if std::fs::remove_file(&uninstaller).is_err() {
        // Seikatsu's cleaning knows files with this name. Temp itself may be a link: this has no more rights
        // than any program of the user's (see `main`).
        let time = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis());
        let name = format!("shorui-uninstalled-{}{time}.tmp", std::process::id());
        let _ = temps.iter().any(|t| std::fs::rename(&uninstaller, t.join(&name)).is_ok());
    }
    let _ = std::fs::remove_dir(dir);
}

/// Where Windows has Shorui registered, if it is still there.
fn registered() -> Option<PathBuf> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY).ok()?;
    let dir = PathBuf::from(key.get_value::<String, _>("InstallLocation").ok()?);
    belongs_here(&dir, Some(&dir)).then_some(dir)
}

/// The folder to work in: the one asked for, the one the uninstaller lives in, where Shorui is already, or the
/// usual one.
fn folder(args: &[String], own: Option<PathBuf>, registered: impl FnOnce() -> Option<PathBuf>) -> PathBuf {
    let asked = args.iter().position(|a| a == "--dir").and_then(|i| args.get(i + 1)).map(PathBuf::from);
    asked.or(own).or_else(registered).unwrap_or_else(default_dir)
}

/// Chosen "Run as administrator": whether to say so, and the exit code. A silent call only gets the code.
fn refusal(raised: bool, silent: bool) -> Option<(bool, i32)> {
    raised.then_some((!silent, i32::from(silent)))
}

// ------------------------------------------------------------------ the window

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Install,
    Uninstall,
}

enum Screen {
    Welcome,
    Working,
    Done,
    Failed(String),
}

enum Msg {
    Step(&'static str, f32),
    /// What had to stay when uninstalling, or why it failed.
    Finished(Result<String, String>),
}

struct Setup {
    mode: Mode,
    opts: Opts,
    existing: bool,
    launch: bool,
    screen: Screen,
    /// When the window opened, and when the current screen was entered.
    born: Option<f64>,
    entered: f64,
    step: &'static str,
    target: f32,
    shown: f32,
    result: Option<Result<String, String>>,
    rx: Option<Receiver<Msg>>,
    removed: bool,
    shots: Option<(PathBuf, u32)>,
}

const W: f32 = 620.0;
const H: f32 = 392.0;

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn fade(c: Color32, a: f32) -> Color32 {
    let a = a.clamp(0.0, 1.0);
    Color32::from_rgb((c.r() as f32 * a) as u8, (c.g() as f32 * a) as u8, (c.b() as f32 * a) as u8)
}

// The icon, "Ribbon volume" (assets/make_icon.py), on its 64-unit grid.
const COVER_TOP: Color32 = Color32::from_rgb(0xc4, 0x9a, 0xff);
const COVER_BOTTOM: Color32 = Color32::from_rgb(0x79, 0x42, 0xdc);
const PAGES: Color32 = Color32::from_rgb(0xff, 0xf3, 0xd9);
const SPINE: Color32 = Color32::from_rgb(0x63, 0x34, 0xb7);
const RIBBON: Color32 = Color32::from_rgb(0xff, 0xdb, 0x78);

/// The book from the icon, with its cover filling `cover`. `filled` (0 to 1) lightens it from the bottom.
fn book(p: &egui::Painter, cover: Rect, alpha: f32, filled: f32, lines: f32) {
    let u = cover.width() / 42.0;
    let at = |x: f32, y: f32| cover.min + vec2((x - 11.0) * u, (y - 6.0) * u);
    let rr = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(at(x0, y0), at(x1, y1));
    let round = |r: f32| CornerRadius::same((r * u).round() as u8);
    // The cover, light at the top and deeper below, in bands.
    let bands = 26;
    for b in 0..bands {
        let (t0, t1) = (b as f32 / bands as f32, (b + 1) as f32 / bands as f32);
        let band = Rect::from_x_y_ranges(cover.x_range().expand(2.0), cover.min.y + cover.height() * t0..=cover.min.y + cover.height() * t1 + 0.5);
        let c = COVER_TOP.lerp_to_gamma(COVER_BOTTOM, (t0 + t1) / 2.0);
        p.with_clip_rect(band.intersect(p.clip_rect())).rect_filled(cover, round(7.0), fade(c, alpha));
    }
    if filled > 0.0 {
        let fill = Rect::from_min_max(pos2(cover.min.x, cover.max.y - cover.height() * filled), cover.max);
        p.with_clip_rect(fill.intersect(p.clip_rect())).rect_filled(cover, round(7.0), fade(COVER_TOP, alpha));
    }
    p.rect_filled(rr(14.0, 45.0, 53.0, 55.0), round(4.0), fade(PAGES, alpha));
    p.rect_filled(rr(19.0, 7.0, 22.0, 43.0), round(1.0), fade(SPINE, alpha));
    // The gold ribbon. Its notch makes it concave: two convex halves and a patch over the seam.
    let gold = fade(RIBBON, alpha);
    let poly = |pts: &[(f32, f32)]| egui::Shape::convex_polygon(pts.iter().map(|&(x, y)| at(x, y)).collect(), gold, Stroke::NONE);
    p.add(poly(&[(33.0, 46.0), (38.0, 46.0), (38.0, 56.0), (33.0, 60.0)]));
    p.add(poly(&[(38.0, 46.0), (44.0, 46.0), (44.0, 60.0), (38.0, 56.0)]));
    p.rect_filled(rr(36.0, 46.0, 40.0, 56.0), 0, gold);
    // Two lines of the title, with round ends.
    if lines > 0.01 {
        for (x0, x1, y) in [(29.0, 46.0, 20.0), (29.0, 40.0, 28.0)] {
            p.rect_filled(rr(x0 - 2.0, y - 2.0, x1 + 2.0, y + 2.0), round(2.0), fade(PAGES, alpha * lines));
        }
    }
}

impl Setup {
    fn begin(&mut self, ctx: &egui::Context, now: f64) {
        let (tx, rx) = channel();
        let (opts, mode, ctx) = (self.opts.clone(), self.mode, ctx.clone());
        std::thread::spawn(move || {
            let progress = |step: &'static str, p: f32| {
                let _ = tx.send(Msg::Step(step, p));
                ctx.request_repaint();
            };
            let result = match mode {
                Mode::Install => install(&opts, &progress).map(|()| String::new()),
                Mode::Uninstall => uninstall(&opts, &progress),
            };
            let _ = tx.send(Msg::Finished(result));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.result = None;
        self.target = 0.0;
        self.shown = 0.0;
        self.step = key("Starting");
        self.screen = Screen::Working;
        self.entered = now;
    }

    /// The right-hand artwork: the design system's sheets and dot grid, animated.
    fn art(&self, p: &egui::Painter, origin: Pos2, now: f64) {
        let since_born = (now - self.born.unwrap_or(now)) as f32;
        let since_screen = (now - self.entered) as f32;
        let working = matches!(self.screen, Screen::Working);
        let done = matches!(self.screen, Screen::Done);
        let removing = self.mode == Mode::Uninstall && (working || done);
        let progress = if done { 1.0 } else if working { self.shown } else { 0.0 };

        // x, y, w, h, colour, entrance delay, bob phase
        let sheets = [
            (28.0, 60.0, 132.0, 163.0, ACCENT, 0.00, 0.0), // the book from the icon
            (180.0, 108.0, 112.0, 208.0, ACCENT_DEEP, 0.07, 1.7),
            (170.0, -24.0, 84.0, 108.0, ACCENT_BRIGHT, 0.14, 3.1),
            (52.0, 268.0, 84.0, 84.0, BG_300, 0.21, 4.4),
        ];
        let mut rects = [Rect::NOTHING; 4];
        for (i, &(x, y, w, h, color, delay, phase)) in sheets.iter().enumerate() {
            let enter = ease((since_born - delay) / 0.5);
            let bob = (now as f32 * 1.1 + phase).sin() * 3.0;
            // Uninstalling: sheets leave one after another as the work proceeds.
            let leave = if removing { ease((progress - i as f32 * 0.18) / 0.4) } else { 0.0 };
            let alpha = enter * (1.0 - leave);
            let rect = Rect::from_min_size(origin + vec2(x, y + (1.0 - enter) * 40.0 + bob - leave * 24.0), vec2(w, h));
            rects[i] = rect;
            if alpha > 0.01 && i > 0 {
                p.rect_filled(rect, CornerRadius::same(RADIUS_LG), fade(color, alpha));
            }
            if removing && leave > 0.0 {
                p.rect_stroke(rect, CornerRadius::same(RADIUS_LG), Stroke::new(1.0, fade(LINE_STRONG, leave * 0.7)), StrokeKind::Inside);
            }
        }

        // Dot grid on the deep sheet. Idle: a slow wave. Installing: dots light as files land.
        let grid = rects[1];
        let alpha = ease((since_born - 0.3) / 0.5) * if removing { 1.0 - ease(progress / 0.5) } else { 1.0 };
        let (cols, rows) = (5, 10);
        for r in 0..rows {
            for c in 0..cols {
                let i = r * cols + c;
                let wave = 0.38 + 0.2 * (now as f32 * 2.2 - (r as f32) * 0.55 - c as f32 * 0.3).sin();
                let lit = (working || done) && !removing && (i as f32) < progress * (cols * rows) as f32;
                let b = if lit { 1.0 } else { wave };
                let center = grid.min + vec2(24.0 + c as f32 * 16.0, 32.0 + r as f32 * 16.0);
                p.circle_filled(center, if lit { 2.6 } else { 2.0 }, fade(ACCENT_BRIGHT, b * alpha));
            }
        }

        // The icon's book. Installing: its cover fills from the bottom with the light violet.
        let main = rects[0];
        let book_alpha = ease(since_born / 0.5) * if removing { 1.0 - ease(progress / 0.4) } else { 1.0 };
        let filled = if (working || done) && !removing { progress } else { 0.0 };
        // Done: the title lines give way to the check.
        let lines = if done && self.mode == Mode::Install { 1.0 - ease(since_screen / 0.25) } else { 1.0 };
        if book_alpha > 0.01 {
            book(p, main, book_alpha, filled, lines);
        }

        // Done: a check draws itself and a ring opens out.
        if done && self.mode == Mode::Install {
            let c = main.center();
            let ring = ease(since_screen / 0.7);
            if ring < 1.0 {
                p.circle_stroke(c, 34.0 + ring * 70.0, Stroke::new(2.0, fade(ACCENT_BRIGHT, 1.0 - ring)));
            }
            let pts = [c + vec2(-24.0, 2.0), c + vec2(-7.0, 19.0), c + vec2(26.0, -18.0)];
            let (l1, l2) = ((pts[1] - pts[0]).length(), (pts[2] - pts[1]).length());
            let drawn = ease(since_screen / 0.38) * (l1 + l2);
            let stroke = Stroke::new(5.0, ON_ACCENT);
            if drawn > 0.0 {
                let end = pts[0] + (pts[1] - pts[0]) * (drawn / l1).min(1.0);
                p.line_segment([pts[0], end], stroke);
                p.circle_filled(pts[0], 2.5, ON_ACCENT);
                p.circle_filled(end, 2.5, ON_ACCENT);
            }
            if drawn > l1 {
                let end = pts[1] + (pts[2] - pts[1]) * ((drawn - l1) / l2).min(1.0);
                p.line_segment([pts[1], end], stroke);
                p.circle_filled(end, 2.5, ON_ACCENT);
            }
        }
    }

    fn close(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_owned()).font(theme::label()).size(13.0).color(ON_ACCENT)).fill(ACCENT)
}

fn plain(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_owned()).font(theme::label()).size(13.0))
}

impl Setup {
    /// Draws the window. Says where the texts and buttons ended up.
    fn show(&mut self, ui: &mut Ui) -> Rect {
        let ctx = ui.ctx().clone();
        let (now, dt) = ctx.input(|i| (i.time, i.stable_dt.min(0.05)));
        if self.born.is_none() {
            self.born = Some(now);
            self.entered = now;
        }
        // Everything here moves, so paint continuously while the window is up.
        ctx.request_repaint();

        // Progress from the worker.
        if let Some(rx) = &self.rx {
            while let Ok(m) = rx.try_recv() {
                match m {
                    Msg::Step(step, p) => {
                        self.step = step;
                        self.target = p;
                    }
                    Msg::Finished(r) => {
                        if r.is_ok() {
                            self.target = 1.0;
                        }
                        self.result = Some(r);
                    }
                }
            }
        }
        if matches!(self.screen, Screen::Working) {
            // The bar glides to the real progress instead of jumping.
            self.shown += (self.target - self.shown) * (dt * 9.0).min(1.0);
            self.shown = (self.shown + dt * 0.35).min(self.target);
            match &self.result {
                Some(Err(e)) => {
                    self.screen = Screen::Failed(e.clone());
                    self.entered = now;
                }
                Some(Ok(_)) if self.shown > 0.995 => {
                    self.screen = Screen::Done;
                    self.entered = now;
                    self.removed = self.mode == Mode::Uninstall;
                }
                _ => {}
            }
        }

        let full = Rect::from_min_size(Pos2::ZERO, vec2(W, H));
        let p = ui.painter().clone();
        p.rect_filled(full, 0, BG_000);
        self.art(&p.with_clip_rect(full.shrink(1.0)), pos2(312.0, 0.0), now);
        p.rect_stroke(full, 0, Stroke::new(1.0, LINE), StrokeKind::Inside);

        // Drag the window by its top strip; close with the button.
        let strip = ui.interact(Rect::from_min_size(Pos2::ZERO, vec2(W - 48.0, 44.0)), Id::unique("drag"), Sense::DRAG);
        if strip.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let close_rect = Rect::from_min_size(pos2(W - 42.0, 10.0), vec2(32.0, 32.0));
        let closing = ui.scope_builder(egui::UiBuilder::new().max_rect(close_rect), |ui| {
            theme::icon_button(ui, Icon::Close, tr("Close"), true, false).clicked()
        });
        if closing.inner && !matches!(self.screen, Screen::Working) {
            self.close(&ctx);
        }

        // Text column. It slides up a few pixels each time the screen changes.
        let t = ease(((now - self.entered) as f32) / 0.3);
        let column = Rect::from_min_max(pos2(36.0, 52.0 + (1.0 - t) * 10.0), pos2(304.0, H - SPACE_6));
        let ink = fade(INK, t);
        let muted = fade(INK_MUTED, t);
        let mut start = false;
        let mut switch_to_uninstall = false;
        let mut finish = false;
        let used = ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
            ui.spacing_mut().item_spacing.y = SPACE_2;
            // Longer in some languages: then it's set smaller, and only on two lines if that isn't enough.
            let heading = |ui: &mut Ui, text: &str, size: f32| {
                let font = egui::FontId::new(size, theme::display().family);
                let wide = ui.painter().layout_no_wrap(text.into(), font, ink).size().x;
                let size = (size * (ui.available_width() / wide).min(1.0)).floor().max(size.min(24.0));
                let r = ui.label(RichText::new(text).font(theme::display()).size(size).color(ink));
                // Read out when the next one is there.
                voice::is_heading(&r, text);
                voice::loud(&r, Live::Polite);
            };
            match &self.screen {
                Screen::Welcome => {
                    if self.mode == Mode::Install {
                        heading(ui, "Shorui", 52.0);
                        ui.label(RichText::new(tr("PDFs, books and comics, open before you finish clicking.")).font(theme::body()).color(muted));
                        ui.add_space(SPACE_3);
                        ui.checkbox(&mut self.opts.desktop, RichText::new(tr("Add a desktop shortcut")).font(theme::body()));
                        ui.add_space(SPACE_3);
                        ui.horizontal_wrapped(|ui| {
                            let label = if self.existing { tr("Update||button: put the newer version in place of the installed one") } else { tr("Install||button") };
                            let go = ui.add(primary(label).min_size(vec2(112.0, 36.0)));
                            voice::safe(&go, "install");
                            if go.clicked() {
                                start = true;
                            }
                            if self.existing && ui.add(plain(tr("Uninstall||button")).min_size(vec2(96.0, 36.0))).clicked() {
                                switch_to_uninstall = true;
                            }
                        });
                        ui.add_space(SPACE_2);
                        let note = fill("Version {version}. Installs for you only, to\n{folder}", &[("version", &VERSION), ("folder", &self.opts.dir.display())]);
                        ui.label(RichText::new(note).font(theme::caption()).color(muted));
                    } else {
                        heading(ui, tr("Remove Shorui?"), 32.0);
                        if self.opts.register {
                            ui.checkbox(&mut self.opts.remove_records,
                                RichText::new(tr("Also delete settings and bookshelf records")).font(theme::body()));
                            ui.add_space(SPACE_2);
                        }
                        ui.label(RichText::new(tr("This removes the app, its shortcuts and its \"Open with\" entry. Your PDFs, books and notes stay.")).font(theme::body()).color(muted));
                        ui.add_space(SPACE_4);
                        ui.horizontal_wrapped(|ui| {
                            if ui.add(primary(tr("Uninstall||button")).min_size(vec2(112.0, 36.0))).clicked() {
                                start = true;
                            }
                            let cancel = ui.add(plain(tr("Cancel")).min_size(vec2(96.0, 36.0)));
                            voice::safe(&cancel, "remove");
                            if cancel.clicked() {
                                finish = true;
                            }
                        });
                    }
                }
                Screen::Working => {
                    heading(ui, if self.mode == Mode::Install { tr("Installing||heading while it works") } else { tr("Removing||heading while it works") }, 32.0);
                    voice::loud(&ui.label(RichText::new(tr(self.step)).font(theme::body()).color(muted)), Live::Polite);
                    ui.add_space(SPACE_4);
                    let (bar, told) = ui.allocate_exact_size(vec2(240.0, 6.0), Sense::hover());
                    told.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, tr(self.step)));
                    ui.ctx().accesskit_node_builder(told.id, |n| {
                        n.set_min_numeric_value(0.0);
                        n.set_max_numeric_value(100.0);
                        n.set_numeric_value(f64::from((self.shown * 100.0).floor()));
                    });
                    ui.painter().rect_filled(bar, CornerRadius::same(3), LINE);
                    let fill = Rect::from_min_size(bar.min, vec2(bar.width() * self.shown, bar.height()));
                    ui.painter().rect_filled(fill, CornerRadius::same(3), ACCENT);
                    ui.label(RichText::new(format!("{:.0}%", self.shown * 100.0)).font(theme::readout()).color(muted));
                }
                Screen::Done => {
                    if self.mode == Mode::Install {
                        heading(ui, tr("Installed."), 40.0);
                        ui.label(RichText::new(tr("Shorui is in your Start menu, and in \"Open with\" for PDFs and books.")).font(theme::body()).color(muted));
                    } else {
                        heading(ui, tr("Removed."), 40.0);
                        let left = self.result.as_ref().and_then(|r| r.as_ref().ok()).filter(|l| !l.is_empty());
                        egui::ScrollArea::vertical().max_height(138.0).show(ui, |ui| {
                            ui.label(RichText::new(left.map_or(tr("Shorui was removed."), |l| l.as_str())).font(theme::body()).color(muted));
                        });
                    }
                    ui.add_space(SPACE_4);
                    if self.mode == Mode::Install && self.opts.register {
                        if ui.link(RichText::new(tr("Make Shorui the default PDF app")).font(theme::body())).clicked() {
                            let mut page = std::process::Command::new(system("explorer.exe"));
                            page.arg("ms-settings:defaultapps?registeredAppUser=Shorui");
                            let _ = quietly(|| page.spawn());
                        }
                        ui.add_space(SPACE_2);
                    }
                    ui.horizontal_wrapped(|ui| {
                        if self.mode == Mode::Install {
                            if ui.add(primary(tr("Open Shorui")).min_size(vec2(128.0, 36.0))).clicked() {
                                self.launch = true;
                                finish = true;
                            }
                            let close = ui.add(plain(tr("Close")).min_size(vec2(96.0, 36.0)));
                            voice::safe(&close, "done");
                            if close.clicked() {
                                self.launch = false;
                                finish = true;
                            }
                        } else {
                            let close = ui.add(primary(tr("Close")).min_size(vec2(112.0, 36.0)));
                            voice::safe(&close, "removed");
                            finish |= close.clicked();
                        }
                    });
                }
                Screen::Failed(e) => {
                    heading(ui, if self.mode == Mode::Install { tr("Can't install.") } else { tr("Can't remove.") }, 32.0);
                    egui::ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                        voice::loud(&ui.label(RichText::new(e).font(theme::body()).color(DANGER)), Live::Assertive);
                    });
                    ui.add_space(SPACE_4);
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(primary(tr("Try again||button")).min_size(vec2(112.0, 36.0))).clicked() {
                            start = true;
                        }
                        let close = ui.add(plain(tr("Close")).min_size(vec2(96.0, 36.0)));
                        voice::safe(&close, "failed");
                        if close.clicked() {
                            self.launch = false;
                            finish = true;
                        }
                    });
                }
            }
        });

        if switch_to_uninstall {
            self.mode = Mode::Uninstall;
            self.entered = now;
        }
        if start {
            self.begin(&ctx, now);
        }
        if finish {
            self.close(&ctx);
        }

        // Scripted run for checking the installer: SHORUI_SETUP_SHOT=<folder>.
        if let Some((dir, phase)) = &mut self.shots {
            let shot = |name: &str| {
                let path = dir.join(name);
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                    let _ = write_bmp(&path, &img);
                })));
            };
            let age = now - self.entered;
            let prefix = if self.mode == Mode::Install { "setup" } else { "remove" };
            match (*phase, &self.screen) {
                (0, Screen::Welcome) if age > 1.2 => {
                    shot(&format!("{prefix}-1-welcome.bmp"));
                    *phase = 1;
                }
                (1, Screen::Welcome) if age > 1.4 => {
                    *phase = 2;
                    self.launch = false;
                    self.begin(&ctx, now);
                }
                (2, Screen::Working) if self.shown > 0.45 => {
                    shot(&format!("{prefix}-2-working.bmp"));
                    *phase = 3;
                }
                (2 | 3, Screen::Done) if age > 1.0 => {
                    shot(&format!("{prefix}-3-done.bmp"));
                    *phase = 4;
                }
                (4, _) if age > 1.3 => self.close(&ctx),
                (_, Screen::Failed(e)) => {
                    let _ = std::fs::write(dir.join(format!("{prefix}-error.txt")), e);
                    self.close(&ctx);
                }
                _ => {}
            }
        }
        used.response.rect
    }
}

impl eframe::App for Setup {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.removed {
            step_aside(&self.opts.dir);
        } else if self.launch && matches!(self.screen, Screen::Done) && self.mode == Mode::Install {
            let _ = quietly(|| std::process::Command::new(self.opts.dir.join("shorui.exe")).current_dir(&self.opts.dir).spawn());
        }
    }
}

/// Every screen has a heading that is read out, and whatever the keyboard reaches has a name. It begins on the button
/// that changes nothing, or that goes on.
#[test]
fn a_screen_reader_hears_every_screen() {
    use egui::accesskit::{Action, Role};
    words::set(words::Lang::En);
    let opts = Opts { dir: PathBuf::from(r"C:\made up\Shorui"), register: false, desktop: true, remove_records: false };
    let failed = || Screen::Failed("Something made up.".into());
    for (mode, screen, title, first) in [
        (Mode::Install, Screen::Welcome, "Shorui", "Update"), (Mode::Uninstall, Screen::Welcome, "Remove Shorui?", "Cancel"),
        (Mode::Install, Screen::Working, "Installing", ""), (Mode::Uninstall, Screen::Working, "Removing", ""),
        (Mode::Install, Screen::Done, "Installed.", "Close"), (Mode::Uninstall, Screen::Done, "Removed.", "Close"),
        (Mode::Install, failed(), "Can't install.", "Close"), (Mode::Uninstall, failed(), "Can't remove.", "Close"),
    ] {
        let working = matches!(screen, Screen::Working);
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.add_plugin(voice::Voice::default());
        ctx.enable_accesskit();
        let mut s = Setup {
            mode, opts: opts.clone(), existing: true, launch: false, screen, born: None, entered: 0.0, step: "Adding uninstaller", target: 0.5, shown: 0.5,
            result: None, rx: None, removed: false, shots: None,
        };
        let mut told = None;
        for time in [0.0, 1.0, 2.0] {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(W, H))), time: Some(time), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| drop(s.show(ui)));
            told = out.platform_output.accesskit_update.take();
            out.textures_delta.clear();
        }
        let told = told.unwrap();
        let name = |n: &egui::accesskit::Node| n.label().or(n.value()).unwrap_or_default().to_string();
        for (_, n) in &told.nodes {
            assert!(!n.supports_action(Action::Focus) || n.role() != Role::Unknown && !name(n).is_empty(), "{title}: {n:?}");
        }
        assert!(told.nodes.iter().any(|(_, n)| n.role() == Role::Heading && name(n) == title && n.live() == Some(Live::Polite)), "{title}");
        let bar = told.nodes.iter().find(|n| n.1.role() == Role::ProgressIndicator);
        assert_eq!(bar.and_then(|b| b.1.numeric_value()), working.then_some(50.0));
        if !first.is_empty() {
            assert_eq!(name(&told.nodes.iter().find(|n| n.0 == told.focus).unwrap().1), first, "{title}");
        }
    }
}

/// Every screen has room for longer languages: the texts stay in their column, left of the pictures, and in the window.
#[test]
fn longer_languages_fit() {
    let opts = Opts { dir: PathBuf::from(r"C:\Users\someone.with.a.name\AppData\Local\Programs\Shorui"), register: true, desktop: true, remove_records: false };
    for l in words::Lang::ALL.into_iter().chain([words::Lang::Long]) {
        words::set(l);
        let failed = fill("Can't write {file}. {why}", &[("file", &opts.dir.join("vcruntime140_1.dll").display()), ("why", &"Not enough space on the disk. (os error 112)")]);
        for (mode, existing) in [(Mode::Install, false), (Mode::Install, true), (Mode::Uninstall, true)] {
            for screen in [Screen::Welcome, Screen::Working, Screen::Done, Screen::Failed(failed.repeat(3))] {
                let ctx = egui::Context::default();
                theme::apply(&ctx);
                let mut s = Setup {
                    mode, opts: opts.clone(), existing, launch: false, screen, born: None, entered: 0.0, step: "Adding uninstaller", target: 0.0, shown: 0.5,
                    result: None, rx: None, removed: false, shots: None,
                };
                let mut used = Rect::NOTHING;
                for time in [0.0, 1.0, 2.0] {
                    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(W, H))), time: Some(time), ..Default::default() };
                    let mut out = ctx.run_ui(input, |ui| used = s.show(ui));
                    out.textures_delta.clear();
                }
                assert!(used.right() <= 306.0 && used.bottom() <= H - 8.0, "{l:?} {used:?} {}", ctx.input(|i| i.time));
            }
        }
    }
}

fn write_bmp(path: &Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let [w, h] = img.size;
    let row = (w * 3 + 3) / 4 * 4;
    let mut out = Vec::with_capacity(54 + row * h);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + row * h) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in (0..h).rev() {
        for x in 0..w {
            let c = img.pixels[y * w + x];
            out.extend_from_slice(&[c.b(), c.g(), c.r()]);
        }
        out.resize(out.len() + row - w * 3, 0);
    }
    std::fs::write(path, out)
}

/// AMD's OpenGL driver can show nothing at all in a window that is all content and no frame, so one row of
/// pixels at the bottom counts as frame.
fn leave_a_row_free(cc: &eframe::CreationContext) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(h) = cc.window_handle()
        && let RawWindowHandle::Win32(w) = h.as_raw()
    {
        let window = HWND(w.hwnd.get() as _);
        unsafe {
            let _ = SetWindowSubclass(window, Some(leave_a_row), 1, 0);
            let same = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED;
            let _ = SetWindowPos(window, None, 0, 0, 0, 0, same);
        }
    }
}

extern "system" fn leave_a_row(h: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if message == WM_NCCALCSIZE && w.0 != 0 {
            (*(l.0 as *mut RECT)).bottom -= 1;
            return LRESULT(0);
        }
        DefSubclassProc(h, message, w, l)
    }
}

/// Some PCs have no OpenGL 2 for the window. Windows' own message boxes always work.
fn without_window(mode: Mode, opts: &Opts, e: &eframe::Error) {
    let say = |text: String, kind: MESSAGEBOX_STYLE| unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(tr("Shorui Setup")), kind) };
    let ask = match mode {
        Mode::Install => fill("This PC's graphics driver can't show the setup window ({why}).\n\nInstall Shorui without it?", &[("why", e)]),
        Mode::Uninstall => fill("This PC's graphics driver can't show the setup window ({why}).\n\nUninstall Shorui without it?", &[("why", e)]),
    };
    let done = if mode == Mode::Install { tr("Shorui is installed.") } else { tr("Shorui is uninstalled.") };
    if say(ask, MB_YESNO) != IDYES {
        return;
    }
    let result = match mode {
        Mode::Install => install(opts, &|_, _| {}).map(|()| String::new()),
        Mode::Uninstall => uninstall(opts, &|_, _| {}).inspect(|_| step_aside(&opts.dir)),
    };
    say(result.map_or_else(|e| e, |left| words::sentences(&[done, &left])), MB_OK);
}

fn main() -> eframe::Result {
    // See build.rs: the same for libraries loaded later on.
    let _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    words::speak(None);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a.eq_ignore_ascii_case(flag));
    let silent = has("--silent") || has("/S");
    // Everything here is this user's own: files, registrations and shortcuts, all where any of their programs can
    // write. An administrator's rights would let such a program reach further.
    if let Some((told, code)) = refusal(shorui_problems::raised(), silent) {
        if told {
            // The same words as in Seikatsu and in Shorui itself.
            let text = tr("Close this window and open Shorui normally, without Run as administrator. This also applies to setup and removal.");
            unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Shorui"), MB_ICONINFORMATION) };
        }
        std::process::exit(code);
    }
    let named_uninstall = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()))
        .is_some_and(|s| s.starts_with("uninstall"));
    let mode = if has("--uninstall") || named_uninstall { Mode::Uninstall } else { Mode::Install };
    // An uninstaller removes the folder it lives in.
    let own = (mode == Mode::Uninstall && named_uninstall).then(|| std::env::current_exe().ok()?.parent().map(Path::to_path_buf)).flatten();
    let register = !has("--no-register");
    let dir = folder(&args, own, || registered().filter(|_| register));
    let opts = Opts { dir, register, desktop: false, remove_records: false };

    if silent {
        let result = match mode {
            Mode::Install => install(&opts, &|_, _| {}),
            Mode::Uninstall => uninstall(&opts, &|_, _| {}).map(|_| step_aside(&opts.dir)),
        };
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }

    let existing = opts.dir.join("shorui.exe").exists();
    let shots = std::env::var_os("SHORUI_SETUP_SHOT").map(|d| (PathBuf::from(d), 0));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(tr("Shorui Setup"))
            .with_inner_size([W, H])
            .with_resizable(false)
            .with_decorations(false)
            .with_icon(egui::IconData { rgba: include_bytes!("../../assets/icon-64.rgba").to_vec(), width: 64, height: 64 }),
        centered: true,
        ..Default::default()
    };
    let blind = (shots.is_none()).then(|| Opts { dir: opts.dir.clone(), ..opts });
    let result = eframe::run_native(
        "Shorui Setup",
        options,
        Box::new(move |cc| {
            leave_a_row_free(cc);
            theme::apply(&cc.egui_ctx);
            cc.egui_ctx.add_plugin(voice::Voice::default());
            Ok(Box::new(Setup {
                mode,
                opts,
                existing,
                launch: false,
                screen: Screen::Welcome,
                born: None,
                entered: 0.0,
                step: "",
                target: 0.0,
                shown: 0.0,
                result: None,
                rx: None,
                removed: false,
                shots,
            }))
        }),
    );
    if let (Err(e), Some(opts)) = (&result, &blind) {
        without_window(mode, opts, e);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_as_administrator_is_refused() {
        assert_eq!((refusal(true, false), refusal(true, true)), (Some((true, 0)), Some((false, 1))));
        assert_eq!((refusal(false, false), refusal(false, true)), (None, None));
    }

    #[test]
    fn a_new_version_goes_where_shorui_is() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let there = || Some(PathBuf::from("D:\\Reader"));
        assert_eq!(folder(&args(&["--silent"]), None, there), PathBuf::from("D:\\Reader"));
        assert_eq!(folder(&args(&["--dir", "E:\\Other"]), None, there), PathBuf::from("E:\\Other"));
        assert_eq!(folder(&[], Some("F:\\Own".into()), there), PathBuf::from("F:\\Own"));
        assert_eq!(folder(&[], None, || None), default_dir());
    }

    #[test]
    fn the_uninstaller_leaves_its_folder() {
        use windows::Win32::{Foundation::FreeLibrary, System::LibraryLoader::{LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW}};
        let root = std::env::temp_dir().join(format!("shorui-leave-{}", std::process::id()));
        let (dir, temp) = (root.join("Shorui"), root.join("Temp"));
        [&dir, &temp].iter().for_each(|d| std::fs::create_dir_all(d).unwrap());
        let link = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(root.join("link")).arg(&temp).output();
        assert!(link.unwrap().status.success());
        // Held as Windows holds a running program: it can be moved, and not deleted.
        let uninstaller = dir.join("uninstall.exe");
        std::fs::copy(system(r"System32\version.dll"), &uninstaller).unwrap();
        let running = unsafe { LoadLibraryExW(&HSTRING::from(uninstaller.as_os_str()), None, LOAD_LIBRARY_AS_IMAGE_RESOURCE) }.unwrap();
        assert!(std::fs::remove_file(&uninstaller).is_err());
        // The first one can't be reached, as if it were on another drive. The second is a link.
        leave(&dir, &[root.join("not there"), root.join("link")]);
        let gone = !dir.exists();
        let names: Vec<_> = std::fs::read_dir(&temp).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        let _ = unsafe { FreeLibrary(running) };
        std::fs::remove_dir_all(&root).unwrap();
        assert!(gone && names.len() == 1, "{names:?}");
        let number = names[0].strip_prefix("shorui-uninstalled-").and_then(|n| n.strip_suffix(".tmp"));
        assert!(number.is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())), "{names:?}");
    }

    /// Without registering, so nothing outside the test's own folder is touched.
    #[test]
    fn a_linked_program_folder_stops_both_modes() {
        let root = std::env::temp_dir().join(format!("shorui-uninstall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (real, at) = (root.join("real"), root.join("at"));
        let link = |at: &Path, to: &Path| {
            let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(at).arg(to).output();
            assert!(made.unwrap().status.success());
        };
        let fill = || {
            for f in ["shorui.exe", "pdfium.dll", "uninstall.exe", "licenses/LICENSE.txt"] {
                std::fs::create_dir_all(real.join(f).parent().unwrap()).unwrap();
                std::fs::write(real.join(f), "x").unwrap();
            }
            std::fs::write(real.join("licenses/ADDITIONAL-TERMS.md"), LICENSES[1].1).unwrap();
        };
        let run = |dir: &Path, admin| uninstall_as(&Opts { dir: dir.into(), register: false, desktop: false, remove_records: false }, admin, &|_, _| {});
        fill();
        link(&at, &real);
        assert!(run(&at, true).unwrap_err().contains("nothing was removed"));
        assert!(real.join("shorui.exe").exists() && real.join("licenses/LICENSE.txt").exists());
        assert!(run(&at, false).unwrap_err().contains("nothing was removed"));
        assert!(real.join("shorui.exe").exists() && real.join("licenses/LICENSE.txt").exists());
        // A real folder is no trouble, and neither is one that isn't there.
        fill();
        assert_eq!(run(&real, true).unwrap(), "");
        assert!(!real.join("shorui.exe").exists());
        assert_eq!(run(&root.join("none"), true).unwrap(), "");

        // The licences lead somewhere else: what is there stays.
        fill();
        let theirs = root.join("theirs");
        std::fs::rename(real.join("licenses"), &theirs).unwrap();
        link(&real.join("licenses"), &theirs);
        assert!(run(&real, false).is_err());
        assert!(theirs.join("LICENSE.txt").exists() && real.join("shorui.exe").exists());

        // Only the folder itself counts: one inside a linked folder (a profile on another drive) installs,
        // upgrades and goes again.
        let (elsewhere, via) = (root.join("elsewhere"), root.join("via"));
        std::fs::create_dir(&elsewhere).unwrap();
        link(&via, &elsewhere);
        let o = Opts { dir: via.join("Shorui"), register: false, desktop: false, remove_records: false };
        install(&o, &|_, _| {}).unwrap();
        install(&o, &|_, _| {}).unwrap();
        assert!(elsewhere.join("Shorui/shorui.exe").is_file());
        assert_eq!(run(&o.dir, false).unwrap(), "");
        assert!(!elsewhere.join("Shorui/shorui.exe").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
