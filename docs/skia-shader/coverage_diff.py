"""Coverage-byte gate (§5.3 item 1) on identical crops of two real MCP captures."""
from __future__ import annotations

import sys

import numpy as np
from PIL import Image

W = np.array([0.2126, 0.7152, 0.0722], dtype=np.float32)


def lin(rgb):
    c = np.asarray(rgb, dtype=np.float32) / 255.0
    return np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4)


def coverage(path, crop, bg, txt):
    a = np.asarray(Image.open(path).convert("RGB")).astype(np.float32)
    x, y, w, h = crop
    s = a[y:y + h, x:x + w]
    bl, tl = float(np.dot(lin(bg), W)), float(np.dot(lin(txt), W))
    return np.clip((np.dot(lin(s), W) - bl) / (tl - bl), 0.0, 1.0)


def main():
    a, b = sys.argv[1], sys.argv[2]
    crops = [
        ("top CJK title", (4, 6, 150, 40), (21, 28, 39)),
        ("Home heading", (288, 84, 70, 28), (28, 46, 56)),
        ("WinUI Gallery", (288, 170, 220, 28), (28, 46, 56)),
        ("card title", (300, 272, 160, 22), (28, 46, 56)),
    ]
    TXT = (231, 240, 244)
    print(f"{'crop':<22} {'max|d|/255':>11} {'pixels>1/255':>13} {'mean|d|':>10}")
    for name, crop, bg in crops:
        ca, cb = coverage(a, crop, bg, TXT), coverage(b, crop, bg, TXT)
        d = np.abs(ca - cb)
        print(f"{name:<22} {d.max() * 255:11.2f} {100 * (d > 1 / 255).mean():12.1f}% "
              f"{d.mean() * 255:10.2f}")


if __name__ == "__main__":
    main()
