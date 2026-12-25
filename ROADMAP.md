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

Still to do:

- **Small print, neural engines**: not measured, so not changed. The same test does it: `SHORUI_OCR_ENGINE=latin`, `SHORUI_OCR_DIR=<folder with the unpacked packs>`, `SHORUI_OCR_UNCHECKED=1`.
- **More packs.** One more is an entry in `READERS` (`src/neural.rs`) and its files in `src/cache_guard.rs`. The models are at huggingface.co/PaddlePaddle, all Apache-2.0, as `inference.onnx`. The letters stand in `inference.yml` (`character_dict`) and go into `rec-<key>.txt`, one a line. Each pack is a zip in a GitHub release of Shorui.

  | Pack | Repository | inference.onnx, bytes | SHA-256 |
  |---|---|---|---|
  | Korean | korean_PP-OCRv5_mobile_rec_onnx | 13,418,787 | 92f0b7785e64fc9090106a241cf4c1eb97472824558272751b88a2a4476d3a08 |
  | Cyrillic | cyrillic_PP-OCRv5_mobile_rec_onnx | 8,048,799 | 5371ee1ddaa7983cc62d0818d99e982b6804638c85e4f960d59a574094e172e5 |
  | Large, finds lines | PP-OCRv5_server_det_onnx | 88,116,791 | 10803475a591f7dc623e24670fb5752ec94d39a1f8cf069aac1b6f0ce19cfc85 |
  | Large, reads Chinese, Japanese, English | PP-OCRv5_server_rec_onnx | 84,503,027 | d9dc333c9c7b042c6dffb8e33d72b6f65c9c1d463d0a3c2f78174fea55e94752 |

  Greek, Arabic, Devanagari, Thai, Tamil and Telugu are there too. Arabic runs from right to left, which nothing here knows yet. The large pack will be slow without a graphics card.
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

- A dictionary for the word you select, Japanese first.
- CBR and CB7 comics on Android. They are done for Windows, not released yet.

## Platform

- Code signing, so SmartScreen stops warning on the installer.
- Test against a corpus of large and awkward real-world PDFs.
- A portable build in each release. The script is there: `tools\build-portable.ps1`.
