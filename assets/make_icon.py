"""Draws the Shorui icon, "Ribbon volume", and writes every size the app needs.

The design is `icon.svg` (the hairline around the tile) and `small.svg` (without it, for 32px and less),
on a 64-unit grid. This draws the same shapes with Pillow, so no SVG renderer is needed.

Run from the project root:  python assets/make_icon.py
"""
import os
from PIL import Image, ImageDraw

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
TILE = ((0x27, 0x17, 0x43), (0x10, 0x0D, 0x1F))  # top to bottom
COVER = ((0xC4, 0x9A, 0xFF), (0x79, 0x42, 0xDC))
PAGES = (0xFF, 0xF3, 0xD9, 255)
SPINE = (0x63, 0x34, 0xB7, 255)
RIBBON = (0xFF, 0xDB, 0x78, 255)  # the gold
SS = 8  # drawn this many times larger, then scaled down for clean edges


def gradient(w: int, h: int, top, bottom) -> Image.Image:
    col = Image.new("RGBA", (1, h))
    for y in range(h):
        t = y / max(1, h - 1)
        col.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)) + (255,))
    return col.resize((w, h))


def draw(size: int) -> Image.Image:
    s = size * SS / 64
    big = size * SS
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))

    def box(x0, y0, x1, y1):
        return [round(x0 * s), round(y0 * s), round(x1 * s) - 1, round(y1 * s) - 1]

    def filled(x, y, w, h, r, colors):
        """A rounded rectangle with a top-to-bottom gradient over its own height."""
        mask = Image.new("L", (big, big), 0)
        ImageDraw.Draw(mask).rounded_rectangle(box(x, y, x + w, y + h), radius=r * s, fill=255)
        top = round(y * s)
        g = gradient(big, round(h * s), *colors)
        layer = Image.new("RGBA", (big, big), (0, 0, 0, 0))
        layer.paste(g, (0, top))
        img.paste(layer, (0, 0), mask)

    filled(0, 0, 64, 64, 14, TILE)
    d = ImageDraw.Draw(img)
    if size > 32:
        # A hairline, so the tile holds its shape on a dark taskbar.
        line = Image.new("RGBA", (big, big), (0, 0, 0, 0))
        ImageDraw.Draw(line).rounded_rectangle(box(0, 0, 64, 64), radius=14 * s,
                                               outline=(255, 255, 255, 61), width=max(1, round(1.3 * s)))
        img.alpha_composite(line)
        d = ImageDraw.Draw(img)
    filled(11, 6, 42, 52, 7, COVER)
    d = ImageDraw.Draw(img)
    d.rounded_rectangle(box(14, 45, 53, 55), radius=4 * s, fill=PAGES)
    d.rounded_rectangle(box(19, 7, 22, 43), radius=1 * s, fill=SPINE)
    d.polygon([(x * s, y * s) for x, y in ((33, 46), (44, 46), (44, 60), (38, 56), (33, 60))], fill=RIBBON)
    # Two lines of the title, with round ends.
    for x0, x1, y in ((29, 46, 20), (29, 40, 28)):
        d.rounded_rectangle(box(x0 - 2, y - 2, x1 + 2, y + 2), radius=2 * s, fill=PAGES)
    return img.resize((size, size), Image.LANCZOS)


sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
images = {n: draw(n) for n in sizes}
images[256].save(os.path.join(HERE, "icon.ico"), format="ICO", append_images=[images[n] for n in sizes[:-1]],
                 sizes=[(n, n) for n in sizes])
images[256].save(os.path.join(HERE, "icon-256.png"))
# Raw RGBA for the window and taskbar icon, so the app needs no image decoder.
open(os.path.join(HERE, "icon-64.rgba"), "wb").write(images[64].tobytes())
# The Android app's icon.
draw(192).save(os.path.join(ROOT, "android", "app", "src", "main", "res", "mipmap-xxxhdpi", "ic_launcher.png"))
print("wrote icon.ico, icon-256.png, icon-64.rgba and the Android ic_launcher.png")
