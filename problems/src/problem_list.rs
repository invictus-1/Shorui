//! What can go wrong in Shorui: a number that never changes, where it was, what happened, what to try.
//! These words are all the problem log ever says (see `problems.rs`).
//!
//! What someone reads is their own business, also what kind of file it is. What only one kind can cause
//! (a comic with a broken picture, a spreadsheet that can't be converted) is noted as if it could have been
//! any file: in the same words, from the same line, and without a number. So a print or a change to a page
//! counts as a save, as only a PDF has those. Passwords are never mentioned,
//! not even that a file has one.

pub const APP: &str = "Shorui";

/// The app's own source files, the only names an entry may give as its place. A test compares them with
/// the folders in `SOURCES`. Those in `TELLING` never get that far.
#[rustfmt::skip]
pub const FILES: &[&str] = &[
    "aloud.rs", "aloud_bar.rs", "app.rs", "book.rs", "cache_guard.rs", "columns.rs", "comic.rs", "crop.rs", "css.rs", "dictionary.rs", "doc.rs", "docx.rs",
    "draw.rs", "edit.rs", "endings.rs", "epub.rs", "files.rs", "fill_in.rs", "flow.rs", "forms_tests.rs", "from_book.rs", "from_office.rs", "from_text.rs",
    "html.rs", "kindle.rs", "kinds.rs", "layout.rs", "letters.rs", "lib.rs", "library.rs", "lookup.rs", "main.rs", "markdown.rs", "marks.rs", "menu.rs",
    "mobi.rs", "mod.rs", "neural.rs", "night.rs", "ocr.rs", "odf.rs", "ole.rs", "outline.rs", "pack.rs", "packed.rs", "parts.rs", "pdf.rs", "pdf_file.rs",
    "place.rs", "pptx.rs", "print.rs", "problem_list.rs", "problem_page.rs", "problem_share.rs", "problems.rs", "problems_test.rs", "read.rs",
    "redact.rs", "redact_page.rs", "redact_tests.rs", "render.rs", "render_forms.rs", "render_pages.rs", "render_redact.rs", "render_scans.rs",
    "render_scans_tests.rs", "rtf.rs", "scan_copy.rs", "serve.rs", "settings.rs", "shutdown.rs", "simple.rs", "single.rs", "snapshots.rs",
    "soup.rs", "taskbar.rs", "testing.rs", "text.rs", "theme.rs", "to_book.rs", "to_office.rs", "to_pdf.rs", "to_text.rs", "unsaved.rs",
    "updates.rs", "voice.rs", "window.rs", "words.rs", "words_list.rs", "work.rs", "xls.rs", "xlsx.rs", "xml.rs", "zip.rs",
];
#[cfg(test)]
pub const SOURCES: &[&str] = &["src", "../src"];

/// Source files whose name, or whose lines, say what kind of file someone opened. A crash in one is noted
/// without its place, and none of them calls `note` (a test sees to that).
#[rustfmt::skip]
pub const TELLING: &[&str] = &[
    "book.rs", "cache_guard.rs", "columns.rs", "comic.rs", "css.rs", "dictionary.rs", "doc.rs", "docx.rs", "edit.rs", "endings.rs", "epub.rs", "flow.rs", "forms_tests.rs",
    "from_book.rs", "from_office.rs", "from_text.rs", "html.rs", "kindle.rs", "kinds.rs", "layout.rs", "letters.rs", "lookup.rs", "markdown.rs", "marks.rs",
    "mobi.rs", "night.rs", "ocr.rs", "odf.rs", "ole.rs", "pack.rs", "packed.rs", "parts.rs", "pdf.rs", "pdf_file.rs", "pptx.rs", "print.rs", "read.rs",
    "redact.rs", "redact_tests.rs", "render.rs", "render_forms.rs", "render_pages.rs", "render_redact.rs", "render_scans.rs",
    "render_scans_tests.rs", "rtf.rs", "scan_copy.rs", "simple.rs", "snapshots.rs", "soup.rs", "text.rs", "to_book.rs", "to_office.rs",
    "to_pdf.rs", "to_text.rs", "work.rs", "xls.rs", "xlsx.rs", "xml.rs", "zip.rs",
];

/// Some of their lines say it too, so a crash in them has no place either. What they note themselves doesn't.
pub const MIXED: &[&str] = &["app.rs", "neural.rs"];

#[rustfmt::skip]
problems! {
    Crash = 1, "Inside Shorui", "Something failed that shouldn't have.", "If it keeps happening, copy the report below and send it to whoever helps you with Shorui.";
    ClosedUnexpectedly = 2, "The last time Shorui was open", "It ended without closing. It crashed, or it was ended from outside, in Task Manager for example.", "If it keeps happening, look for other entries around the same time.";
    OtherCrash = 3, "Inside another Shorui window", "Something failed that shouldn't have, then or some time before.", "If it keeps happening, copy the report below and send it to whoever helps you with Shorui.";
    Page = 4, "The bookshelf and reader", "Part of the page stopped working.", "Close Shorui and open it again.";
    Window = 5, "Shorui's window", "It couldn't be shown. Most often that's the graphics driver.", "Install the driver from the maker of the graphics card.";
    PageStart = 6, "The bookshelf and reader", "The browser engine of the system couldn't be started.", "Install all updates for Windows and Microsoft Edge, or on a phone Android System WebView.";
    PageStopped = 7, "The bookshelf and reader", "The page stopped working and was started again.", "If it keeps happening, restart the device. It may have run out of memory.";

    Open = 10, "Opening a file", "It couldn't be read, or not all of it.", "It may be damaged, or its drive isn't connected. Try it in another program.";
    Engine = 11, "The PDF engine", "It couldn't be started.", "Install Shorui again. An antivirus may have taken one of its files.";
    Convert = 12, "Converting a file", "It couldn't be finished.", "The file may be damaged, or too large. Look in the converter for the reason.";
    ConvertStart = 13, "Converting a file", "The converter couldn't be started.", "Try again. An antivirus may have stopped it.";

    Save = 20, "Saving, changing or printing", "It couldn't be finished. If there was a file before, it's as it was.", "Check that the disk isn't full, that the file isn't read-only or open in another program, and that a printer is on.";
    SettingsRead = 21, "Reading your settings", "The file they're in couldn't be read, so Shorui started with its own.", "If your recent files or your settings are gone, ask whoever helps you with Shorui. Another program was probably using the file.";
    SettingsSave = 22, "Saving your settings", "They couldn't be saved.", "Check that the disk isn't full.";
    ShelfRead = 23, "Your bookshelf", "The file with the list couldn't be read.", "Close Shorui and open it again. Another program may have been using the file.";
    ShelfDamaged = 24, "Your bookshelf", "The file with the list was damaged, so Shorui went on from its last copy. The damaged one was kept beside it.", "If something is missing, ask whoever helps you with Shorui before you add much again.";
    ShelfSave = 25, "Your bookshelf", "The list couldn't be saved.", "Check that the disk isn't full. An antivirus or a backup program may have been using the file.";
    NotesDamaged = 26, "Your marks, notes or changes", "A file with some of them was damaged, so Shorui began a new one. The damaged one was kept beside it.", "Ask whoever helps you with Shorui before you write much again.";
    NotesRead = 27, "Your marks, notes or changes", "They couldn't be read just then.", "Try again in a moment. Another program may have been using the file.";
    ShelfCheckDamaged = 28, "Your bookshelf", "The small file that checks the list was damaged. It was kept beside it and a new one was written. The list itself is as it was.", "Nothing to do. If it keeps happening, ask whoever helps you with Shorui.";
    ShelfCopy = 29, "Your bookshelf", "The day's copy of the list couldn't be saved. The list itself was saved, and the copy before stays.", "Check that the disk isn't full. An antivirus or a backup program may have been using the file.";

    ReaderDownload = 30, "Getting the extra text recognition", "The download stopped before it was complete.", "Check the internet connection and try again.";
    ReaderDamaged = 31, "Getting the extra text recognition", "The download arrived damaged, so it wasn't used.", "Try again.";
    ReaderSave = 32, "Getting the extra text recognition", "It couldn't be saved.", "Check that the disk isn't full.";

    DictionaryDownload = 33, "Getting the dictionary", "The download stopped before it was complete.", "Check the internet connection and try again.";
    DictionaryDamaged = 34, "Getting the dictionary", "The download arrived damaged, so it wasn't used.", "Try again.";
    DictionarySave = 35, "Getting the dictionary", "It couldn't be saved.", "Check that the disk isn't full.";

    Reach = 40, "Looking for updates", "GitHub couldn't be reached.", "Check the internet connection, then try again.";
    Limit = 41, "Looking for updates", "GitHub is limiting this connection for now.", "Try again in an hour.";
    Web = 42, "Updates", "GitHub had a problem.", "It's usually over soon. Try again later.";
    Answer = 43, "Looking for updates", "The answer wasn't what Shorui expected.", "Try again later. If it stays, look on Shorui's GitHub page.";
    UpdateDownload = 44, "Updating Shorui", "The download stopped before it was complete.", "Check the internet connection and try again.";
    UpdateSave = 45, "Updating Shorui", "The update couldn't be saved or read again.", "Check that the disk isn't full. An antivirus may also have taken the file away.";
    UpdateRefused = 46, "Updating Shorui", "The download didn't pass a check, so it wasn't used.", "Try again later. If it stays, look on Shorui's GitHub page.";
    UpdateStart = 47, "Updating Shorui", "The new version's setup couldn't be started.", "Try it again. An antivirus may have stopped it.";

    Shell = 50, "Opening a folder, a page or the settings", "The system couldn't open it.", "Try again. If it stays, restart the device.";
    Clipboard = 51, "Copying", "The clipboard couldn't be used.", "Try again. Another program may have been using it.";
}
