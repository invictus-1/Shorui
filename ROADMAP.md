# Roadmap

Planned work, not promises. Nothing here is started unless it says so. Sizes and speeds are estimates until measured.

## OCR

Shipped in 0.4.0: scanned pages are read with the OCR engine built into Windows.

Shipped in 0.5.0:

- **Neural OCR as an option.** PP-OCRv5 mobile detection and recognition, through the DirectML build of ONNX Runtime 1.24: on the graphics card when there is one, on the processor otherwise. Downloaded on request from the `ocr-models-1` release and checked against SHA-256 hashes in the code. Latin and Chinese/Japanese recognisers. On five bad test scans it read 94% of characters against the Windows engine's 58%.
- **OCR on its own thread**, so a slow page never holds up rendering. Visible pages first, then search, one page at a time.
- **Disk cache** of recognised text, keyed by the file's contents.
- **Progress**: find says which page OCR has reached.
- **Straightening**: each detected line is read along its own direction, which handles skew up to about 45° without a separate deskew step.
- **Per-character boxes** from the neural engine, from where CTC decoding saw each character.

Measured along the way, and why some planned items changed:

- Dynamic int8 quantisation made recognition slower on the processor (ONNX Runtime's integer convolutions) and wrecked detection. The models ship as fp32. Static (QDQ) quantisation with a calibration set might still pay off.
- DirectML is in maintenance at Microsoft. If it stops being updated, the replacement is Windows ML, which brings ONNX Runtime and its execution providers with Windows itself.

Built after 1.6.1, not released yet:

- **Searchable copy**: File, "Save a searchable copy" writes a second PDF with the recognised text invisible over the scans, in any script. The font has widths and no shapes, so it adds a few kilobytes. Checked with PDFium, MuPDF and pdftotext.
- **Reading order**: columns are read one after the other, for both engines and for text kept from earlier. Tables, forms and lists beside each other stay in rows (`src/columns.rs`).
- **Small print, Windows engine**: print below about 9 points is enlarged twice and read again. On 24 made-up bad scans (5 to 10 points, 72 to 300 dpi, noise) 62% of the letters instead of 56%; the best gains were 8% to 42% and 38% to 63%, and none got worse. Nothing helps 5 to 6 points at 72 to 105 dpi. Measured by `cargo test bad_scans_enlarged -- --ignored --nocapture`.

- **More packs**: Korean, Cyrillic, and a large one for Chinese and Japanese (release `ocr-models-2`, made by `tools/ocr-packs.py`, the same bytes every time). The first packs stay where they are, so nobody fetches them again. One more is an entry in `READERS` (`src/neural.rs`) and its files in `src/cache_guard.rs`.
- **Long and narrow lines, neural engines**: read a second time, in parts and stretched. The recognisers look every 8 pixels, and narrow letters fell between two looks.
- **Tables with a full line in each cell** aren't taken for columns any more.

  Letters right in per cent, on made-up A4 pages (`tools/ocr-scans.py`, `cargo test languages_read -- --ignored --nocapture`). Good: 200 dpi. Poor: 110 dpi, grey, grainy, 1 degree askew.

  | | 11 pt good | 11 pt poor | 8 pt good | 8 pt poor |
  |---|---|---|---|---|
  | Russian, Cyrillic pack | 100 | 99.6 | 100 | 92.8 |
  | Ukrainian, Cyrillic pack | 99.4 | 97.7 | 99.4 | 85.3 |
  | Korean pack | 100 | 98.9 | 100 | 91.3 |
  | Japanese, first pack | 100 | 93.3 | 100 | 75.6 |
  | Japanese, large pack | 99.8 | 98.1 | 99.9 | 91.1 |
  | Chinese, first pack | 99.9 | 98.5 | 98.8 | 82.7 |
  | Chinese, large pack | 100 | 99.5 | 100 | 91.6 |
  | Traditional Chinese, first pack | 96.2 | 83.0 | 94.9 | 57.7 |
  | Traditional Chinese, large pack | 100 | 91.1 | 97.6 | 72.3 |
  | French, Latin pack (before) | 100 (100) | 99.6 (99.6) | 100 (93.8) | 93.8 (91.6) |

  A page takes 1 to 2 seconds on a graphics card and 3 to 9 on a fast processor. On the processor the large pack takes 3 GB of memory, the others 1.2 to 1.5 GB.

Still to do:

- **More languages**: Greek, Arabic, Devanagari, Thai, Tamil and Telugu are at huggingface.co/PaddlePaddle too, all Apache-2.0. Arabic runs from right to left, which nothing here knows yet.
- **Handwriting**: of these, only the large reader names handwriting among what it reads, and its own page gives 58% for it, Chinese and English (printed: 90% and 87%). Enough to find a word, not to copy a letter. None of them is made for German or Cyrillic handwriting.
- **Text that runs down** (Japanese books): the neural engines read lines across only. What the Windows engine reads is written the right way into a searchable copy.

## Editing and annotations

Done, not released yet: shapes, arrows, text boxes, an eraser, pen colour and width, moving and changing marks and notes, filling in forms, redaction that removes the content, and undo that keeps shared parts only once.

- Forms that work out sums by themselves. Shorui runs no scripts, so this needs a safe way of its own.
- Redacting every place of a word at once.

## Reading

Shipped in 0.5.0: page and zoom remembered for every recent file, a start screen with covers and pinning, reopen closed tab, match case and whole-word search, a results list, presentation mode, and night reading.

Done, not released yet: reading aloud with the Windows voices, night reading that leaves photographs alone, small pictures in the outline, and recent files on the taskbar icon.

- Reading aloud on Android.

## Books

Shipped in 1.0.0: the bookshelf and reader. In 1.1.0: the Android app, and copying books to an e-ink Kindle.

- The Japanese dictionary for Android too. It is done for Windows, in PDFs and books, not released yet: `src/dictionary.rs`, with the pack from `tools/dictionary-pack.py` (another list: run it again, then put its three lines in `src/neural.rs` and `src/cache_guard.rs`, under a new file name).
- Dictionaries for other languages.
- CBR and CB7 comics on Android. They are done for Windows, not released yet.

## Platform

- Code signing, so SmartScreen stops warning on the installer.
- Test against a corpus of large and awkward real-world PDFs.
- A portable build in each release. The script is there: `tools\build-portable.ps1`.
