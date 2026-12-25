![Shorui](docs/banner.svg)

# Shorui

[Download](#download) · [Build from source](#build-from-source)

A fast PDF reader and editor for Windows, with a bookshelf for your ebooks and comics and a file converter. The bookshelf is an Android app too, and opens PDFs and documents there. Rust, PDFium (the PDF engine in Chrome) and a GPU-drawn native UI. No account, no telemetry.

![Shorui with a document open](docs/screenshots/reader.png)

| Bookshelf | Reading a book |
| --- | --- |
| ![The bookshelf with covers and progress](docs/screenshots/shelf.png) | ![A novel, two pages side by side, with a highlight](docs/screenshots/book.png) |

| Vertical Japanese with furigana | Comics |
| --- | --- |
| ![A Japanese novel in vertical lines](docs/screenshots/vertical.png) | ![Two pages of a comic](docs/screenshots/comic.png) |

| Convert files |
| --- |
| ![Four documents being turned into PDFs](docs/screenshots/convert.png) |

| Find and select | Annotate |
| --- | --- |
| ![Find in document](docs/screenshots/find.png) | ![A page with a highlight, a frame, an arrow and text, and the bar for drawing](docs/screenshots/annotations.png) |

| Fill in forms | Redact |
| --- | --- |
| ![A form with its fields tinted](docs/screenshots/forms.png) | ![The question before marked words are taken out](docs/screenshots/redact.png) |

| Two-page view with the outline | Settings |
| --- | --- |
| ![Two pages side by side](docs/screenshots/two-page.png) | ![Settings with the engines for scanned pages](docs/screenshots/settings.png) |

| Zoom to 6400% | Find in a poor scan (neural OCR) |
| --- | --- |
| ![Zoomed to 400%](docs/screenshots/zoom.png) | ![Search matches on a noisy, skewed scan](docs/screenshots/ocr.png) |

| Recent files | Night reading |
| --- | --- |
| ![Start screen with recent files](docs/screenshots/home.png) | ![Pages drawn light on dark](docs/screenshots/night.png) |

## Download

Get `Shorui-Setup-<version>.exe` from the [latest release](https://github.com/invictus-1/Shorui/releases/latest). It installs for the current user without administrator rights and takes under a second. Windows 10 or 11, 64-bit.

**Want the whole suite?** [Get Seikatsu](https://github.com/invictus-1/Seikatsu/releases/latest): one installer for every app, and it keeps them up to date.

The installer is not code-signed, so Windows SmartScreen may warn the first time: choose "More info", then "Run anyway".

<img src="docs/screenshots/installer.png" alt="The Shorui installer" width="420">

### Android

![The shelf, a novel and a Japanese book on a small tablet](docs/screenshots/android.png)

Each release also has `Shorui-<version>.apk`: books, comics, PDFs and documents on phones and tablets. Open the file on the device (your browser or file manager asks once to allow installing apps from it).

- Android 5 or newer (6 or newer for PDFs), with "Android System WebView" 51 or newer. If yours is older, Shorui says so, and the Play Store has the update.
- It asks for no permission to your files. Add single books, which are copied, or pick a folder, which is read where it is.
- PDFs: highlight, underline, strike out, notes, pen, find, page previews, print, and save a copy. With Editing on, pages can be turned, cropped, moved, deleted, saved as a new PDF, and blank pages and other PDFs put in. Scans are shown, but not read with OCR.
- Home shows your recent books. Tap a card to keep reading or Bookshelf to search, sort and browse folders. The gear opens Settings, including reading options, volume keys, Editing, Problems and About.
- Tap the sides or swipe to turn pages, tap the middle for the menu, hold a word to highlight it. The volume buttons can turn pages.
- It looks for updates once a day, which can be turned off, and Android asks you before anything is installed.

## Keyboard and screen readers

On Windows, Tab goes through the bars, the side and the page, with its links and form fields, and Shift+F10 or the menu key opens the menu of what it is on. Questions start on the button that changes nothing. Narrator, NVDA and others are told the names and states of the controls, the search results, what happens, and the text of the page in view, line by line, scans included once they are read. What you redact is no longer told from the moment you choose it. In books, the text comes from Microsoft's WebView2.

## Languages

English, German, Spanish, Russian, Chinese, Japanese and Korean. Shorui takes the language of Windows or of the phone; another one can be picked in the settings. The translations were made with a language model and read twice. If something reads wrong in yours, open an issue or change its file in [`lang`](lang): each line is the English text and its translation.

## Build from source

You need Rust (stable, MSVC toolchain) on Windows.

```powershell
cargo run --release
```

Open a file directly:

```powershell
cargo run --release -- "C:\path\to\file.pdf"
```

The built app is `target\release\shorui.exe`. It needs `pdfium.dll` beside it; the build copies it there from `vendor\pdfium`.

The Android app is in `android`, and `android\build.ps1` builds it. What it needs is listed at the top of that file. The book engine (`src/books`) and the pages (`ui`) are the same as on Windows.

## What it does

**Read**
- Tabs, a thumbnail sidebar, continuous scrolling, and a two-page view.
- Zoom from 10% to 6400% with Ctrl+wheel, pinch, or the toolbar. Zoom is anchored on the pointer and never blocks.
- Outline panel when the PDF has bookmarks, with a small picture of each page. Links inside pages are clickable.
- Find in document: matches stream in as pages are searched, ignoring line breaks and wide gaps between letters (G e h e i m), with match case and whole-word options. Every match is listed with the words around it in the sidebar's Results tab.
- Select text by dragging, double-click a word, copy with Ctrl+C. Middle or right drag pans.
- Remembers the page and zoom of every file you open, not just the last session's tabs. The start screen shows recent files with their first page, how far you got and when; pin the ones you keep coming back to. A right-click on Shorui in the taskbar shows them too, unless Windows is set not to, or Shorui not to reopen the last tabs. Ctrl+Shift+T reopens a tab you closed.
- Opens where you left the window: same size and place, maximized if it was (including when you closed it from the taskbar while minimized). If that spot is on a monitor that is no longer there, it opens on the main one.
- Night reading (N) draws pages light on dark, keeping their colours. Photographs stay as they are.
- Reading aloud (Ctrl+Shift+U) with the voices Windows has, from the selected text or the page you're looking at. The sentence is marked and the page follows. Pause, go a sentence on or back, and choose speed and voice. PDFs and books, not comics.
- Presentation mode (F5): full screen, one page at a time; arrows, Space, a click or the wheel move on, Esc leaves.
- A Japanese dictionary: select a word, right-click it and choose Look up. A card shows how it's read, what kind of word it is and what it means in English, also for forms like 食べた. Download it once in Settings (13 MB); after that it works offline (see below).
- Scanned PDFs: pages with no text are read with OCR, so find, select, copy and annotations work on them too. An optional neural engine reads poor scans much better (see below).
- Password-protected PDFs. Drop files on the window to open them.
- PDFs opened from Explorer become tabs in the window that is already open. Starting Shorui without a file opens another window, for reading side by side.

**Books** (the book button, or Ctrl+Shift+B)
- EPUB, MOBI and AZW3, FB2, CBZ, CBR and CB7 comics (the last two on Windows only) and text files, without copy protection. PDFs, Word, Excel, PowerPoint, OpenDocument, RTF, web pages, Markdown and CSV go on the shelf as well. Books a shop has locked (DRM) only open in its own app.
- A shelf with covers and how far you got: search, sort, and show what you're reading, haven't started or have finished. Put books in categories of your own, or go through them by folder. Add files, or a folder, which is looked through for new books each time the shelf opens. Books stay where they are.
- A bar with what you need while reading: text size or zoom, fit, two pages, scrolling and paper colour. A right-click has the same and more, and "Reset to defaults" undoes any experiment.
- Pages or scrolling, one page or two, text that fills the window or keeps a comfortable width, four paper colours, and your choice of font, size, line height, line length, margins and alignment.
- Headings, bold, italic, underlined words and links each in a colour of their own, and speech too if you like. Pick from eight, choose any other, or turn them off.
- Contents, bookmarks, highlights in four colours, notes, and search through the whole book. Notes can be saved as a text file.
- Japanese as it should be: vertical lines, furigana (which can be hidden, and don't get in the way of search), right-to-left pages, and Aozora Bunko text files with their ruby.
- Comics and picture books: two pages side by side, double pages alone, left to right or right to left. Whole page, full width, full height or filling the screen, and zoom up to 500%. Pages can be dimmed or inverted for reading in the dark.
- Copy books to an e-ink Kindle over USB: right-click a book, a category or a folder. MOBI and AZW3 go as they are, everything else is turned into MOBI, which the old ones read too.
- With Editing on, for translating and correcting: click a paragraph and change it, or draw a box over a speech bubble and type. Pages of a comic can be moved and deleted. Your file is never touched. The changes are kept beside it, with undo, and "Save a copy with your changes" makes a new EPUB or CBZ. In a comic's saved copy, text boxes are part of the picture.
- Your place, bookmarks and notes belong to the book's contents: move or rename the file, add it again, and they are back.

**Convert** (the arrows button, or Ctrl+E)
- From PDF, EPUB, MOBI, AZW3, FB2, CBZ, CBR, CB7, Word, Excel, PowerPoint, OpenDocument, RTF, web pages, Markdown, CSV, text and pictures.
- To PDF, EPUB, MOBI, FB2, CBZ, Word, ODT, RTF, a web page, Markdown, text, CSV, JPG or PNG.
- Many files at once, several pictures into one PDF, and scans into text you can edit.
- Headings, lists, tables, footnotes, links, pictures, furigana and vertical lines come along. The exact layout doesn't: a Word file or slides become a clean document, not a copy of the page. Old PowerPoint files (.ppt) have to be saved as .pptx first.
- Everything happens on your PC, with nothing else to install. The original is never changed. A PDF that is open with marks or changes that aren't saved yet has to be saved first, in whichever window it is, or the old words would be in the result. Copying to a Kindle asks for the same.

**Annotate**
- Highlight (H), underline (U) and strike out (S) the selected text. Highlights come in four colours.
- Sticky notes: right-click a page and choose "Add note here". Hover a note to read it.
- The pen button (P) opens a bar with a pen, a highlighter, an eraser, lines, arrows, rectangles, ellipses, text and notes, in four colours. Shift keeps lines straight and sides equal. Text can be in any script Windows has a font for.
- Select (V in that bar) moves marks, changes their size and colour, or takes them away. A double-click changes the words of a text or a note.
- Right-click a mark and choose "Move or change" or "Remove annotation".
- All of them are standard PDF annotations saved into the file, so other readers show them too.

**Forms**
- Fill in the fields of a PDF form, which have a faint tint: click one, or go through them with Tab. Text, ticks, choices and lists, with undo. Other readers show what you filled in.
- Shorui never runs scripts in a form, so a form that works out sums by itself doesn't do that here. If the file is signed, Shorui says that a change ends the signature.

**Edit pages** (turn on Editing first: Ctrl+Shift+E, the toolbar or Settings. It's off by default, so nobody changes pages by accident.)
- Drag thumbnails to reorder pages. Ctrl+click or Shift+click selects several.
- Right-click a thumbnail to rotate, delete, extract pages to a new PDF, or insert another PDF before or after.
- Add a blank page before or after one, as large as the page beside it.
- Crop (C): drag a frame around what should stay, on this page, the chosen pages or all of them. Cropping only hides the edges, also for other readers. They stay in the file, and "Show the whole page again" brings them back at any time.
- Redact (X): mark words or places, then choose Redact. Shorui takes the text, pictures, notes and form fields there out of the file and leaves black boxes. What can't be taken out safely by itself makes the whole page a picture. Undo works until you save; after that there is no way back.
- Redaction clears only what you mark, in the file you save. The same word somewhere else on a page stays, and so do older copies of the file, so look through it before you pass it on. What nobody sees is cleared where it says a cut word: the title, bookmarks, addresses of links and descriptions for screen readers. Who made the file, with which programs, and who wrote the notes is left out too, unless you take the tick away: the PDF printer of Windows writes your Windows user name there. A stamp that shows a name on the page keeps it until you mark it. Attached files, videos, sounds, 3D models and scripts are left out of the whole document, because they could hold the words too.
- Two traces can stay. The gap is as wide as the words were, which can tell how long they were. And a font that other text still needs can go on listing single letters only the cut words had. If that matters, make the page a picture first: print it as an image, or take a scan. A PDF with a password opens without one afterwards.
- Undo and redo for every page edit, annotation, form entry and redaction.
- Save, save as, and print. Saving writes a complete copy first and then swaps it in, so a crash or power cut never leaves half a PDF. If another program changed the file meanwhile, Shorui tells you instead of overwriting it. Quitting with unsaved changes offers to save them all.

**Settings** (the gear button, or Ctrl+,): zoom on open, session restore, thumbnails, the OCR engine, the Japanese dictionary, highlight colour, updates, problems and an about page. `shorui.exe --settings` opens it directly.

## Shortcuts

| Keys | Action |
| --- | --- |
| Ctrl+O | Open |
| Ctrl+S, Ctrl+Shift+S | Save, save as |
| Ctrl+W | Close tab |
| Ctrl+Shift+T | Reopen the last closed tab |
| Ctrl+Tab, Ctrl+Shift+Tab | Next, previous tab |
| Ctrl+wheel, Ctrl++, Ctrl+- | Zoom |
| Ctrl+0, Ctrl+1, Ctrl+2 | 100%, fit width, fit page |
| Ctrl+Shift+E | Editing on or off |
| Ctrl+R, Ctrl+Shift+R | Rotate right, left (with Editing on) |
| C | Crop pages (with Editing on). Enter crops, Esc cancels |
| X | Mark what to redact, or the selected text (with Editing on). Esc cancels |
| Delete | Delete the pages selected in the sidebar (with Editing on) |
| Ctrl+F | Find. Enter and Shift+Enter (or F3 and Shift+F3) step through matches, Esc closes |
| Ctrl+C, Ctrl+A | Copy the selected text, select all text |
| H | Highlight the selected text |
| U, S | Underline, strike out the selected text |
| P | The bar for drawing and writing, open or closed |
| V, P, H, E, L, A, R, O, T | In that bar: select, pen, highlighter, eraser, line, arrow, rectangle, ellipse, text. Delete takes the selected mark away, Esc closes the bar |
| Ctrl+Z, Ctrl+Y | Undo, redo |
| Ctrl+P | Print |
| Ctrl+E | Convert files |
| Ctrl+3 | Two-page view |
| N | Night reading on or off |
| F5 | Presentation mode. Arrows, Space or a click move on, Esc leaves |
| Ctrl+B | Show or hide thumbnails |
| Ctrl+Shift+B | Books, or back to your PDFs |
| Ctrl+, | Settings |
| Page Up/Down, Space, arrows, Home, End | Move through the document |

In a book: arrows, Space, the wheel or a click at the side turn the page, Ctrl+B contents, Ctrl+F find, Ctrl+D bookmark, Ctrl+T reading settings, Ctrl++, Ctrl+- and Ctrl+0 text size or zoom, Backspace back to where you were before a jump, F11 full screen, Ctrl+W or Esc back to the shelf.

## Updates and privacy

Shorui has no account and no telemetry. It makes two kinds of network request, both to GitHub and both sending nothing but a `Shorui/<version>` user agent:

- The update check: one call to GitHub's public API for this repository's latest release. It runs when you press "Check for updates" and, unless you turn it off in Settings, at most twice a day when the app starts. If a newer version exists, a pop-up offers **Update now**, which downloads its installer, checks its SHA-256 and its signature, and runs it once your changes are saved, or **Later**, which puts it off until the next day. A version found is remembered, so the offer comes back on later starts until it is installed; until then a dot on the Settings button shows it is waiting.
- The neural OCR engine, only if you choose it in Settings: a one-time download of its files from this repository's releases.
- The Japanese dictionary, only if you choose it in Settings: a one-time download, from the same place. The words you look up stay on this PC.

Your documents and the text read from them never leave your PC.

When something goes wrong, Shorui writes down what, when, and in which part of the app: fixed sentences and numbers only. Never the name of a file or folder, what kind of file it was, its contents, or anything you type. The list stays on your PC, nothing is ever sent, and entries older than 30 days are removed. **Settings, Problems** shows all of it, copies it for when you ask for help, empties it, or turns it off.

Windows does not let an app make itself the default for a file type. "Choose what Shorui opens" in Settings opens Windows' own default-apps page for Shorui, where you confirm it.

## Books and safety

Books are made of web pages, so Shorui shows them with WebView2, the browser engine that comes with Windows. It is started only when you open Books. Books can come from anywhere, so they are kept on a short leash (`src/books/mod.rs`):

- Scripts in a book never run, and a book can't load anything from the internet: no pictures, fonts or trackers from outside. Links to the web open in your browser, after asking.
- PDFs are read by PDFium. Every other format is read by Shorui's own code in safe Rust, with limits on sizes and depth. A book that makes it fail is refused, and Shorui goes on. One in a watched folder that brings Shorui down twice is left alone.
- If the current bookshelf is missing, unreadable or older than the last recorded save, use Compare to check how many titles differ. Looking at the counts leaves both lists alone. A shelf backup remembers locations and cannot replace book files.
- The shelf, your places and notes are in `%APPDATA%\Shorui\books`. Nothing about what you read leaves your PC.
- On Android the same rules hold, in Android's WebView, which is cut off from the internet. Everything stays in the app's own storage, so uninstalling it removes the shelf, your places and notes.

## Scanned PDFs

A page with no text of its own is rendered at about 180 dpi and read by an OCR engine, on a thread of its own so rendering and scrolling never wait for it. The result goes into the same text layer as real text, so find, select, copy and annotations work unchanged. Pages you are looking at are read first; a search reads the rest one by one and says which page it has reached. What has been read is kept on disk (in `%LOCALAPPDATA%\Shorui\ocr-cache`, up to 256 MB), so a scan is read once, not every time you open it. Text from files with a password is never kept there. OCR can be switched off in Settings.

Pages set in columns are read column by column. Right-click, File, **Save a searchable copy** writes a second PDF with the recognised text invisible over the scans, so any other reader can find and copy it. Pages that have text already stay as they are, and so does your file.

There are two engines, chosen under Settings, Scanned pages:

- **Windows** (the default): the OCR engine built into Windows. Nothing to download; it reads the languages installed in Windows (Settings, Time & language, Language & region). Good on clean printed scans, weaker on skewed, low-resolution or noisy ones, and it spreads the letters of each word evenly across the word's box.
- **Neural**: PaddleOCR's PP-OCRv5 "mobile" detection and recognition models, run by ONNX Runtime. It finds each line of text, reads it straight even when the page is skewed, and gives every character its own box, so selections are exact. It runs on the graphics card through DirectML when there is a DirectX 12 one, and on the processor otherwise. Language packs: Latin (English and about 30 European languages), Chinese and Japanese (which also reads English), Korean (also English) and Cyrillic (Russian, Ukrainian, Bulgarian, Serbian and others, also English). A large pack for Chinese and Japanese reads poor scans better, and needs about 3 GB of memory while it runs on the processor.

The neural engine is not part of the installer. Choosing it downloads it once from this repository's releases [`ocr-models-1`](https://github.com/invictus-1/Shorui/releases/tag/ocr-models-1) and [`ocr-models-2`](https://github.com/invictus-1/Shorui/releases/tag/ocr-models-2): 20 MB for the shared runtime, and 7 MB for Latin, 14 MB for Chinese and Japanese, 8 MB for Korean, 8 MB for Cyrillic, 149 MB for the large pack. What is there already isn't fetched again. Each download is checked against a SHA-256 hash built into Shorui and thrown away if it doesn't match. ONNX Runtime's telemetry is switched off. "Remove the downloaded engines" in Settings checks each installed file against the release inventory. Files still in use (the engine was running) go the next time Shorui opens. Unrecognized files stay.

### The Japanese dictionary

Look up finds the longest word at the beginning of what is selected, since Japanese has no spaces, and takes endings off by rule: 食べませんでした leads to 食べる, 高くない to 高い. A result counts only if its kind of word can have that ending. Up to six entries are shown, common words first.

The words come from [JMdict/EDICT](https://www.edrdg.org/wiki/index.php/JMdict-EDICT_Dictionary_Project). This package uses the JMdict/EDICT dictionary files. These files are the property of the [Electronic Dictionary Research and Development Group](https://www.edrdg.org/), and are used in conformance with the Group's [licence](https://www.edrdg.org/edrdg/licence.html) ([Creative Commons Attribution-ShareAlike 4.0](https://creativecommons.org/licenses/by-sa/4.0/)). Copyright: James William Breen and the Electronic Dictionary Research and Development Group. The group has nothing to do with Shorui and doesn't endorse it.

`tools/dictionary-pack.py` turns the list into the compact file Shorui downloads from the release `ocr-models-2`: 13 MB, which take about as much memory once a word has been looked up. Changed in it: another form, and only the English meanings. The converted list is under the same licence, and Shorui claims no copyright on it. It is checked, kept and removed like the packs for the neural engine. Settings show the day of the word list. When a newer Shorui knows a newer list, the one you have goes on working until you choose "Update the dictionary" and the new one is there and in use.

#### A newer word list

The licence asks for regular updates from the newest list, so this is done **before every Shorui release**:

1. Fetch the newest list: `http://ftp.edrdg.org/pub/Nihongo/JMdict_e.gz`, into an empty folder. It is a download, so the owner says yes first. Take `JMdict_e` (English only), not `JMdict`.
2. Build it twice with the next number (1 was the list of 2026-12-25), and compare. Both have to be the same, byte for byte:

   ```powershell
   python -X utf8 tools/dictionary-pack-test.py
   python -I -X utf8 tools/dictionary-pack.py <folder>\JMdict_e.gz <out 1> 2
   python -I -X utf8 tools/dictionary-pack.py <folder>\JMdict_e.gz <out 2> 2
   Get-FileHash <out 1>\*.zip, <out 2>\*.zip
   ```

3. Put the lines it prints into the code. The `Edition` goes **first** in `DICTIONARIES` (`src/neural.rs`), the two files into `MODELS` and the `.ok` line into `MARKS` (`src/cache_guard.rs`), before the last one there. **The older ones stay in all three lists**: whoever has one keeps it until the update. If the pack is uploaded to another release than `ocr-models-2`, `release` gets its name.
4. Try it: `cargo test -- dictionary lookup neural cache_guard`, and with the real pack `$env:SHORUI_PACKS = "<out 1>"; cargo test the_real_one -- --ignored --nocapture`.
5. Upload the pack before the Shorui that asks for it, with its line of `SHA256SUMS.txt` and the text about JMdict in the release's description.

Measured on a test set of five deliberately bad scans (JPEG, noise, blur, up to 2° of skew, 105 to 150 dpi), share of characters read correctly:

| Engine | Four English pages | of which the worst (105 dpi, heavy noise) | Japanese page | All five |
| --- | --- | --- | --- | --- |
| Windows (English installed) | 1 to 95% | 1% | 15% | 58% |
| Neural, Latin | 79 to 100% | 79% | n/a | 94% |
| Neural, Chinese and Japanese | 1 to 99.7% | 1% | 90% | 74% |

Per page, that took about 0.2 s on an RTX 4090 through DirectML and about 1.2 s on the processor alone; the first page also loads the runtime. Pages already in the cache come back at once.

The models are Apache-2.0, converted to ONNX without other changes; ONNX Runtime is MIT; DirectML is redistributed under Microsoft's licence. The notices are in the download.

## Installer

`installer/` builds `Shorui Setup.exe`, one file that installs, updates and removes Shorui. It needs no administrator rights.

```powershell
tools\build-installer.ps1
```

The result is `dist\Shorui-Setup-<version>.exe`, with `shorui.exe`, `pdfium.dll` and Microsoft's C++ runtime (for the neural OCR) packed inside.

- Installs to `%LOCALAPPDATA%\Programs\Shorui` with a Start menu shortcut, an entry in Windows' installed apps list, and Shorui in "Open with" for PDFs and books. It does not change your default apps.
- Running it again updates in place, all or nothing, and offers Uninstall. Uninstall is also in Windows' installed apps list.
- Uninstall keeps your settings and bookshelf by default. You can tick a box to remove recognized settings and shelf records. PDFs, books, notes, covers and damaged copies stay. Shorui stops if it finds a link in the installation or data folders it checks.
- The uninstaller also removes its shortcuts, registration, problem records and recognized scan text. Extracted engines are checked by name, size and SHA-256. Unverified files and WebView data stay. Check the folders named on the last screen if you share the PC.
- `--silent` installs with no window. `--uninstall --silent` removes with no window. `--dir <folder>` installs elsewhere, and `--no-register` skips shortcuts and the registry.

### Portable

```powershell
tools\build-portable.ps1
```

Run after the installer's script, it makes `dist\Shorui-Portable-<version>.zip`: one folder to put anywhere, a USB stick included. The file `portable.txt` beside `shorui.exe` makes a copy portable. Settings, bookshelf, OCR engines and everything else Shorui keeps are then in the folder `Data` beside it. An installed Shorui ignores that file.

## How it stays fast

- `src/render.rs`: one worker thread owns PDFium and every open document. The UI thread never calls PDFium, so it never waits on a render.
- Pages are drawn as 1024px tiles, and only the tiles near the viewport are rendered. That keeps memory and render time flat at any zoom level.
- While you zoom, the tiles already on screen are scaled by the GPU. Sharp tiles replace them 80 ms after zoom stops, and a few times a second during a long zoom.
- Requests for tiles you have scrolled or zoomed past are cancelled before the worker gets to them.
- Search and text extraction run on the same worker one page at a time, behind tile rendering, so scrolling and zooming stay smooth while a search is running.
- OCR runs on its own thread. The worker renders a scanned page, hands the pixels over and carries on with tiles; a search that needs that page waits without holding anything up.
- PDFium loads and the file opens while the window is still being created.
- Undo keeps cheap inverse steps where it can (rotate, crop, move, add a blank page, add annotation). The others (delete, insert, fill in, redact) keep a copy of the document, but parts that are the same in several copies are kept once.
- Printing draws each page straight onto the printer's device context, so output is vector, not a scaled bitmap.

`src/app.rs` is the UI and view state, `src/crop.rs` the frame for cropping, `src/draw.rs` and `src/marks.rs` the drawing, `src/fill_in.rs` and `src/render_forms.rs` the forms, `src/redact_page.rs`, `src/redact.rs` and `src/pdf_file.rs` the redaction, `src/snapshots.rs` what undo keeps. `src/settings.rs` holds preferences, `src/updates.rs` the update check, `src/single.rs` the hand-over of files to the open window, `src/unsaved.rs` the sign for files with changes, `src/print.rs` the printing, `src/place.rs` where everything is kept, `src/taskbar.rs` the list on the taskbar icon, `src/aloud.rs` the reading aloud, `src/night.rs` the night colours, `src/ocr.rs` the OCR thread, the Windows engine and the cache, `src/neural.rs` the neural engine and the downloads, `src/dictionary.rs` and `src/app/lookup.rs` the Japanese dictionary. `problems/` keeps the list of what went wrong. `src/books/` reads books and serves them to the page in `ui/`, which is the shelf and the reader. `src/theme.rs` holds the design tokens from the Shorui design system.

## Measuring

The PDF test copies text, so whatever is on your clipboard is replaced, and it prints two pages to `printed.pdf` in the output folder with Microsoft Print to PDF.

Set `SHORUI_SELFTEST` to an output folder and pass a PDF. The app runs a scripted open, zoom, search, copy and edit, night reading and presentation mode, writes `log.txt` with timings and screenshots as `.bmp`, then exits. The edit step saves a copy as `edited.pdf` in that folder; the original is not changed. Set `SHORUI_CONFIG_DIR` to a scratch folder as well, so the run leaves your settings, recent files and OCR cache alone.

- `SHORUI_SELFTEST_OCR=<word>` with a scanned PDF instead: reads every page, searches for the word, and writes each page's text to `ocr-text.txt`. `SHORUI_OCR_ENGINE=windows|latin|cjk|korean|cyrillic|large` picks the engine. `SHORUI_SELFTEST_INSTALL=latin|cjk` first installs a neural engine through the real download path, and `SHORUI_OCR_URL` points that download somewhere else (a `file:///` folder works). `SHORUI_OCR_CPU=1` keeps the neural engine off the graphics card.
- `SHORUI_SELFTEST_BARS=1`: a picture of each bar (drawing, writing, redacting and its question, reading aloud, cropping) of the form fields, of a searchable copy being made and of the engines in Settings, then it exits. For looking at every language. A number from 560 on is the window's width.
- `SHORUI_SELFTEST_HOME=1` with no PDF: screenshots the start screen with the recent files in `SHORUI_CONFIG_DIR`.

## Icon

The icon is "Ribbon volume": a violet book with a gold ribbon. `assets/make_icon.py` draws it and writes `icon.ico` (16 to 256px), `icon-256.png`, `icon-64.rgba` and the Android app's `ic_launcher.png`. The build embeds the `.ico` in both the app and the installer, but doesn't run the script. It needs Python with Pillow.

## PDFium

`vendor\pdfium\pdfium.dll` is build 8193 from <https://github.com/bblanchon/pdfium-binaries>. Its licence is in `vendor\pdfium\LICENSE`. The ones for Android are in `vendor\pdfium\android`, from the same place. `tools\pdfium-android.py` set one flag in them, so they don't mix with the PDFium some Android versions bring along.

## Part of the 生活 Suite

<a href="https://github.com/invictus-1/Seikatsu/releases/latest"><img src="https://raw.githubusercontent.com/invictus-1/Seikatsu/main/docs/banner.svg" width="100%" alt="Seikatsu: one home for the whole suite"></a>

Shorui is one of the apps in the 生活 Suite. [**Seikatsu**](https://github.com/invictus-1/Seikatsu/releases/latest) is the hub: pick the apps you want, install them together, and update them all from one window. [See the whole suite](https://github.com/invictus-1/Seikatsu).

## Licence

Shorui is free software under the [GPLv3](LICENSE) with [additional terms](ADDITIONAL-TERMS.md). Use it, change it and share it. If you share it, include the source code, keep the credits, and don't pass it off as your own. What it includes from others is in [THIRD_PARTY.md](THIRD_PARTY.md).

**Shorui is free, and this page is its only home.** If you paid someone for it, the money didn't go to the people who made it.
