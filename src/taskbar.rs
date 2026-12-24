//! The files opened last, on the list that a right click on Shorui's icon in the taskbar shows.
//!
//! Windows keeps that list, and shows it while Shorui is closed, too. So it is there only while Shorui remembers
//! what was open and Windows may show such files, and it goes when the list in Shorui is cleared. A portable copy
//! has none: it would leave names of files on a PC that isn't its own.

use crate::{settings::Settings, words::tr};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Storage::EnhancedStorage::PKEY_Title,
        System::{
            Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, StructuredStorage::PROPVARIANT},
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        },
        UI::Shell::{
            Common::{IObjectArray, IObjectCollection},
            DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, PropertiesSystem::IPropertyStore, ShellLink,
        },
    },
    core::{HSTRING, Interface, Result, w},
};

/// As many as Windows shows by itself.
const MOST: usize = 10;

/// What is on the list: its heading and the files.
#[derive(Clone, PartialEq, Debug, Default)]
struct List {
    title: String,
    files: Vec<PathBuf>,
}

fn list(s: &Settings) -> List {
    if !s.restore_session {
        return List::default();
    }
    // The pinned ones first, as on the start screen.
    let (pinned, others): (Vec<_>, Vec<_>) = s.recent.iter().partition(|r| r.pinned);
    let files: Vec<_> = pinned.into_iter().chain(others).take(MOST).map(|r| r.path.clone()).collect();
    if files.is_empty() { List::default() } else { List { title: tr("Recent files").into(), files } }
}

/// Keeps the list in the taskbar like the one in Shorui.
#[derive(Default)]
pub struct Taskbar {
    shown: Option<List>,
    work: Option<(Sender<List>, Receiver<Vec<PathBuf>>)>,
}

impl Taskbar {
    /// Before each picture of the window. Gives the files that someone took off the list there: they go from
    /// Shorui's list as well, or they would be back with the next file.
    pub fn refresh(&mut self, s: &Settings) -> Vec<PathBuf> {
        // One window is enough, and tests have no business there.
        if !s.first || cfg!(test) || crate::place::own().is_some() {
            return Vec::new();
        }
        let list = list(s);
        if self.shown.as_ref() != Some(&list) {
            let work = self.work.get_or_insert_with(|| {
                let (lists, todo) = channel::<List>();
                let (gone, back) = channel();
                let _ = std::thread::Builder::new().name("taskbar".into()).spawn(move || {
                    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                    while let Ok(mut list) = todo.recv() {
                        // Only the newest matters.
                        while let Ok(l) = todo.try_recv() {
                            list = l;
                        }
                        if let Ok(removed) = show(&list) {
                            let _ = gone.send(removed);
                        }
                    }
                });
                (lists, back)
            });
            let _ = work.0.send(list.clone());
            self.shown = Some(list);
        }
        self.work.as_ref().into_iter().flat_map(|w| w.1.try_iter()).flatten().collect()
    }
}

/// Windows' own setting: "Show recommended files in Start, recent files in File Explorer, and items in Jump Lists".
fn allowed() -> bool {
    let (mut on, mut size) = (1u32, 4u32);
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced");
    let got = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("Start_TrackDocs"), RRF_RT_REG_DWORD, None, Some((&raw mut on).cast()), Some(&mut size)) };
    got.is_err() || on != 0
}

/// Gives the files that were taken off the list there since the last time.
fn show(list: &List) -> Result<Vec<PathBuf>> {
    unsafe {
        let all: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
        let mut room = 0;
        let removed: IObjectArray = all.BeginList(&mut room)?;
        let removed: Vec<PathBuf> = (0..removed.GetCount()?).filter_map(|i| file_of(&removed.GetAt::<IShellLinkW>(i).ok()?)).collect();
        // Windows refuses a list with one of those in it.
        let files: Vec<_> = list.files.iter().filter(|f| !removed.iter().any(|r| same(r, f))).collect();
        if files.is_empty() || !allowed() {
            all.AbortList()?;
            all.DeleteList(None)?;
            return Ok(removed);
        }
        let links: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
        let exe = std::env::current_exe().unwrap_or_default();
        for f in files {
            links.AddObject(&link(&exe, f)?)?;
        }
        if let Err(e) = all.AppendCategory(&HSTRING::from(&list.title), &links.cast::<IObjectArray>()?) {
            // Not allowed after all: then nothing is left there either.
            all.AbortList()?;
            all.DeleteList(None)?;
            return Err(e);
        }
        all.CommitList()?;
        Ok(removed)
    }
}

fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Opens this file with Shorui.
fn link(exe: &Path, file: &Path) -> Result<IShellLinkW> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe))?;
        // A file's name can't have quotation marks in it.
        link.SetArguments(&HSTRING::from(format!("\"{}\"", file.display())))?;
        link.SetIconLocation(&HSTRING::from(exe), 0)?;
        // Shown beside the pointer. Windows takes no more than 1023 letters.
        let tip: String = file.display().to_string().chars().take(500).collect();
        link.SetDescription(&HSTRING::from(tip))?;
        let name = file.file_name().unwrap_or(file.as_os_str()).to_string_lossy();
        let store: IPropertyStore = link.cast()?;
        store.SetValue(&PKEY_Title as *const PROPERTYKEY, &PROPVARIANT::from(name.as_ref()))?;
        store.Commit()?;
        Ok(link)
    }
}

fn file_of(link: &IShellLinkW) -> Option<PathBuf> {
    let mut text = vec![0u16; 40_000];
    unsafe { link.GetArguments(&mut text).ok()? };
    let end = text.iter().position(|c| *c == 0)?;
    let text = String::from_utf16(&text[..end]).ok()?;
    Some(PathBuf::from(text.strip_prefix('"')?.strip_suffix('"')?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Recent;

    fn settings(n: usize) -> Settings {
        let recent = |i: usize| Recent { path: format!("C:\\made-up\\{i}.pdf").into(), page: 0, zoom: 1.0, pages: 1, opened: 100 - i as u64, pinned: i == 12 };
        let mut s = Settings::default();
        s.recent = (0..n).map(recent).collect();
        s
    }

    #[test]
    fn the_list_follows_the_one_in_shorui() {
        let mut s = settings(20);
        let l = list(&s);
        assert_eq!((l.files.len(), l.files[0].to_str().unwrap(), l.files[1].to_str().unwrap()), (MOST, "C:\\made-up\\12.pdf", "C:\\made-up\\0.pdf"));
        // One is taken off, then all but the pinned one, then nothing is remembered any more.
        s.forget(|r| r.path.ends_with("0.pdf"));
        assert!(!list(&s).files.iter().any(|f| f.ends_with("0.pdf")));
        s.forget(|r| !r.pinned);
        assert_eq!(list(&s).files.len(), 1);
        s.restore_session = false;
        assert_eq!(list(&s), List::default());
        assert_eq!(list(&settings(0)), List::default());
    }

    /// An entry says which file it opens. None is put on a list: that would be Windows' real one.
    #[test]
    fn an_entry_opens_its_file() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        for name in ["C:\\made-up\\a b & 'c' %TEMP%.pdf".to_string(), "D:\\本\\猫 (1).epub".into(), format!("C:\\{}\\x.pdf", "long folder\\".repeat(60))] {
            let l = link(Path::new("C:\\made-up\\shorui.exe"), Path::new(&name)).unwrap();
            assert_eq!(file_of(&l).unwrap(), Path::new(&name));
            let title = unsafe { l.cast::<IPropertyStore>().unwrap().GetValue(&PKEY_Title).unwrap() };
            assert_eq!(Path::new(&title.to_string()), Path::new(Path::new(&name).file_name().unwrap()));
        }
        assert!(same(Path::new("C:\\A.pdf"), Path::new("c:\\a.PDF")));
    }
}
