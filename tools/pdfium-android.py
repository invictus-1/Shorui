"""Makes PDFium's Android libraries use their own parts first (the flag DF_SYMBOLIC).

Android up to 7 has a PDFium and a FreeType of its own in every app. Without the flag ours calls
those, and crashes.

Run after putting new ones into vendor/pdfium/android:  python tools/pdfium-android.py
"""
import pathlib, struct

DYNAMIC, FLAGS, SYMBOLIC = 2, 0x1E, 2
for f in sorted((pathlib.Path(__file__).resolve().parent.parent / "vendor/pdfium/android").glob("*/libpdfium.so")):
    b = bytearray(f.read_bytes())
    assert b[:4] == b"\x7fELF" and b[5] == 1, f
    wide = b[4] == 2
    table, size, count = (struct.unpack_from("<Q", b, 32)[0], *struct.unpack_from("<HH", b, 54)) if wide else (struct.unpack_from("<I", b, 28)[0], *struct.unpack_from("<HH", b, 42))
    for at in range(table, table + size * count, size):
        if struct.unpack_from("<I", b, at)[0] == DYNAMIC:
            at = struct.unpack_from("<Q", b, at + 8)[0] if wide else struct.unpack_from("<I", b, at + 4)[0]
            break
    pair = "<QQ" if wide else "<II"
    while (tag := struct.unpack_from(pair, b, at))[0] != FLAGS:
        assert tag[0], f"{f} has no flags"
        at += struct.calcsize(pair)
    if tag[1] & SYMBOLIC:
        print(f.parent.name, "has it")
        continue
    struct.pack_into(pair, b, at, FLAGS, tag[1] | SYMBOLIC)
    f.write_bytes(b)
    print(f.parent.name, "done")
