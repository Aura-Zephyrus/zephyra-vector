"""Real-MCP A/B metric table for the Skia shader-mode handoff.

Usage: python docs/skia-shader/ab_metrics.py <off-home> <on-home> [off-ac] [on-ac]
Uses the exact `text_metrics` implementation that produced SKIA_TEXT_AUDIT.md.
"""
from __future__ import annotations

import sys

ROOT = r"E:\zephyra-workspace"
sys.path.insert(0, ROOT + r"\zephyra-gallery\docs\visual-diagnosis")
sys.path.insert(0, ROOT + r"\tmp\text-compare")
from analyze_aa import text_metrics  # noqa: E402

BG = (28, 46, 56)
HEADER_BG = (21, 28, 39)
TXT = (231, 240, 244)

HOME_CROPS = [
    ("top CJK title", (4, 6, 150, 40), HEADER_BG),
    ("Home heading", (288, 84, 70, 28), BG),
    ("WinUI Gallery title", (288, 170, 220, 28), BG),
    ("card title", (300, 272, 160, 22), BG),
    ("card body", (300, 297, 220, 20), BG),
]
AC_CROPS = [
    ("AC title", (288, 84, 120, 30), BG),
    ("AC subtitle", (288, 145, 250, 20), BG),
    ("AC card title", (300, 272, 180, 22), BG),
    ("AC card body", (300, 294, 220, 28), BG),
]


def m(path, crop, bg):
    r = text_metrics(path, crop, bg, TXT)
    if not r:
        return None
    return (100 * r["gray"], r["runMean"], r["g95"], r["mass"], r["box"])


def table(a_path, b_path, crops):
    print(f"{'crop':<22} {'A fr%':>7} {'B fr%':>7} {'dfr':>7} "
          f"{'A run':>7} {'B run':>7} {'drun%':>7} {'A g95':>7} {'B g95':>7} {'dg95':>7} verdict")
    print("-" * 112)
    for name, crop, bg in crops:
        a, b = m(a_path, crop, bg), m(b_path, crop, bg)
        if not a or not b:
            print(f"{name:<22} NO FOREGROUND")
            continue
        df, dr, dg = b[0] - a[0], 100 * (b[1] / a[1] - 1) if a[1] else 0, b[2] - a[2]
        ok = abs(df) <= 1.0 and abs(dr) <= 3.0 and abs(dg) <= 0.05
        print(f"{name:<22} {a[0]:7.2f} {b[0]:7.2f} {df:+7.2f} "
              f"{a[1]:7.3f} {b[1]:7.3f} {dr:+7.1f} {a[2]:7.3f} {b[2]:7.3f} {dg:+7.3f} "
              f"{'PASS' if ok else 'FAIL'}  boxes={a[4]}/{b[4]}")


if __name__ == "__main__":
    table(sys.argv[1], sys.argv[2], HOME_CROPS)
    if len(sys.argv) >= 5:
        print()
        table(sys.argv[3], sys.argv[4], AC_CROPS)
