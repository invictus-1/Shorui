# Third-party components

Shorui's own code, pictures and text are under the GPLv3 with additional terms (see `LICENSE` and `ADDITIONAL-TERMS.md`). The installer also ships:

| Component | Where | Licence |
| --- | --- | --- |
| **PDFium**, built by [pdfium-binaries](https://github.com/bblanchon/pdfium-binaries) | `pdfium.dll` | Apache-2.0 and BSD-3-Clause (`licenses\PDFium.txt` where Shorui is installed) |
| **Microsoft Visual C++ runtime** 14.44 | `msvcp140.dll`, `msvcp140_1.dll`, `vcruntime140.dll`, `vcruntime140_1.dll` | Microsoft Visual Studio redistributable files |
| Rust libraries | inside `shorui.exe` and the installer | listed with their licences in `assets/rust-libraries.txt` (`licenses\Rust libraries.txt` where Shorui is installed) |

The Android app has the Rust libraries in `libshorui.so`, PDFium in `libpdfium.so` (with one flag changed by `tools/pdfium-android.py`; the licences are in the app's settings), Kotlin's standard library (Apache-2.0), and the public certificate "ISRG Root X1" of Let's Encrypt, so old Android versions can download updates.

The optional neural OCR engine is downloaded only when you choose it, from the releases [ocr-models-1](https://github.com/invictus-1/Shorui/releases/tag/ocr-models-1) and [ocr-models-2](https://github.com/invictus-1/Shorui/releases/tag/ocr-models-2). Its notices are in the download:

| Component | Licence |
| --- | --- |
| **ONNX Runtime** (Microsoft) | MIT |
| **DirectML** (Microsoft) | DirectML licence terms |
| **PP-OCRv5** models by [PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR), converted to ONNX | Apache-2.0 |

The optional Japanese dictionary is downloaded only when you choose it, from the release [ocr-models-2](https://github.com/invictus-1/Shorui/releases/tag/ocr-models-2). Its notice is in the download:

| Component | Licence |
| --- | --- |
| **[JMdict/EDICT](https://www.edrdg.org/wiki/index.php/JMdict-EDICT_Dictionary_Project)**, put into a compact form by `tools/dictionary-pack.py` | CC BY-SA 4.0 |

This package uses the JMdict/EDICT dictionary files. These files are the property of the [Electronic Dictionary Research and Development Group](https://www.edrdg.org/), and are used in conformance with the Group's [licence](https://www.edrdg.org/edrdg/licence.html). Copyright: James William Breen and the Electronic Dictionary Research and Development Group. Changed: put into another form, with only the English meanings. The compact form is under the same licence, [Creative Commons Attribution-ShareAlike 4.0](https://creativecommons.org/licenses/by-sa/4.0/). Shorui claims no copyright on it. The group has nothing to do with Shorui and doesn't endorse it.
