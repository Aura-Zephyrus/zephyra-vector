"""Save an 8x nearest-neighbour zoom of an icon crop for visual A/B inspection."""

import sys
from PIL import Image

if __name__ == "__main__":
    src, dst, x, y, w, h = sys.argv[1:7]
    img = Image.open(src).convert("RGB").crop((int(x), int(y), int(x) + int(w), int(y) + int(h)))
    img.resize((int(w) * 8, int(h) * 8), Image.Resampling.NEAREST).save(dst)
    print(dst)
