"""Measure SVG icon edge antialiasing from a real MCP screenshot.

Usage:
    python analyze_aa.py <png> <x> <y> <w> <h> [label]

The crop is an icon rect taken from get_tree/get_props (absolute physical pixels).
For each pixel we recover an approximate coverage by projecting the RGB value onto
the line between the local background colour and the icon foreground colour:
    coverage = dot(px - bg, fg - bg) / |fg - bg|^2
The two endpoint colours are estimated from the crop itself (modal colour = bg,
most distant colour from bg = fg), so no manual palette is needed.

Reported:
  intermediate pixels  -- 0.05 < coverage < 0.95
  distinct levels      -- number of distinct quantised coverages (1/32 steps)
  hard jumps           -- adjacent-pixel coverage steps >= 0.5
  max step             -- largest adjacent-pixel coverage step
"""

import sys
from collections import Counter

import numpy as np
from PIL import Image


def analyze(path: str, x: int, y: int, w: int, h: int, label: str) -> dict:
    img = Image.open(path).convert("RGB")
    crop = np.asarray(img.crop((x, y, x + w, y + h)), dtype=np.float64)
    flat = crop.reshape(-1, 3)
    # Background = most common exact colour in the crop (icons occupy a minority
    # of the pixels, even at 22px).
    bg = np.asarray(Counter(map(tuple, flat.astype(np.uint8))).most_common(1)[0][0], dtype=np.float64)
    dist = np.linalg.norm(flat - bg, axis=1)
    fg = flat[int(np.argmax(dist))]
    axis = fg - bg
    denom = float(np.dot(axis, axis))
    if denom < 1.0:
        raise ValueError("crop has no contrast; wrong icon rect?")
    cov = ((flat - bg) @ axis) / denom
    cov = np.clip(cov, 0.0, 1.0).reshape(h, w)

    mid = int(np.sum((cov > 0.05) & (cov < 0.95)))
    levels = sorted({int(round(v * 32)) for v in cov.flatten() if 0.05 < v < 0.95})
    steps = []
    steps.extend(np.abs(np.diff(cov, axis=1)).flatten().tolist())
    steps.extend(np.abs(np.diff(cov, axis=0)).flatten().tolist())
    hard = int(np.sum(np.asarray(steps) >= 0.5))
    max_step = float(max(steps)) if steps else 0.0
    # Only jumps between two *intermediate* pixels indicate a stair-step on a
    # diagonal edge. A solid pixel next to a background pixel is an axis-aligned
    # boundary and is expected to have a large step even with perfect AA.
    midmask = (cov > 0.05) & (cov < 0.95)
    mid_steps = []
    mid_steps.extend(np.abs(np.diff(cov, axis=1)[midmask[:, :-1] & midmask[:, 1:]]).tolist())
    mid_steps.extend(np.abs(np.diff(cov, axis=0)[midmask[:-1, :] & midmask[1:, :]]).tolist())
    hard_mid = int(np.sum(np.asarray(mid_steps) >= 0.5))
    return {
        "label": label,
        "crop": f"{x},{y} {w}x{h}",
        "bg": tuple(bg.astype(int)),
        "fg": tuple(fg.astype(int)),
        "intermediate_pixels": mid,
        "distinct_levels": len(levels),
        "levels_1_32": levels,
        "hard_jumps": hard,
        "hard_jumps_between_intermediate": hard_mid,
        "max_step": round(max_step, 4),
        "coverage_grid": [[round(float(v), 3) for v in row] for row in cov],
    }


def main() -> None:
    if len(sys.argv) < 6:
        raise SystemExit(__doc__)
    path, x, y, w, h = sys.argv[1:6]
    label = sys.argv[6] if len(sys.argv) > 6 else path
    r = analyze(path, int(x), int(y), int(w), int(h), label)
    for k in ("label", "crop", "bg", "fg", "intermediate_pixels", "distinct_levels", "hard_jumps", "hard_jumps_between_intermediate", "max_step"):
        print(f"{k}: {r[k]}")
    print("levels(1/32):", r["levels_1_32"])
    print("coverage grid:")
    for row in r["coverage_grid"]:
        print(" ".join(f"{v:.2f}" for v in row))


if __name__ == "__main__":
    main()
