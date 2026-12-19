"""Render the hub's icon source and the installer bitmaps from the BuildMed logo.

The logo geometry is copied from BuildMed/main-website `public/brand/logo.svg`
(a 100x100 rounded square, a cross and an ECG stroke). Pillow draws it at 4x
and scales down, so no SVG renderer is needed. The bitmaps hold no text: the
installer draws its text at runtime with the system font.

Usage (developer tool, never shipped):
    python render_images.py <src-tauri dir>

Writes:
    icons/icon-source.png          1024x1024, input for `cargo tauri icon`
    windows/nsis/header.bmp        150x57, Modern UI header image
    windows/nsis/sidebar.bmp       164x314, Modern UI finish page
    windows/nsis/setup-banner.bmp  the banner on the one-page setup
"""

import sys
from pathlib import Path

from PIL import Image, ImageDraw

SS = 4  # supersampling factor

BG = (7, 17, 31)
BG2 = (12, 28, 51)
ACCENT = (42, 212, 240)


def lerp(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))


def logo(size):
    """The BuildMed logo as an RGBA image of `size` pixels."""
    s = size * SS
    k = s / 100.0
    # Diagonal gradient #00A9CC -> #0B2A5B.
    n = 256
    grad = Image.new("RGB", (n, n))
    px = grad.load()
    c0, c1 = (0x00, 0xA9, 0xCC), (0x0B, 0x2A, 0x5B)
    for y in range(n):
        for x in range(n):
            px[x, y] = lerp(c0, c1, (x + y) / (2 * (n - 1)))
    grad = grad.resize((s, s), Image.BICUBIC)
    mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, s - 1, s - 1], radius=24 * k, fill=255)
    out = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    out.paste(grad, (0, 0), mask)
    d = ImageDraw.Draw(out)
    for x, y, w, h in [(41, 17, 18, 24), (41, 59, 18, 24), (17, 41, 24, 18), (41, 41, 18, 18)]:
        d.rectangle([x * k, y * k, (x + w) * k - 1, (y + h) * k - 1], fill="white")
    pts = [(59, 50), (66, 50), (71, 38), (79, 62), (84, 50), (91, 50)]
    pts = [(x * k, y * k) for x, y in pts]
    width = round(6 * k)
    d.line(pts, fill="white", width=width, joint="curve")
    r = width / 2
    for x, y in (pts[0], pts[-1]):
        d.ellipse([x - r, y - r, x + r, y + r], fill="white")
    return out.resize((size, size), Image.LANCZOS)


def background(w, h):
    img = Image.new("RGB", (w, h))
    px = img.load()
    for y in range(h):
        for x in range(w):
            px[x, y] = lerp(BG, BG2, (x / w + y / h) / 2)
    return img


def glow(img, cx, cy, radius, colour, strength):
    px = img.load()
    w, h = img.size
    for y in range(h):
        for x in range(w):
            d = ((x - cx) ** 2 + (y - cy) ** 2) ** 0.5 / radius
            if d < 1:
                px[x, y] = lerp(px[x, y], colour, strength * (1 - d) ** 2)


def ecg(img, y, x0, scale, colour, width):
    """The ECG motif from the BuildMed banner, starting at x0."""
    d = ImageDraw.Draw(img)
    seg = [(12, -5), (10, 5), (26, 0), (8, 6), (14, -56), (14, 80), (10, -24), (30, 0), (14, -10), (14, 10)]
    x, yy = x0, y
    pts = [(0, y), (x, y)]
    for dx, dy in seg:
        x += dx * scale
        yy += dy * scale
        pts.append((x, yy))
    pts.append((img.size[0], yy))
    d.line(pts, fill=colour, width=width, joint="curve")


def paste(dst, src, x, y):
    dst.paste(src, (round(x), round(y)), src)


def header(path):
    w, h = 150, 57
    img = background(w, h)
    glow(img, 130, 10, 90, ACCENT, 0.25)
    paste(img, logo(36), w - 36 - 12, (h - 36) / 2)
    img.save(path)


def sidebar(path):
    w, h = 164, 314
    img = background(w, h)
    glow(img, 110, 120, 170, ACCENT, 0.3)
    ecg(img, 230, 60, 0.75, (24, 92, 140), 2)
    paste(img, logo(88), (w - 88) / 2, 76)
    img.save(path)


def setup_banner(path):
    # Shown stretched across the top of the setup page (300 x 64 dialog units).
    w, h = 600, 132
    img = background(w, h)
    glow(img, 470, 30, 280, ACCENT, 0.24)
    ecg(img, 96, 300, 1.0, (26, 86, 132), 3)
    paste(img, logo(84), 24, (h - 84) / 2)
    img.save(path)


def main():
    root = Path(sys.argv[1])
    logo(1024).save(root / "icons" / "icon-source.png")
    nsis = root / "windows" / "nsis"
    header(nsis / "header.bmp")
    sidebar(nsis / "sidebar.bmp")
    setup_banner(nsis / "setup-banner.bmp")


if __name__ == "__main__":
    main()
