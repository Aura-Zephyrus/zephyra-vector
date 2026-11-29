# Skia capability study — mapping to text clarity, zstyle effects, and PDF

**Status: read-only study. No source, shader, `.zypui`, `.zstyle`, `Cargo.toml`,
test, or docs-site file was modified. The only artifact is this document.**

## 0. Source map and honesty about the checkout

| Path | What it actually is | Consequence for this study |
|---|---|---|
| `E:\example\chromium\skia` | Chromium's **Skia glue** only: `config/`, `ext/data/`, `public/mojom/`, `tools/` (~222 files). No `src/core`. | Not usable for algorithm evidence. |
| `E:\example\skia` | The real sparse Skia checkout: `src/core` (445 files), `src/gpu/ganesh`, `include/`, `modules/skparagraph` (~928 files). | All Skia file:line evidence below comes from here. |
| `E:\example\chromium\pdf` | Chromium PDF *plugin + PDFium integration*. | Used for the PDF task. |
| `E:\example\chromium\third_party\pdfium` | **Empty submodule** (0 files). `E:\example\chromium\pdfium` does not exist. | PDFium's internal renderer could not be read; conclusions about PDFium are inferred from its Chromium call sites, and are labelled as such. |

The Skia checkout is *sparse*. Present: `src/core/*`, `src/gpu/ganesh/*`,
`src/gpu/GradientBitmap.*`, `modules/skparagraph/*`. Absent: `src/shaders/gradients/*`,
`src/effects/*`, `src/image/*`, `src/text/*`, `src/core/SkScalerContext_FreeType.cpp`
(and every other platform scaler), `src/gpu/graphite/*`. Files referenced by present
code but absent on disk (e.g. `src/text/StrikeForGPU.h` included at
`src/core/SkStrikeSpec.cpp:19`) are noted where relevant. Therefore:

- Gradient *layout math* is evidenced from `src/gpu/ganesh/GrFragmentProcessors.cpp`
  and the LUT texture builder `src/gpu/GradientBitmap.cpp`; the canonical
  `SkLinearGradient` source itself is **not** in the checkout.
- FreeType autohint delegation is evidenced from the **descriptor flags and API**
  (`SkScalerContext.h`, `SkFont.cpp`) plus a source comment naming FreeType's LCD
  filter; the FreeType backend `.cpp` is **not** in the checkout. No claim is made
  about its internal `FT_*` calls.
- "Skia does X" below always cites a file that exists on disk.

---

## A. Task 1 — Text clarity / "线条太细": authoritative mechanisms

### A.1 Glyph identity: the 2-bit subpixel phase is part of the cache key

`E:\example\skia\src\core\SkGlyph.h:44-73`:

- `SkPackedGlyphID` packs a 16-bit glyph ID with **2 bits X + 2 bits Y**
  (`kGlyphIDLen = 16`, `kSubPixelPosLen = 2`, `kSubPixelX = 0`,
  `kGlyphID = 2`, `kSubPixelY = 18`, `kEndData = 20`).
- `kSubpixelRound = 1 / (1 << (2+1)) = 1/8` (line 69-70) — the rounding constant
  used when converting a device-space position into the quantized phase.
- `kFixedPointSubPixelPosBits = 16 - 2 = 14` (line 64-66): a 16.16 fixed-point
  translation contributes its two bits after the binary point to the phase.

`E:\example\skia\src\core\SkGlyph.h:140-210` is the authoritative packing recipe:

- `PackIDSubXSubY` (141-146): `(x << 0) | (y << 18) | (glyphID << 2)`.
- `PackIDSkPoint` (164-193): `x = (x - floor(x)) + 1.0`, then
  `int(x * 2^(2+bit)) & mask`. The `+1` is deliberate (159-163): it makes
  truncation equal floor for a `[-1,1)` fractional range, and the field mask
  removes the +1 again. This is the exact operation our
  `src/text/ab_glyph_source.rs:20-44` documents and deliberately declines to copy.
- `FixedToSub` (199-201) / `subToFixed` (207-210) convert between fixed point
  and the 2-bit phase.

`E:\example\skia\src\core\SkGlyph.cpp:693-731` — `SkGlyphPositionRoundingSpec`:

- For non-subpixel text, `halfAxisSampleFreq = 0.5` on both axes (696-697).
- For subpixel text, the axis that is *not* aligned uses `kSubpixelRound = 1/8`
  (700-705); `kX` alignment rounds Y, `kY` rounds X, `kNone` rounds both.
- `IgnorePositionMask` (713-717) zeros the phase field of the axis that must be
  integer; `IgnorePositionFieldMask` (719-725) masks that with the X/Y field masks.

`E:\example\skia\src\core\SkGlyph.cpp:689-691`: `FitsInAtlas` gates which glyphs
may enter the atlas by maximum dimension — i.e. the phase is only affordable
because Skia owns the whole cache.

**Meaning for us:** Skia's thin-stroke sharpness begins *before* rasterization:
the same glyph at phases 0/4, 1/4, 1/2, 3/4 is a **different cache entry**, so the
outline can be snapped/hinted once per phase and the blob is then drawn at an
integer offset. A single phase-free mask cannot reproduce this (see
`docs/TEXT_CLARITY_HARD_LIMIT.md:117-150`, which already verified the same
`SkGlyph.h` facts).

### A.2 Mask-format selection, LCD, grayscale fallback, gamma and hinting flags

`E:\example\skia\src\core\SkScalerContext.h:261-287` — descriptor flags:

- `kSubpixelPositioning_Flag = 0x0010` (266)
- `kForceAutohinting_Flag = 0x0020` (267) — "Use auto instead of bytecode hinting if hinting"
- `kHinting_Shift = 7`, two hinting bits (269-273)
- `kLCD_Vertical_Flag = 0x0200`, `kLCD_BGROrder_Flag = 0x0400` (275-278)
- `kGenA8FromLCD_Flag = 0x0800` — generate A8 from an LCD source, for GDI/CoreGraphics (280-282)
- `kLinearMetrics_Flag`, `kBaselineSnap_Flag` (283-284)

`E:\example\skia\src\core\SkScalerContext.cpp:1172-1183` — `compute_mask_format`:
`kAlias → kBW`, `kAntiAlias → kA8`, `kSubpixelAntiAlias → kLCD16`.
This is the grayscale-vs-LCD switch, in one place.

`E:\example\skia\src\core\SkScalerContext.cpp:1185-1202`: LCD is capped at
`SK_MAX_SIZE_FOR_LCDTEXT = 48` ("beyond this size, LCD doesn't appreciably improve
quality, but it always cost more RAM and draws slower"). Beyond that, LCD input is
down-converted to A8.

`E:\example\skia\src\core\SkScalerContext.cpp:1266-1298` — the actual decision:

1. Compute mask format from `SkFont::Edging` (1266).
2. If LCD and too big → `kA8_Format` + `kGenA8FromLCD_Flag` (1270-1273).
3. Otherwise map `SkSurfaceProps::pixelGeometry()`:
   `kUnknown → A8 fallback` (1278-1282), `kRGB_H → default` (1283-1285),
   `kBGR_H → kLCD_BGROrder_Flag` (1286-1288),
   `kRGB_V / kBGR_V → kLCD_Vertical_Flag` (+ BGR for kBGR_V) (1289-1295).

`E:\example\skia\src\core\SkScalerContext.cpp:1300-1318`: embedded bitmaps,
subpixel positioning, force-autohint, linear metrics, baseline snap and foreground
color are folded into the descriptor. `1322` applies `font.getHinting()`,
`1323` the luminance color, `1330-1331` device gamma and text contrast.
`1333-1338` disables fake gamma / contrast when the caller did not request them.
`1343-1351` builds the final descriptor that keys the strike cache.

API surface for hinting/autohint: `E:\example\skia\src\core\SkFont.cpp:104-128`
(`setForceAutoHinting`, `setSubpixel`, `setHinting`, `setEdging`) and
`E:\example\skia\src\core\SkFont.cpp:148-166` — `setupForAsPaths()` drops
embedded bitmaps and force-autohint, **sets `kSubpixel_PrivFlag`**, sets hinting to
`kNone`, downgrades `kSubpixelAntiAlias → kAntiAlias`, and canonicalizes the text
size. I.e. when Skia draws text as paths it deliberately removes hinting and uses
the transform for subpixel placement.

**FreeType delegation:** the exact backend source is absent from the sparse
checkout. What is verifiable: the autohint flag above, and
`E:\example\skia\src\core\SkScalerContext.cpp:456-460` — a comment in
`pack3xHToMask` naming "FreeType's default 5-tap LCD filter" with its external
documentation URL. Do not claim more than that from this checkout.

### A.3 Strike / atlas architecture

`E:\example\skia\src\core\SkStrikeSpec.cpp:31-37` `MakeMask`;
`39-47` `MakeTransformMask` (forces `setSubpixel(false)`);
`49-67` `MakePath` (again `setSubpixel(false)`, plus `setupForAsPaths`);
`101-127` `ShouldDrawAsPath` (hairline strokes, perspective, and matrices whose
scale² exceeds a 256² memory limit go the path route);
`133-159` descriptor → strike via `SkStrikeCache`.
`E:\example\skia\src\core\SkGlyphRunPainter.cpp:250-285` shows the resulting split:
accepted glyphs become `canvas->drawPath` under `setScaleTranslate`, rejected ones
stay on the mask path.
`E:\example\skia\src\core\SkGlyphRunPainter.cpp:236-240` is the grayscale fallback
rule we already follow: LCD blitting is only kept for `kN32` + `srcOver`; otherwise
surface props are cloned with `kUnknown_SkPixelGeometry`, forcing A8.

### A.4 Glyph mask generation: horizontal supersampling → FIR

`E:\example\skia\src\core\SkScalerContext.cpp:594-705` `GenerateImageFromPath`:

- Rasterizes the outline into an **A8 intermediate at 4 samples per pixel**
  (`samplesPerPixel = 4`, lines 621-640; vertical LCD swaps x/y via `matrix.setAll`,
  627-639).
- `615-616`: hairline stroke and anti-alias determined by the requested mask format.
- `683-704`: packs the supersampled A8 buffer into `kBW` (packA8ToA1), `kA8`
  (pack4xHToMask or LUT), or `kLCD16` (pack3x/pack4xHToMask).

`E:\example\skia\src\core\SkScalerContext.cpp:328-447` `pack4xHToMask` — the
authoritative LCD reconstruction:

- 12-tap FIRs, one per subpixel (373-381). Red is centered at 1/6 px, green at
  1/2 px (symmetric), blue at 5/6 px. Coefficients are a Gaussian with 5 samples
  = 3σ; sums slightly exceed 256 to simulate ink spread (362-371).
- `399-445`: sliding FIR loop; BGR reverses the R/B assignment (415-424);
  `kA8` output takes `(r+g+b)/3` (430-435); gamma LUT applied per channel
  (437-441); final `SkPack888ToRGB16` (442).

`E:\example\skia\src\core\SkScalerContext.cpp:449-460` `pack3xHToMask` uses
FreeType's 5-tap `[0x08, 0x4D, 0x56, 0x4D, 0x08]` behind
`SK_USE_LCD_TEXT_3X_FILTER`. (Our shader ports the 12-tap variant; see A.6.)

`E:\example\skia\src\core\SkScalerContext.cpp:710-759` `getImage`: if a mask filter
is present, the unfiltered glyph is regenerated, filtered, and the result is
clipped/zeroed where consecutive loads diverge — a cache-consistency detail worth
copying if we ever add per-glyph filters.

### A.5 Gamma / coverage correction (why thin strokes survive)

`E:\example\skia\src\core\SkMaskGamma.h:25-56`: linear alpha vs "gamma correcting"
alpha; luminance conversion via `SkColorSpaceLuminance`.
`SkMaskGamma.h:91-126`: `SkTMaskGamma(contrast, deviceGamma)` builds `kNumTables ×
256` LUTs. `SkScalerContext.h:47-52` fixes the precision at `SkTMaskGamma<3,3,3>`
(3 bits/channel) and records why: 2 bits lost fidelity, 3 bits fixed crbug #303942,
and 3 bits was chosen because "the Chrome UI turned out too green" with the
alternative.
`SkMaskGamma.h:229-246`: `preBlend(color)` selects a per-channel LUT by quantized
luminance.
`SkMaskGamma.cpp:37-58`: sRGB ↔ linear transfer functions; `60-72` selects
sRGB / linear / power-law by gamma value.
`SkMaskGamma.cpp:74-126`: `apply_contrast(a) = a + (1-a)·contrast·a`; then the
LUT solves for the alpha that makes a *linear* blend produce the desired
perceptual result, with the inverse-expression `(out-dst)/(src-dst)` at line 122
and a discontinuity guard at 96-103.

`E:\example\skia\src\core\SkBlitter_ARGB32.cpp:76-84` — the LCD alpha rule:
`maskA = (srcA-1) < dstA ? min(r,g,b) : max(r,g,b)` (skbug 40037823).
`115-116`: opaque source always uses `max`. This is exactly the rule our
`shaders/hlsl/shade.hlsli:281-287` implements.

### A.6 SDF generation — what Skia does differently from our `sdf::from_coverage`

`E:\example\skia\src\core\SkDistanceFieldGen.h:16-30`:
`Magnitude=4`, `Pad=4`, `Inset=2`, shader multiplier `4·255/128 = 7.96875`,
threshold `128/255 = 0.50196`.
`E:\example\skia\src\core\SkDistanceFieldGen.cpp:50-83` `found_edge`: an edge is
a transition across 128 **or two non-zero neighbors both below 128** — i.e. the
antialiased coverage value participates in edge detection, not a binary threshold.
`338-352` packs distance asymmetrically (`-4 .. +4·127/128`) so both signs are
equally spaced around 128.
`420-546` runs an 8-connected Euclidean distance transform in four directional
passes (`F1/F2/B1/B2`), storing both squared distance and a distance vector
(`DFData`, lines 30-34), then assigns sign from `alpha > 0.5` (530-536).
`549-575` feeds A8, `579-607` feeds LCD16 (averaged through `AlphaIter`).
`E:\example\skia\src\gpu\ganesh\GrDistanceFieldGenFromVector.cpp:734-742` generates
the same field directly from the vector path.

Our implementation (`src/text/sdf.rs:119-146`) binarizes coverage at `>=128` and
runs a Felzenszwalb–Huttenlocher squared EDT; `SDF_SPREAD = 8`, base tiers
`[128,256,512]` (`sdf.rs:11-38`). This is a legitimate, simpler design, but it
throws away the subpixel information present in the 128px-tier coverage bitmap.

### A.7 Actionable mapping: what is already ported, what is still achievable, what is not

**Already present (verified in this workspace, no change needed):**

| Skia mechanism | Our counterpart |
|---|---|
| Coverage contrast `a+(1-a)·c·a` | `shaders/hlsl/shade.hlsli:22-31` (`TEXT_CONTRAST = 1.0`; R2 pinned it, `tests/unit/shader_sync_tests.rs:119-149`) |
| Gamma-correcting LUT inverse | `shade.hlsli:33-55` (`gamma_correct_coverage`) |
| 12-tap LCD FIR + BGR reversal | `shade.hlsli:57-62`, `258-279`; CPU reference `src/render/cpu_raster.rs` |
| LCD `min/max` alpha rule | `shade.hlsli:281-287` + `src/paint.rs:635-650` (`range_has_lcd_text`, `g_dst` requirement) |
| MSDF corner preservation | `src/text/msdf.rs:43-44, 212-238, 248-311` |
| Tiered, never-upscaled atlas | `src/text/sdf.rs:14-38`, `src/text/atlas.rs:78-107` |
| STEM darkening for 13–16px CJK | `src/text/stack.rs:34-64` (`SMALL_TEXT_EMBOLDEN = 0.45`) |
| LCD16 → A8 fallback rule | `src/paint.rs:380-425`, `GlyphMask` enum; `shade.hlsli:218-308` |
| Deliberate **non**-adoption of 2-bit phase | `src/text/ab_glyph_source.rs:20-44` (explicit architecture comparison) |

**Achievable without new deps, in the SDF/MSDF shader + atlas (ranked):**

1. **Use AA coverage to place the SDF zero crossing (atlas-side, pure Rust).**
   `sdf::from_coverage` currently sets `inside[idx]=0` for `coverage >= 128`
   (line 127) and derives the distance from that binary mask. Skia's
   `found_edge` (`SkDistanceFieldGen.cpp:50-83`) uses the actual alpha and the
   "two sub-128 non-zero neighbors" rule. Concretely: at a boundary texel with
   coverage `a`, shift the boundary by `(a/255 - 0.5)` texels before running the
   EDT, or seed the EDT from a bilinear-interpolated crossing position. This
   recovers subpixel edge placement **without** adding a phase dimension to the
   atlas key, and is exactly the kind of information a 128px-tier CJK stroke
   already contains. Pure f32 + existing EDT; no new dependency, no vertex
   layout change, no shader/DXBC rebuild. Risk: low (atlas-only), but must be
   validated against the pinned glyph-UV roundtrip tests
   (`tests/unit/migrated_text_roundtrip.rs:74-108, 223-251`).
2. **Horizontal supersampling in the coverage generator.** Skia rasterizes LCD
   masks at 4 samples/px (`SkScalerContext.cpp:621-640`). Our
   `AbGlyphSource::rasterize` can rasterize the 128px tier at 2× horizontal with
   `ab_glyph` already at our disposal, box-filter down, then run `from_coverage`.
   This improves the *subpixel position of thin vertical stems* — the dominant
   CJK failure mode — at 2× CPU build cost per new glyph, zero per-frame cost,
   and zero shader change. Only do this if (1) lands first and is measured.
3. **Re-check AA half-width floor, not the contrast constant.** The shader
   already uses `aa = max(clamp(0.25·fwidth(s_msdf)), w)` with `w` supplied by
   layout (`shade.hlsli:238-249`). R2 pinned `TEXT_CONTRAST=1.0` and the 0.25
   coefficient; those are not free knobs. Any change must be justified with the
   same luminance-coverage histogram method used in `stack.rs:44-49`.
4. **`g_dst` availability must be enforced.** `paint.rs:635-650` documents that
   an unrefreshed target copy makes the LCD alpha silently degrade to `max` and
   produce color fringes. This is a correctness precondition, not an optimization.

**Not achievable here (cross-reference `docs/TEXT_CLARITY_HARD_LIMIT.md`):**

- FreeType-style hinting / auto-hinting: no hint data in the local CJK font
  (`fpgm` absent, `cvt ` absent, `0/29601` glyphs with instructions — see that
  doc §4) and `ab_glyph` has no hint pipeline. Dep gate forbids adding one.
- Per-subpixel-phase masks: `(font, glyph, px, subx, suby)` is 16× entries; with
  `ATLAS_SIZE=2048` this drops steady-state capacity from ~196 to ~12 CJK glyphs
  and reintroduces per-frame full-atlas eviction (that doc §3, `atlas.rs:78-107`).
- Display-size rasterization: breaks tier sharing and the pinned one-bitmap-many-
  sizes tests (`tests/unit/render/text_tests.rs:211-234`).

---

## B. Task 2 — Control rendering / zstyle effects: prioritized, feasible short list

Baseline in this workspace (so "add" means *wire through*, not invent):

- `paint.rs:77-231`: `Command::{Quad, Path, Image, Text, Custom}` with per-command
  `filter` and `blend`; `Command::Quad` already carries `radius`, `shape`,
  `stroke`, `decorations`.
- `filter.rs:59-79`: `Blur{sigma_x,sigma_y}`, `DropShadow{color,offset,sigma}`,
  refraction/pixel-offset variants; `SIGMA_TO_RADIUS = 3.0` (line 57).
- `shaders.rs:43-140, 145-172`: 24 PS variants including `PSBlurH/V`,
  `PSComposite`, all 14 separable blend modes, `PSHighlight`, `PSInnerShadow`,
  `PSHollowShadow`.
- `render/quad.rs:49-114`: fixed 56-byte `Vertex` (position, local, uv, color,
  corner, half_size, kind, shape) and `AA_BAND = 0.75` (116-128).
- `geom/stroke.rs:30-86`: `LineCap`, `LineJoin`, `StrokeStyle`, `stroke_outline`;
  `render/geom_clip.rs:41-58`: Sutherland–Hodgman triangle vs **rect**.
- `zstyle-compile/src/gradient.rs:1-7` explicitly marks gradients as
  "RENDERER-PENDING": syntax and data only.

The gate is `Cargo.toml:13-18` (six pure-Rust deps, `unsafe_code = forbid`) — every
item below stays inside it.

### P0 — Linear gradient fill for `Quad` (highest value / acceptable risk)

**Skia evidence.** Gradients are a *shader* in Skia:
`E:\example\skia\src\gpu\ganesh\GrFragmentProcessors.cpp:1038-1042` maps a linear
gradient to `GrGradientShader::MakeLinear`; `1044-1056` builds a radial layout
`float4(length(coord), 1, 0, 0)`; `1058-1096` builds a sweep layout from `atan2`
with `t = (angle/(2π) + 0.5 + bias)·scale` (line 1085). The color-stop evaluation
is texture-based: `E:\example\skia\src\gpu\GradientBitmap.h:16-35` — "The bitmap is
`numStops` wide and 2 tall: row 0 holds the premul colors and row 1 holds each stop
offset encoded as (mantissa, exponent, 0, 1) … The shader binary-searches the
offset row and mixes the two adjacent colors." `GradientBitmap.cpp:22-40` uses
`frexp`/F16 for offsets; `42-72` builds the `RGBA_F16` texture, with an even-spacing
fallback at line 57 and a <0.001 precision claim at 65-66.

**Algorithm sketch (pure Rust + one tiny texture):**

1. In `zstyle-compile::gradient::Gradient` (already parsed) resolve tokens to
   `Color`; build an `RGBA8` LUT of width `N = min(256, max(64, stops.len()*32))`,
   height 1, by linearly interpolating premultiplied stops in *linear* light and
   re-encoding to sRGB. Do this once per style fingerprint, not per frame.
2. CSS `Angle` (`gradient.rs:41-84`, radians, `0deg` = to top, clockwise) →
   direction `d = (sin θ, -cos θ)` in y-down screen space. For a rect with center
   `c` and half-extents `h`, projection half-length `L = |d.x|·h.x + |d.y|·h.y`;
   `t = clamp(0.5 + dot(p - c, d)/(2L), 0, 1)` (repeat/mirror modes extend this).
3. Upload the LUT as a small SRV and sample it in the `kind == 0` (RECT) branch of
   `ShadeSource` (`shade.hlsli:346+`). Reuse the quad's existing `uv` for `t` if a
   texture binding is not available; carry `t` as a per-vertex value computed from
   `local`/`half_size` (both already present, `render/quad.rs:61-101`).
4. Add a `Gradient` fill variant to `Command::Quad` (or a sibling command) and a
   gradient-texture namespace to `TextureRef` (`paint.rs:311-331`). No new Cargo
   dep; no change to the 56-byte vertex layout if `t` is derived in-shader.

**Risk/cost:** shader sources in `shaders/hlsl` **and** `shaders/wgsl` plus all
DXBC binaries must be regenerated; `shaders.rs:11-40` is the single source of
truth and the parity checklist (`SKIA_PARITY_CHECKLIST.md:14`) requires fxc
byte-identical rebuild. That is the only real cost; algorithmically this is the
cheapest high-impact item. Do linear first; radial/sweep are the same LUT with
the layout functions above.

### P0 — Rounded-rect drop shadow: nine-patch + existing blur (low risk)

**Skia evidence.** `E:\example\skia\src\core\SkBlurMaskFilterImpl.cpp:281-357`
`filterRRectToNine` is an explicit optimization: blurred rounded rectangles have
"most pixels in the center … the same as their neighbors" (345-349), so Skia
blurs only a small patch of size `ceil(radius) + margin + 1 (stretch) + margin +
ceil(radius)` (351-356), caches it for the same (radii, sigma), and stretches it.
It rejects ovals and inner shadows (295-311). Blur itself: `SkMaskBlurFilter.cpp:27-89`
`PlanGauss` uses **three sliding box passes** approximating a Gaussian, with
window `floor(σ·3√(2π)/4)` (line 30), border `3·((w-1)/2)` or `3·(w/2)-1` (79),
and a fixed-point weight (88); `114-207` is the O(1)-per-pixel triple-box scan;
`258-278` pins σ to `[0,135]` and a no-blur threshold of 1/3.
`E:\example\skia\src\core\SkBlurMask.cpp:37-42` converts CSS-like radius to
`σ = radius/√3 + 0.5`; `283-400` gives the analytic profile approach.
`E:\example\skia\src\core\SkDrawShadowInfo.h:35-81` gives shadow geometry math
(`AmbientBlurRadius`, `SpotBlurRadius`, `GetSpotParams`) for elevation-style shadows.

**Algorithm sketch:** our `Filter::DropShadow` already computes `offset + 3σ`
outsets (`filter.rs:50-79`) and `PSBlurH/V` already do separable Gaussian in RGBA
with `r = ⌈3σ⌉` and stride (`blur.hlsli:35-96`). Add an analytic path for the
common case "shadow of a rounded rect": generate/cache a `(2r+2·3σ+1)²` blurred
SDF mask for the exact `(radius, σ, shape)` tuple, then stretch the constant center.
This reuses `sd_round_rect` (`sdf.hlsli:44-96`) and the existing offscreen planner
(`paint.rs:575-612`) — no new dependency and no vertex layout change. Validate
against the existing `decoration.rs` outer-shadow contracts.

### P1 — Blend-mode correctness and coverage-as-alpha (near-zero risk)

**Skia evidence.** `E:\example\skia\src\core\SkBlendMode.cpp:58-96` is the Porter-
Duff coefficient table (15 entries) with `SkBlendModeCoeff::{kZero,kOne,kSA,kISA,
kDA,kIDA,kSC,kISC}`; modes above `kScreen` cannot use fixed-function coefficients
(86-88). `98-130` appends one raster-pipeline stage per mode. Most important for a
text-heavy UI: `22-51` — never pre-scale RGB coverage when the blend mode has a
source-alpha term; always pre-scale `Plus`. `SkBlendMode.h` is present in `include/core`.

**Action:** our shader table already has all separable modes (`shaders.rs:43-172`,
`nv12_ps_for_blend_mode` 277-295). Wire the *coefficient* path for the 15 PD modes
where the host supports fixed-function blending (saves a PS variant), and use
`SkBlendMode_ShouldPreScaleCoverage`'s rule when compositing LCD text under a
non-default blend. Pure lookup-table work on the Rust side; no new deps.

### P1 — Rounded-rect clip / mask from the existing SDF (low risk)

**Skia evidence.** `E:\example\skia\src\core\SkCanvas.cpp:1493-1506` `clipPath`
immediately reduces rect/oval paths to `onClipRect`/`onClipRRect` when the matrix
keeps rects rectangular — i.e. the common clip case never enters general path
clipping. `E:\example\skia\src\core\SkRRect.cpp:242-281` `scaleRadii` implements
the **CSS border-radius overlapping-curves rule verbatim** (cites W3C CSS3
Background §5.5): `f = min(Li/Si)`, scale all radii if `f < 1`, with
`flush_to_zero` at 229-240 and `clamp_to_zero` at 273-274.

**Action:** our `Command::PushClip/PopClip` are documented as zero producers
(`paint.rs:60-76, 195-203` warn that sorting breaks pairing). Rather than
revive them, clip at fragment time with `sd_round_rect` using the existing
`radius`/`shape` fields — this is already done for `Image` at
`shade.hlsli:333-339`. Generalize that mask to `Quad`/`Text` when a clip radius is
present, and implement `scaleRadii` in `core::CornerRadius` for oversized radii.
No new dep, small shader change, no new render pass.

### P2 — Dashed strokes on `Command::Path` (medium risk, pure Rust)

**Skia evidence:** `E:\example\skia\src\core\SkPathEffect.cpp:192-204` provides
`MakeSum`/`MakeCompose` — path effects compose rather than mutate. The dash
implementation itself is absent from the sparse checkout, so no algorithm claim is
made from it. Our `src/geom/stroke.rs:30-86` already expands a polyline with caps
and joins; dash can be implemented by segment subdivision **before**
`stroke_outline` (measure arc length, emit on/off runs, cap each run). Fits the
allowed deps. Cost: more vertices in `Command::Path`; MSAA-only AA
(`render/quad.rs:24-28`) stays as-is.

### P2 — General 2D transforms (medium/high risk)

**Skia evidence:** `SkCanvas.cpp:1355-1360` `concat`; matrix decomposition for
text at `SkScalerContext.h:176-219` and `SkScalerContext.cpp:1162-1170`
(`sk_relax` quantizes matrices to 1/1024 to stabilize cache keys).
Our `GlyphQuad` has `rotation: f32` and a COLR-only `transform: Option<[f32;6]>`
(`paint.rs:477-487`); the GPU vertex has **no** matrix channel. Adding one means
growing the 56-byte `Vertex` (`render/quad.rs:49-58`) and rebuilding every shader —
a cross-cutting change. Do this only if zstyle transform properties are actually
visible in screenshots; otherwise decompose into translate + scale + rotate, which
the existing channels can express for the common cases.

### P3 — Defer: true `mask-image`, full `backdrop-filter`, SVG filters, blend isolates

These require arbitrary offscreen/stencil/multi-pass compositing and new shader
resources. Skia does them in `src/gpu/ganesh/GrBlurUtils.cpp` (image-filter layers,
`SkCanvasPriv.cpp:234` `addImageFilterLayer`) and in GPU ops not present in this
checkout. Our `Filter::Refraction` already documents the per-element cost
(`filter.rs:80-186`: 8.4 ms/frame on the reference gallery). Syntax support alone
should not be advertised as visual support.

---

## C. Task 3 — PDF rendering: what Chromium actually does, and primitive mapping

### C.1 The decisive finding: Chromium does **not** render PDF pages with Skia drawing calls

The PDF page rasterizer is **PDFium**. Skia supplies the destination bitmap and
the final compositing; PDFium writes pixels directly into that bitmap.

- `E:\example\chromium\pdf\pdf.cc:40-50`: SDK initialization passes
  `kPdfUseSkiaRenderer` into `InitializeSDK(...)`;
  `pdf_features.cc:52` declares `BASE_FEATURE(kPdfUseSkiaRenderer,
  FEATURE_DISABLED_BY_DEFAULT)` — PDFium's Skia renderer is an *opt-in internal
  PDFium backend*, disabled by default in this Chromium snapshot. `pdf.cc:63-65`
  additionally allows a policy override.
- `E:\example\chromium\pdf\pdfium\pdfium_api_wrappers.cc:291-320`:
  `FPDFBitmap_CreateEx(..., FPDFBitmap_BGRA, buffer, stride)` then
  `FPDF_RenderPageBitmap(...)` — a raw BGRA pixel buffer, not an `SkCanvas`.
- `pdfium_engine.cc:4360-4377` `CreateBitmap` creates an `FPDFBitmap_CreateEx`
  over a region of an **`SkBitmap`** (`image_data`), choosing
  `FPDFBitmap_BGRA_Premul` when the client reports Skia-premultiplied alpha
  (`4386-4394` adds `FPDF_LCD_TEXT`, optionally `FPDF_GRAYSCALE`).
- `pdfium_engine.cc:4100-4123`: fill the dirty rect, then
  `FPDF_RenderPageBitmap_Start(...)`; the comment at 4118-4119 explicitly notes
  that PDFium converts unpremul→premul "in the middle stages of rendering in skia
  mode". `4126-4152` forms, shadows, caret, selections are drawn afterwards.
- `E:\example\chromium\pdf\paint_manager.cc:497-515` is explicit: *"pdfium directly
  modifies the pixmap rather than using skia"*; there is no Skia API to copy a
  pixmap subset, so Chromium does a manual row-by-row copy with alpha-type switch
  (`542-557`). Non-buffered path: `584-590` paints white then `drawImageRect`.
- `E:\example\chromium\pdf\pdf_view_web_plugin.cc:713,733` composites the page
  snapshot with `SkBlendMode::kSrc` and `canvas->drawImage(snapshot_, 0, 0)`;
  `2690` `InstallBuffer` installs the plugin's `SkSurface` pixels.
- **No `SkPicture` / `SkPictureRecorder` appears anywhere under
  `E:\example\chromium\pdf`** (searched `*.cc`/`*.h`). Skia's display list is used
  by our vector crate, not by Chromium's PDF viewer.

**Implication for `zephyra-pdf`:** "1:1 with Chromium pdf" does not mean
"replicate a Skia page renderer". It means (a) match PDFium's *output pixel
contract* (BGRA/BGRA_Premul, LCD text, gamma, antialiasing), and (b) reuse Skia's
primitive vocabulary only where we implement our own fallback rasterizer. Our
crate already has an optional `pdfium` feature (`zephyra-pdf/Cargo.toml:24-26,
45-47`) that delegates to the same engine — that is the true parity path. The
pure-Rust fallback (`src/raster.rs`) is the thing to improve.

### C.2 Essential PDF primitives: Skia vocabulary vs our implementation

| PDF capability | Skia primitive (evidence, `E:\example\skia`) | Our state | Verdict |
|---|---|---|---|
| Path construction (line/quad/cubic, rect, close) | `SkPath` (`src/core/SkPath.cpp:114-151` rect/oval/rrect makers; `892-905` quad/cubic conversion), `SkCanvas::drawPath` (`src/core/SkCanvas.cpp:1791-1794`) | `zephyra-pdf/src/content.rs:69-78` decodes `m/l/c/re/h/S/f/W/Do`; `raster.rs:512-546` flattens cubic with subdivided segments | **Have**, but flattening quality/AA is basic |
| Fill rules (nonzero / even-odd) | `SkPathFillType`, `SkPath::makeFillType` (`SkPath.cpp:628-635`) | `content.rs:12-17` + `raster.rs:284-332` implement both; tests at `raster.rs:980-990` | **Have** |
| Stroking | `SkPaint` style + stroke settings in `SkScalerContext.cpp:1250-1264`; `SkStrokeRec` at `643-647` | `content.rs:31-37` width/color; `raster.rs:334-370` `stroke_polygon`; separate richer `geom/stroke.rs:30-86` in zephyra-vector | **Have (thin)**; caps/joins/miter not carried from PDF `ExtGState` |
| Clipping | `SkCanvas::clipPath` (`SkCanvas.cpp:1493-1506`) with rect/rrect fast path | `raster.rs:147-170, 198-225` clip is `[i32;4]`; non-rect clips explicitly replaced by bounding box at `592-596` | **GAP — high priority** |
| Transforms (CTM, text matrix) | `SkCanvas::concat` (`SkCanvas.cpp:1355`), `SkMatrix` | `content.rs:32,49-56`; `raster.rs:371-387` `apply_ctm`/`compose_ctm` (affine 6 floats), `Mapper` handles `/Rotate` (`107-145`) | **Have (affine)**; perspective absent in both PDF subset and our mapper |
| Text | `SkCanvas::drawTextBlob` (`SkCanvas.cpp:2598-2611`), glyph runs (`2540-2596`) | `content.rs:39-67` text state/ops; `raster.rs:640-723` uses `fonts.rs`/`glyphs.rs` (`font8x8` + optional `ab_glyph`/CJK fallback) | **Partial** — no Type3, no embedded font programs, no CID mapping parity |
| Images | `SkCanvas::drawImageRect` (`SkCanvas.cpp:2411-2424`) | `content.rs:81` `DrawImage`, `raster.rs:90-105` `ImageData`; `xps-images` feature for PNG/JPEG (`Cargo.toml:28,50`) | **Partial** — no image masks (`/SMask`), no interpolation/smoothing flags |
| Gradients / shadings | `GrFragmentProcessors.cpp:1038-1096` + `GradientBitmap.*` | `document.rs:54,517-524` only *detects* `has_shadings`; no `sh` operator in `content.rs`; reported as `unsupported` (`content.rs:89-91,207-208`) | **Absent** — see task 2 P0 for the reusable LUT design |
| Blend / alpha / transparency groups | `SkBlendMode.cpp:58-130`, `SkCanvas::saveLayer` (`SkCanvas.cpp:499-503`) | No ExtGState blend/alpha constants in `DrawOp`; no soft-mask/transparency-group compositing | **Absent** |
| Patterns, tiling | Skia shader tile modes (`GrFragmentProcessors.cpp` gradient paths) | detection only (`document.rs:517`) | **Absent** |
| Display list / tile caching | `SkPictureRecorder.cpp:34-47,57-96` record → optimize → BBH; `SkRecordDraw` replay | Our analogue is `zephyra-vector::Command`/`DisplayList` (`paint.rs:77-231`), not used by `zephyra-pdf`; PDF raster is immediate-mode | **Architectural gap** |

**Priority for the PDF fallback, given the above:** (1) path clip instead of bbox
(`raster.rs:592-596`), (2) blend/alpha from ExtGState, (3) shading LUT reuse from
task 2 P0, (4) image SMask. For true Chromium parity, keep leveraging the
`pdfium` feature rather than expanding the fallback into a second PDFium.

---

## D. Cannot port due to dependencies / architecture — explicit boundary list

1. **FreeType or any hinting engine.** `zephyra-vector/Cargo.toml:13-18` permits
   only six pure-Rust deps; `unsafe_code = forbid` (line 29). FreeType is a native
   library. `docs/TEXT_CLARITY_HARD_LIMIT.md:17-115` records the gate audit and the
   local font's missing hint instructions. Not attempted.
2. **Skia itself / skrifa / fontdue.** Same gate. Even though Skia's Rust build
   metadata exposes `skrifa` with `autohint_shaping` (`E:\example\skia\MODULE.bazel.lock:6432`),
   adding it would breach the declared dependency allowlist.
3. **Per-subpixel-phase and display-size glyph caches.** Pure Rust can express the
   key, but 16× entries collapse atlas capacity (~196 → ~12 CJK glyphs,
   `atlas.rs:78-107`) and break pinned roundtrip tests. Rejected on architecture,
   not on dependency policy.
4. **SkSL / `SkRuntimeEffect`.** The gradient and layout shaders in
   `GrFragmentProcessors.cpp:1047-1096` are SkSL strings compiled by Skia at
   runtime. Our host consumes HLSL/WGSL + DXBC (`shaders.rs:11-40`); porting the
   *concept* is fine, the SkSL source is not.
5. **GPU raster pipeline, image-filter graph, `SkCanvas::saveLayer` layer stack.**
   `src/gpu/ganesh/GrBlurUtils.cpp`, `SkCanvasPriv.cpp:234`, `SkImageFilterCache.*`
   depend on a GPU abstraction we do not own. Our `DisplayList` deliberately uses
   per-command filters instead (`paint.rs:60-76`) — importing the layer-stack model
   would break the stable-sort contract.
6. **`SkPicture`/BBH display list for PDF.** Available in Skia
   (`SkPictureRecorder.cpp:57-96`) but Chromium's PDF viewer does not use it
   (C.1). Adding it to `zephyra-pdf` would be a new architecture, not a port.
7. **PDFium internals.** The submodule is empty at
   `E:\example\chromium\third_party\pdfium`; no claim is made about PDFium's own
   Skia-backend paths beyond the Chromium call sites in C.1.
8. **Sparse-checkout gaps.** FreeType backend, gradient shader sources, path-effect
   implementations (dash, corner, 1D), Graphite, and image-filter sources are not
   on disk. Any claim about their internals would be speculation and is omitted.

---

## Summary — top findings per task and quick wins

**Task 1 (text).** Skia's clarity comes from a *cache-key decision*
(`SkPackedGlyphID` 2-bit phase, `SkGlyph.h:44-73`), an explicit descriptor
(`SkScalerContext.h:261-287`; mask format at `SkScalerContext.cpp:1172-1183`),
4× horizontal supersampling + 12-tap FIR (`SkScalerContext.cpp:328-447, 594-705`),
gamma/contrast LUTs (`SkMaskGamma.cpp:74-126`), and a min/max LCD alpha rule
(`SkBlitter_ARGB32.cpp:76-84`). We already port the *shader half* of this
(`shade.hlsli:22-55, 57-62, 258-287`). The only realistic remaining gain inside
the gate is atlas-side: place the SDF zero crossing using AA coverage
(`SkDistanceFieldGen.cpp:50-83`) and optionally 2× horizontal supersampling —
**not** hinting or phase-keyed masks.

**Task 2 (effects).** Highest value / lowest risk: (1) linear gradient LUT fill
using `GradientBitmap.h:16-35` + `GrFragmentProcessors.cpp:1038-1042`, (2)
nine-patch rounded-rect shadow using `SkBlurMaskFilterImpl.cpp:281-357` on top of
our existing blur pipeline, (3) PD coefficient/blend-coverage correctness from
`SkBlendMode.cpp:22-96`, (4) SDF-based rounded clip + CSS radius scaling from
`SkRRect.cpp:229-281`. All stay inside the six-dependency gate; gradient and clip
changes require the HLSL/WGSL + DXBC rebuild discipline.

**Task 3 (PDF).** Chromium's page rasterizer is PDFium writing into an SkBitmap;
Skia is only the bitmap/compositor (`paint_manager.cc:497-515`,
`pdfium_api_wrappers.cc:291-320`, `pdf.cc:40-50`). Our `pdfium` feature is the
real parity lever. For the pure-Rust fallback the largest gaps are arbitrary path
clipping, blend/alpha, shadings, and image masks — gradient LUT work from task 2
can be reused for shadings.

**Quick wins (no new deps, no shader rebuild):** use AA-aware zero-crossing in
`sdf::from_coverage`; enforce `g_dst` freshness for LCD text; implement
`SkRRect::scaleRadii`'s CSS rule in `core::CornerRadius`; port
`SkBlendMode_ShouldPreScaleCoverage` to our blend selection table; replace
`zephyra-pdf`'s bbox clip with a scanline path clip.

**Confirmation:** this session performed reads and searches only. The only write
was this file, `E:\zephyra-workspace\zephyra-vector\docs\SKIA_FINDINGS.md`.
