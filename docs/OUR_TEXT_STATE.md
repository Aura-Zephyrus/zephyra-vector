# OUR_TEXT_STATE — current-state / gap inventory for the Skia 1:1 text port

Status: read-only audit. No source, shader, test, manifest, or git state was changed by
this audit. The only artifact is this file. Line anchors are from the current working
tree (`E:\zephyra-workspace\zephyra-vector`) unless an absolute path is given.

## 0. Scope and how to read this document

Sources read exhaustively: `src/text/**` (13 files), `src/render/**` (6 files),
`src/shaders.rs`, all `shaders/{hlsl,wgsl,dxbc}` assets, `FONT_SMOOTHING_FIX.md`,
`docs/SKIA_FINDINGS.md`, `docs/TEXT_CLARITY_HARD_LIMIT.md`, `docs/TEXT_PARITY_R5.md`,
`SKIA_PARITY_CHECKLIST.md`, `Cargo.toml`, `src/lib.rs`, and every text-related test
(`tests/unit/text/*.rs`, `tests/unit/render/text_tests.rs`,
`tests/unit/{shader_sync_tests,lcd_range_tests,migrated_text_roundtrip,migrated_glyph_atlas_bmp}.rs`).
There is **no `benches/` directory** in this crate; performance harnesses live outside
it (`zephyra-probes/text/{text-lab,text-perf,text-soak}`, see §6).

Classification used below:

- **PORTED** — algorithm and numeric constants match a named Skia source, verified.
- **PARTIAL** — same idea / vocabulary, but a different algorithm, missing flags, or a
  deliberate simplification with a documented deviation.
- **MISSING** — no counterpart in this crate.
- **BOUNDARY** — deliberately not ported: dependency policy, host ownership, or
  atlas-architecture hard limit. Do not "fix" these without changing the gate.

---

## 1. Data flow / reusable surface (anchor map)

```
char stream
  └─ GlyphSource::shape / FontSet::shape   src/text/ab_glyph_source.rs:891-918, fontset.rs:307-369
      └─ ShapedRun / ShapedGlyph            src/text/shape.rs:17-45
          └─ TextStack::layout / shape_impl  src/text/stack.rs:315-505, 507-636
              └─ ShapedText (px_size!)       src/text/mod.rs:521-552
                  └─ glyph_quads (2 passes)  src/text/stack.rs:675-1053
                      ├─ ensure_glyph        src/text/stack.rs:186-209
                      ├─ GlyphAtlas          src/text/atlas.rs:428-844
                      └─ GlyphQuad/GlyphMask src/paint.rs:391-493
                          └─ Vertex (56 B)   src/render/quad.rs:49-114, 418-492, 1718-1843
                              └─ HLSL/WGSL glyph branch + DXBC
                                 shaders/hlsl/shade.hlsli:247-339
                                 shaders/wgsl/10_shade.wgsl.part:98-166
                                 src/shaders.rs:39-241
```

Key reusable types/functions for implementation agents:

| Concern | Reusable item | Anchor |
|---|---|---|
| Font-source seam | `GlyphSource` trait (`glyph_id`, `advance_in`, `rasterize_in`, `shape`, `metrics`, `set_variations`, `set_palette`, `color_layers_in`, `is_cjk`) | `src/text/mod.rs:143-243` |
| Concrete font backend | `AbGlyphSource`, `px_scale`, `shape_run`, `rasterize` | `src/text/ab_glyph_source.rs:88-113, 208-229, 368-488, 772-889` |
| Fallback chain | `FontSet`, `select`, `push_segment`, `embolden_for` | `src/text/fontset.rs:65-67, 129-182, 184-212, 307-369` |
| Shaping data | `ShapedGlyph`, `ShapedRun`, `bidi_runs`, `line_break_opportunities` | `src/text/shape.rs:17-45, 73-118` |
| Layout | `TextStack::layout`, `shape_impl`, `resolved_line_height` | `src/text/stack.rs:86-116, 315-505, 507-636` |
| Quad emission | `TextStack::glyph_quads`, `quads_from_shaped` | `src/text/stack.rs:713-1053`, `src/text/mod.rs:821-866` |
| Atlas / cache | `GlyphKey`, `GlyphAtlas`, `AtlasRaster`, `EvictionPolicy`, `LruEviction`, `AtlasStats` | `src/text/atlas.rs:93-118, 152-243, 428-844, 857-905` |
| SDF/MSDF | `sdf_tier`, `SDF_TIERS`, `SDF_SPREAD`, `SDF_PADDING`, `encode/decode`, `from_coverage`, `msdf::generate`, `error_correct`, outline helpers | `src/text/sdf.rs:11-41, 44-52, 56-157`; `src/text/msdf.rs:117-210, 265-395` |
| Mask semantics | `GlyphMask::{Coverage,Sdf,Msdf,LcdMsdf,ColorRgba}`, `LcdOrder`, `mode_code`, `w`, `embolden` | `src/paint.rs:380-461` |
| LCD precondition | `range_has_lcd_text` | `src/paint.rs:635-650`; gate `tests/unit/lcd_range_tests.rs:1-96` |
| Vertex bridge | `Vertex::from_glyph_rect`, `from_glyph_corners`, `AA_BAND`, `kind::GLYPH` | `src/render/quad.rs:116-128, 130-152, 418-492` |
| CPU reference | `CpuCanvas`, glyph modes, 12-tap FIR | `src/render/cpu_raster.rs:49-55, 294-337, 410, 573-577` |
| Shader asset source of truth | `HLSL_ENTRY`, `WGSL_PARTS`, `wgsl_source`, `VS_BYTECODE`, `PS_VARIANTS`, `ps::*`, `PS_NV12_VARIANTS`, `ps_nv12::*` | `src/shaders.rs:11-40, 43-140, 145-172, 174-270` |
| Synthetic bold / color | `offset_contours`, `rasterize_contours`, `ColorLayer`, `GradientPaint`, `compose_color_layers`, `decode_png` | `src/text/synthetic_bold.rs:19-147`; `src/text/color.rs:30-89`; `src/text/color_raster.rs:12-...`; `src/text/png.rs` |

---

## 2. Glyph generation path (mask / SDF / MSDF)

### 2.1 PORTED — multi-channel MSDF with corner preservation

`AbGlyphSource::rasterize` is the single new-glyph entry:
`src/text/ab_glyph_source.rs:772-889`. Order: embedded bitmap (`raster_bitmap`,
`:312-347`) → COLR paint graph (`raster_color_graph`, `:259-310`) → outline coverage +
segments → `msdf::generate` (`:865`). `AtlasRaster` carries RGB MSDF in `sdf` with the
true single-channel SDF copied into alpha (`:882-887`; consumer `atlas.rs:636-668`).

- Channel directions 120° apart and normal-based edge assignment:
  `src/text/msdf.rs:43-44, 226-263`.
- Curve flattening: quadratic fixed 8 subdivisions (`:66-79`), cubic chord-length
  adaptive 8..32 (`:81-100`). Documented deviation from msdfgen adaptive subdivision:
  `src/text/msdf.rs:13-24`.
- Generation hot loop: `src/text/msdf.rs:341-395` (see §6).
- Error correction (msdfgen simplification, protects color-switch corners):
  `src/text/msdf.rs:265-336`, called at `:393`; tests `:493-517`.
- Skia correspondence for *why* MSDF is needed is in `docs/SKIA_FINDINGS.md:195-215`
  (Skia instead uses `SkDistanceFieldGen`; see §2.2).

### 2.2 PARTIAL — SDF from coverage

`src/text/sdf.rs:56-157`:

- `edt_1d`/`edt_2d` are Felzenszwalb–Huttenlocher squared EDTs (`:56-112`).
- `from_coverage` (`:114-157`) bins coverage at `>=128` into inside/outside (`:136-140`)
  but **already places an AA texel's zero crossing at `coverage/255 - 0.5`**
  (`:124-135, 147-153`), a simplified version of Skia's `found_edge`
  (`E:\example\skia\src\core\SkDistanceFieldGen.cpp:50-83`; see
  `docs/SKIA_FINDINGS.md:235-247, 539-542` and `docs/TEXT_PARITY_R5.md:56-59`).
  What is *not* ported: the "two non-zero neighbours both below 128" edge rule,
  `Magnitude=4 / Pad=4 / Inset=2`, asymmetric packing `-4..+4·127/128`, the 4-pass
  8-connected Euclidean transform, and the `4·255/128 = 7.96875` shader multiplier /
  `128/255` threshold (`SkDistanceFieldGen.h:16-30`, `SkDistanceFieldGen.cpp:338-352,
  420-546`; `docs/SKIA_FINDINGS.md:197-215`).
- Our constants are `SDF_SPREAD = 8`, `SDF_PADDING = 8`, tiers `[128,256,512]`, base 128:
  `src/text/sdf.rs:11-41`; tests `src/text/sdf.rs:163-219`.

### 2.3 BOUNDARY — no native font rasterizer

Font decoding/rasterization is `ab_glyph` (`Cargo.toml:19-26`) and outline extraction is
`rustybuzz::ttf_parser`. No FreeType, no native scaler, no Skia path rasterizer. See §5.

---

## 3. Text run shaping, kerning, fallback

### 3.1 PORTED (via pure-Rust crates) — GSUB/GPOS, BiDi, UAX #14

- `AbGlyphSource::shape` iterates BiDi runs: `src/text/ab_glyph_source.rs:891-918`.
- `shape_run` builds a `rustybuzz` face, applies variable axes, enables
  `liga/clig/calt/ccmp/kern/mark/mkmk/locl` with user-tag override, sets direction/script,
  uses monotone-grapheme cluster level, then consumes glyph infos + positions
  (`:368-488`). Kerning is therefore GPOS/`kern` based, not a bespoke pair table; the
  merge rule matches Skia feature settings (`:413-429`).
- Scale invariant: font units → DIP uses `px_size / upem` (`:896-902`); `y_offset` sign is
  flipped for y-down (`:477-479`).
- Unicode helpers: `bidi_runs` `src/text/shape.rs:73-92`, `line_break_opportunities`
  (UAX #14 snapped to grapheme clusters) `:94-118`, `hyphenation_opportunities`
  (rule-based V|CV / VC|CV, no dictionary) `:120-149`, `naive_shape` fallback `:151-181`.
- Paragraph/layout: explicit breaks + auto breaks + grapheme hard-break, letter/word
  spacing applied once per cluster, Justify distributes to spaces, hyphens append a
  '-' glyph: `src/text/stack.rs:315-505`. Baseline/strut/align/rotation/arc:
  `src/text/stack.rs:507-636`; tests `tests/unit/text/stack_tests.rs:18-679`.

### 3.2 PORTED (Skia vocabulary) — metrics, strut, decorations, ellipsis, shadow

`FontMetrics` mirrors `SkFontMetrics` (`src/text/mod.rs:320-354`),
`StrutStyle` mirrors `SkStrutStyle` (`:356-371`), `TextDecoration`/`Style`/`Mode` mirror
SkParagraph (`:271-309`), `TextShadow` mirrors `SkTextShadow` (`:380-399`),
`max_lines`/`ellipsis` mirror SkParagraph (`src/text/stack.rs:538-575`). Decoration
styles and kGaps are emitted as RECT quads (`src/text/stack.rs:118-184, 932-1050`).
Corresponding Skia evidence: `docs/SKIA_FINDINGS.md:113-119, 279-295`; execution record
`SKIA_PARITY_CHECKLIST.md:34-64`.

### 3.3 PARTIAL — multi-font fallback

- `FontSet` selects by cmap coverage + family/weight/italic score and splits at
  **grapheme-cluster** boundaries (`src/text/fontset.rs:129-167, 307-369`); each segment
  is shaped by its own font (`:184-212`). No cross-font shaping by design (`:18-23`) —
  this is also correct HarfBuzz behaviour.
- `font_id` travels with `glyph_id` everywhere; `advance_in` is the only safe cursor
  width (`src/text/fontset.rs:230-243, 287-293`; `src/text/stack.rs:644-664`).
- Skia has no exact analogue in this checkout: the parity study cites
  `SkGlyphRun`/`SkStrikeSpec` and `SkTextBlob` vocabulary
  (`docs/SKIA_FINDINGS.md:127-141, 483`), but our fallback is an in-house score function.
- COLR/CBDT coverage: `src/text/color.rs:1-17`, `color_raster.rs:1-120`, `png.rs`;
  CBDT y-offset contract `src/text/ab_glyph_source.rs:83-86, 312-347` with test
  `:929-939`. Known gap: no real CBDT font sample validation (`src/text/mod.rs:50-52`).
- Synthetic bold is a pure-Rust contour offset (`src/text/synthetic_bold.rs:1-14, 19-83,
  90-147`), calibrated to wght≈700 for 15px CJK (`src/text/ab_glyph_source.rs:689-705`,
  `docs/TEXT_PARITY_R5.md:18-44`), with a separate atlas key bit
  (`src/text/stack.rs:55-80, 762-770, 796`). This is *not* a real wght instance.

---

## 4. Atlas / glyph cache

- Key `(font_id, glyph_id, px_size)` where `px_size` is the **SDF base tier**, not the
  display size: `src/text/atlas.rs:93-118`, `src/text/sdf.rs:29-38`. The `2-bit phase`
  dimension of `SkPackedGlyphID` is deliberately absent; rationale
  `src/text/ab_glyph_source.rs:20-44`, `docs/TEXT_CLARITY_HARD_LIMIT.md:80-115`.
- `ATLAS_SIZE = 2048` RGBA8 (16 MiB), shelf packer, padded slots, LRU eviction with
  total repack + `revision`: `src/text/atlas.rs:78-91, 324-394, 428-452, 540-626,
  670-758, 810-843`. Capacity ~196 CJK glyphs at 128 tier (`:80-85`).
- Two-pass `glyph_quads` is mandatory (insert all, then read uv), and cache hits must
  `touch` but must **not** re-rasterize: `src/text/stack.rs:675-772, 774-885`; measured
  rationale `:697-712`; uv assertion with `UV_EPS = 1e-4` `:818-833`.
- `revision` is the host upload trigger, not glyph count:
  `src/text/atlas.rs:442-447, 818-820`; host consumption
  `ZephyraCore/zephyra-core/src/paint.rs:180-205, 232-..., 904, 990-996`.
- Eviction policy is pluggable without rebuilding the atlas:
  `src/text/atlas.rs:47-72, 159-243, 500-519`; `TextStack::set_atlas_policy`
  `src/text/stack.rs:250-278`.
- Tests: `tests/unit/text/atlas_tests.rs:48-1234` (packing, eviction, policy drift,
  revision), `tests/unit/text/atlas_contract_tests.rs:142-299` (coordinate contract).

---

## 5. Gamma / coverage correction, LCD, subpixel — exact status

### 5.1 PORTED — shader-side SkMaskGamma / SkScalerContext math

| Skia source | Our code | Status |
|---|---|---|
| `SkMaskGamma.cpp:37-58` sRGB↔linear | `shaders/hlsl/shade.hlsli:22-28`; `shaders/wgsl/10_shade.wgsl.part:1-7` | PORTED (analytic transfer, no LUT) |
| `SkMaskGamma.cpp:74` `apply_contrast(a)=a+(1-a)·c·a` | `shade.hlsli:30-52`; `10_shade.wgsl.part:9-24`; `cpu_raster.rs:49-50, 361-364` | PORTED in shaders; CPU uses fixed `c=0.5` |
| `SkTMaskGamma_build_correcting_lut` `SkMaskGamma.cpp:92`: `adjustedContrast = contrast·linDst` | `shade.hlsli:39-44`; `10_shade.wgsl.part:13-17`; pinned by `tests/unit/shader_sync_tests.rs:144-157` | PORTED (font-smoothing fix) |
| `SkMaskGamma.cpp:74-126` gamma-correcting LUT inverse `(out-dst)/(src-dst)` | `shade.hlsli:54-68`; `10_shade.wgsl.part:25-33` | PARTIAL: canonical `dst = 1 - src`, mid-gray guard `abs(denom)<0.05`, no `SkTMaskGamma<3,3,3>` LUT / luminance quantization (`SkMaskGamma.h:91-126, 229-246`) |
| `SkScalerContext.cpp:328-447` 12-tap FIR, coefficients sum 272/256, BGR reversal in `pack4xHToMask` / `pack3xHToMask` | `shade.hlsli:70-74, 289-318`; `10_shade.wgsl.part:56-58, 129-150`; CPU reference `cpu_raster.rs:52-55, 309-329` | PORTED (shader/CPU); CPU folds RGB into luminance scalar `0.30/0.59/0.11` at `:329`, not per-channel |
| `SkBlitter_ARGB32.cpp:76-84` LCD alpha min/max (skbug 40037823) | `shade.hlsli:403-408` (LCD mode 3/4) + `shade.hlsli:440-443` (mode 7 integer blit); `10_shade.wgsl.part:210-234`; authoritative host precondition `src/paint.rs:742-750` (`range_has_lcd_text`); gate `tests/unit/lcd_range_tests.rs` | PORTED |
| `SkScalerContext.cpp:594-705, 621-640` 4 samples/px supersampling | `msdf_coverage_4x` `shade.hlsli:76-90`, `10_shade.wgsl.part:60-71` | PARTIAL: 4 MSDF `smoothstep` samples averaged, not a rasterized 4× A8 intermediate |
| `SkScalerContext.cpp:1266-1298` LCD/grayscale descriptor, `SK_MAX_SIZE_FOR_LCDTEXT=48`, `kGenA8FromLCD_Flag` | `TextStyle::lcd: Option<LcdOrder>` `src/text/mod.rs:467-476` (default `None` `:509`); `GlyphMask` `src/paint.rs:403-425` | MISSING descriptor/size cap; opt-in by caller, no pixel-geometry detection |
| `SkScalerContext.h:261-287` subpixel/hinting/autohint/baseline-snap descriptors | no counterpart | MISSING / BOUNDARY (§7) |
| `src/core/SkScalerContext.cpp:710-759` per-glyph mask filter cache consistency | no counterpart | MISSING |

### 5.2 Deliberate LCD deviation (documented, not a bug to "fix" blindly)

Per-channel coverage is multiplied into the **source** RGB; alpha is the Skia min/max
of the three coverages. It is **not** dual-source blending with per-channel dst
coefficients; the authoritative contract is `src/paint.rs:742-750`
(`range_has_lcd_text`) plus `SKIA_PARITY_CHECKLIST.md:86-93`. `g_dst` must be a fresh
target copy or alpha silently degrades to `max` and produces fringes
(`src/render/offscreen.rs:306-315`). ⚠ The older wording at
`src/text/mod.rs:53-56,516-523` ("alpha 取三通道最大值 … 固定取 max") is **stale** and
belongs to the integrator (`ddf66d`); do not quote it as current behaviour.

### 5.3 Pinned shader constants (do not tune without a new measurement)

- `TEXT_CONTRAST = 0.5` (Skia default) with `contrast·linDst` taper:
  `shade.hlsli:39-44`, `10_shade.wgsl.part:13-17`; gate
  `tests/unit/shader_sync_tests.rs:144-157`.
- AA half-width `aa = clamp(0.25·fwidth(s_msdf), ..., 0.5)` then `aa = max(aa, w)`:
  `shade.hlsli:267-278`, `10_shade.wgsl.part:115-120`; gate
  `tests/unit/shader_sync_tests.rs:134-142`. `w` is computed by layout as
  `AA_BAND / (2·spread·scale)` at `src/text/stack.rs:834-837` from `AA_BAND = 0.75`
  (`src/render/quad.rs:116-128`).
- Grayscale MSDF must use `msdf_coverage_4x`:
  `shade.hlsli:285-288`, `10_shade.wgsl.part:126-128`; gate
  `tests/unit/shader_sync_tests.rs:159-167`.

⚠ **Stale docs**: `docs/TEXT_CLARITY_HARD_LIMIT.md:156-159` and
`docs/TEXT_PARITY_R5.md:56-59` still state `TEXT_CONTRAST = 1.0` is pinned. That was
superseded by the font-smoothing fix (`FONT_SMOOTHING_FIX.md:1-29`). The *code* and
`shader_sync_tests.rs` are authoritative: the current value is **0.5**.

---

## 6. Rasterization hot loop and measured numbers

### 6.1 Known hot loop — `src/text/msdf.rs:341-395`

`generate()` cost is `O(padded_pixels × outline_segments)` per **new** glyph:

- `sdf::from_coverage` baseline SDF (`:350`) → two 2D EDTs (`sdf.rs:96-112, 143-144`);
- per texel, per channel, linear scan of that channel's segments
  (`:352-358, 367-387`, distance `distance_to_segment` `:212-224`);
- `error_correct` (`:393` → `:273-336`).

Aggravating factor: the CJK synthetic-bold path derives extra contours and
re-rasterizes coverage/segments (`src/text/ab_glyph_source.rs:837-864`), then the
`BOLD_FLAG` key keeps a separate bitmap (`src/text/stack.rs:55-69, 762-770`).
Steady state avoids all of this: `ensure_glyph` touches a cached entry without
rasterizing (`src/text/stack.rs:186-209`, `:697-712`), and ZephyraCore has landed the
**paint shape cache** — a per-`render()` `ShapeCache` keyed by
`(engine pointer, text, style fingerprint, max_width)` that survives `render_stable`
repasses (`ZephyraCore/zephyra-core/src/paint.rs:153-172, 232-237, 907-979`;
`ZephyraCore/zephyra-core/src/paint/shape_cache.rs:1-22, 60-89`). Opt-out
`ZEPHYRA_PAINT_OPT_DISABLE` at `zephyra-core/src/paint.rs:158-163`.

### 6.2 Performance figures (as supplied / corroborated)

- Task brief: full-page first-time glyph rasterization **5.4–5.6 s for 308 glyphs**,
  i.e. **~17–18 ms/glyph** (one-time, not per-frame). The crate independently documents
  the same regime: `ZephyraCore/zephyra-core/src/paint/startup.rs:5-7` — "O(pixels ×
  contour edges) … a 128px-tier CJK glyph often does tens of millions of point-to-segment
  distance computations; rasterizing several hundred glyphs on the first frame can take
  seconds and leaves the window blank." Progressive deferral (default off; opt-in
  `ZEPHYRA_FAST_STARTUP`, 64 glyphs/frame for 24 frames) is at `startup.rs:27-39, 61-100`.
  The 308-quad full page is also visible in `zephyra-gallery/docs/PERF_DIAGNOSIS.md:88`.
- Steady state is cheap: `zephyra-probes/text/text-perf/README.md:43-48` reports debug
  `total p50≈1.4 ms, p95≈3.3 ms, paint p95≈1.2 ms`; `text-soak/README.md:98-105`
  reports `evictions 0`, `glyphs 81`, non-emoji p95≈14 ms (emoji COLR ~330 ms in debug).

### 6.3 Visual metrics from the real gallery (1400×800, MCP `screenshot(repaint=true)`)

`FONT_SMOOTHING_FIX.md:31-46` (title crop / paragraph crop; g95 = p95 gradient):

| capture | gray fringe | 1px runs | runMean | g95 |
|---|---:|---:|---:|---:|
| title BEFORE | 3.64% | 28.37% | 2.899 | 0.707 |
| title AFTER | **8.53%** | **27.96%** | **2.917** | **0.675** |
| Edge wght700 (same method) | 14.19% | 21.41% | 3.345 | 0.608 |
| paragraph BEFORE | 10.06% | 29.99% | 3.080 | 0.707 |
| paragraph AFTER | **17.74%** | **30.93%** | **3.011** | **0.697** |
| Edge wght700 | 26.36% | 27.91% | 3.094 | 0.629 |

Deployment proof (`zephyra-gallery/docs/text-verify/DEPLOYED_FONTFIX.md:60-79`) confirms
title **8.53%** / paragraph **17.74%** on the actual `target2` binary and gives the full
row: title `mass=0.1365 core=12.87% solid=8.07% gray=8.53% runMean=2.917 med=2.0
1px=27.96% >=3px=28.21% g95=0.675`; paragraph `mass=0.2983 core=29.72% solid=20.13%
gray=17.74% runMean=3.011 med=2.0 1px=30.93% >=3px=31.66% g95=0.697`; page title
`gray=4.11% runMean=4.070 g95=0.688`. **Authoritative paragraph g95 = 0.697** (17.74%
gray fringe, runMean 3.011, 1px 30.93%, 303x16 tight crop). Re-measured 2026-11-28 from
a fresh real-MCP `screenshot(repaint=true)` of the deployed
`zephyra-gallery\target2\debug\gallery.exe`, SHA-256
`DDABFD00B75EB3C2C4BD8C3F8FD3686F5059F68050BEFB7D9363A462EEC290B8`, via the std-only
`tmp\text-compare\parity_table.py`; duplicate runs agree to g95 delta 0.000. The
`FONT_SMOOTHING_FIX.md:42` value `0.385` is a stale/wrong measurement and is retired.
Earlier weight-only parity (`docs/TEXT_PARITY_R5.md:6-16`): runMean gap to Edge narrowed
−22.8% → −0.5%, but gray fringe remained below ClearType.

---

## 7. Missing / deliberately BOUNDARY

### 7.1 MISSING (no counterpart here)

- True hinting/auto-hinting, hint bytecode interpreter, `fpgm`/`cvt` use; the local
  MiSans font has **no `fpgm`, no `cvt `, 0/29601 glyphs with instructions**
  (`docs/TEXT_CLARITY_HARD_LIMIT.md:117-131`).
- Skia's `SkPackedGlyphID` 2-bit X/Y phase cache, `SkGlyphPositionRoundingSpec`,
  display-size rasterization, `SkStrikeSpec`/`SkStrikeCache` descriptor,
  `SkGlyphRunPainter` blob path (hairline/perspective/path fallback):
  `docs/SKIA_FINDINGS.md:35-76, 127-141, 264-274`; corresponding implementation notes
  `src/text/ab_glyph_source.rs:20-44`.
- Skia LCD size cap, mask-format descriptor flags (`Edging`, BGR/vertical,
  `kGenA8FromLCD_Flag`, `kForceAutohinting_Flag`, baseline snap):
  `docs/SKIA_FINDINGS.md:77-112`. **No longer entirely absent**: the CPU
  scaler-equivalent is `src/text/hinting.rs::mask_options_for_size` (`:619-658`),
  with `too_big_for_lcd` at `:591-599` and geometry flags at `:646-651`, called from
  `src/text/stack.rs:576`. Residual: no single packed strike-descriptor key, and the
  production atlas is not phase-keyed (§7.2.3).
- Per-glyph mask-filter regeneration (`docs/SKIA_FINDINGS.md:167-170`).
- Glyph-outline rasterization for `text-stroke`
  (`E:\zephyra-workspace\ZephyraCore\docs\ZSTYLE_CSS_COVERAGE.md:142, 248`).
- True dual-source / per-channel dst-coefficient LCD blending (`src/text/mod.rs:53-56`).
- SkSL / `SkRuntimeEffect`, GPU raster pipeline, image-filter graph, `saveLayer` stack,
  `SkPicture`/BBH: `docs/SKIA_FINDINGS.md:503-527` (items 4–7).
- FreeType backend, gradient shader sources, path-effect implementations, Graphite,
  image-filter sources are absent from the reference checkout itself
  (`docs/SKIA_FINDINGS.md:15-29, 525-527`) — no claim about their internals is made.

### 7.2 BOUNDARY — do not cross without changing the gate

1. **Dependency policy**: exactly six pure-Rust deps (`Cargo.toml:13-26`) and the gate
   text `:16-18`; `#![forbid(unsafe_code)]` and `deny(rustdoc::broken_intra_doc_links)`
   (`src/lib.rs:1-2`). No FreeType, skrifa, fontdue, fontdb, or any new crate
   (`docs/TEXT_CLARITY_HARD_LIMIT.md:17-58`; `docs/SKIA_FINDINGS.md:497-505`).
2. **Host ownership**: font discovery/FontMgr stays in the host
   (`SKIA_PARITY_CHECKLIST.md:12-14`; `src/text/fontset.rs:18-23`). `GlyphSource` is the
   only host seam (`src/text/mod.rs:135-243`).
3. **Atlas architecture**: phase-keyed or display-size masks would cut capacity from
   ~196 to ~12 CJK glyphs, force per-frame eviction/full texture reupload, and break
   pinned one-bitmap-many-sizes tests (`tests/unit/render/text_tests.rs:211-234`,
   `tests/unit/migrated_text_roundtrip.rs:51-108, 223-251`);
   `docs/TEXT_CLARITY_HARD_LIMIT.md:80-115, 169-181`.
4. **Vertex/shader ABI**: 56-byte `Vertex` (`src/render/quad.rs:49-114`) and mode codes
   0..5 (`src/paint.rs:427-444`, `src/render/quad.rs:418-449`) are shared with all GPU
   backends; growing the vertex needs every shader recompiled.
5. **Out of this crate's ownership**: icon/`Command::Path` edges rely on MSAA and the
   fix belongs in ZephyraCore paint / d3d12 backend
   (`FONT_SMOOTHING_FIX.md:48-55`).

### 7.3 Already ported "quick wins" from the Skia study (do not re-implement)

- AA-aware SDF zero crossing: `src/text/sdf.rs:124-153` (study item 1).
- CSS overlapping-radius scaling `SkRRect::scaleRadii`: `src/core.rs:81-87`, used at
  `src/render/quad.rs:1583`; `docs/TEXT_PARITY_R5.md:60-61`.
- `SkBlendMode_ShouldPreScaleCoverage`: `src/filter.rs:802`
  (`docs/TEXT_PARITY_R5.md:62-64`).
- `g_dst` freshness / `range_has_lcd_text`: `src/paint.rs:635-650`
  (study item 4, `docs/SKIA_FINDINGS.md:260-262`).
- Horizontal supersampling **inside the coverage generator** (study item 2,
  `docs/SKIA_FINDINGS.md:248-254`) is **still open**: current `coverage_for` and
  `rasterize` use a single `ab_glyph` draw per pixel
  (`src/text/ab_glyph_source.rs:231-257, 824-832`).

### 7.4 Permanent residuals — keep in the docs, do not "fix" silently

1. **Dual-source / per-channel dst coefficients.** We multiply per-channel coverage
   into the *source* RGB and pick one min/max alpha; there is no hardware
   dual-source blend with per-channel destination factors
   (`SKIA_PARITY_CHECKLIST.md:86-93`, `docs/SKIA_TEXT_1TO1_SPEC.md` O15/O40).
   Changing blend state / SM level is out of the six-dependency, zero-backend-change
   gate.
2. **Mask filters.** `SkScalerContext.cpp:710-875` regenerates masks unfiltered then
   filtered with a cache-consistency guard. We have no `SkMaskFilter`; the
   `ignorePreBlend()` half is now honoured by `src/paint.rs::normalize_filtered_glyphs`
   (`:782-805`, invoked from `DisplayList::push` `:628`) which forces filtered text to
   grayscale/A8 and clears fake bold. The filtered/unfiltered regeneration guard is
   still absent.
3. **48 px LCD cap + pixel geometry / `Edging`.** Now modelled on the CPU scaler side
   (`hinting.rs::mask_options_for_size`, §7.1) but not exposed as a packed strike
   descriptor and not wired into a phase-keyed atlas (§7.2.3).
4. **`g_dst` freshness.** The min/max rule and mode-7 integer blit depend on a real
   target copy; a structural merged-`DrawRun` root cause is recorded in the
   2026-11-28 audit superseder (`docs/SKIA_TEXT_AUDIT_2026-11-28.md`).

---

## 8. Integration constraints for implementation agents

**Crate / Rust gates**

1. Zero new dependencies, no system libraries: `Cargo.toml:13-26`, `src/lib.rs:13-15`,
   `SKIA_PARITY_CHECKLIST.md:11-16`, `docs/TEXT_CLARITY_HARD_LIMIT.md:25-58`.
2. `#![forbid(unsafe_code)]` (`src/lib.rs:1`) — no FFI, no raw-pointer shortcuts;
   the two-pass borrow split in `glyph_quads` is the established pattern
   (`src/text/stack.rs:675-712`).
3. Strict lints: `deny(rustdoc::broken_intra_doc_links)` (`src/lib.rs:2`); required
   gates in practice are `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps`
   (`FONT_SMOOTHING_FIX.md:25-29`, `docs/TEXT_PARITY_R5.md:78-81`).
4. All text files LF (`SKIA_PARITY_CHECKLIST.md:15`). No git init/commit, no mutation
   testing for this task (`MUTATION_STATUS.md:1-4` documents mutation testing as
   DEFERRED).

**Shader / DXBC gates — the expensive constraint**

5. Shader source of truth is this crate: `src/shaders.rs:11-40` (HLSL entry + ordered
   WGSL parts) and `:43-241` (25 RGBA entries: 1 VS + 24 PS; 15 NV12 PS entries).
   There are **40 DXBC files** on disk in `shaders/dxbc/`.
6. Any change to `shaders/hlsl/shade.hlsli` or `shaders/wgsl/10_shade.wgsl.part`
   propagates to **all** PS variants (they all include `ShadeSource`), so **all DXBC
   must be rebuilt from both** `zephyra.hlsl` and `zephyra_nv12.hlsl`, not just
   `PSMain`. Byte-exact fxc gate: `tests/unit/shader_sync_tests.rs:64-117` (25 entries)
   and `:98-117` (15 NV12 entries); string gates `:119-199`. WGSL order is fixed
   (`src/shaders.rs:13-27`) and host build scripts compile the concatenated source.
7. Historical "39/40 byte-matched" in the brief predates the current 40-file set;
   current deployed verification expects **40/40** patched shaders
   (`zephyra-gallery/docs/text-verify/DEPLOYED_FONTFIX.md:21-33, 103-104`): local
   `PSMain` md5 `0d311daf355c365e2298f9c09b5cbc9d` (41,432 B), git PSMain
   `567b6a7c7e4cc8e2637357a637aced97` (39,844 B). Treat any divergence as a broken
   deployment, not as an acceptable delta.
8. Gallery deployment must go through the explicit Cargo patch, because Cargo finds
   `.cargo/config.toml` from cwd, not `--manifest-path`:
   `zephyra-gallery/.cargo/config.toml:1-12`. Mandatory build shape
   (`DEPLOYED_FONTFIX.md:83-104`):
   `cd E:\zephyra-workspace\zephyra-gallery; cargo --config E:/zephyra-workspace/zephyra-gallery/.cargo/config.toml build --locked --manifest-path E:/zephyra-workspace/zephyra-gallery/Cargo.toml -p zephyra-gallery --bin gallery`,
   or `scripts/build-fontfix-gallery.ps1 -TargetDir .../target2`. Re-gate the built
   binary with `python scripts/verify_dxbc.py <exe>` (expect 40/40, local PSMain True).
   A plain parent-directory build silently resolves the old git vector → unsmoothed
   binary (title gray 4.16% instead of 8.53%).
9. Do not change the pinned text-shader constants or the 4x/LCD formulas without a new
   real-screenshot A/B using the same crop/metric scripts; `tests/unit/shader_sync_tests.rs:119-168`
   will fail otherwise.

**Engine / cache contracts**

10. `ShapedText::px_size` must be the layout display size; never infer it
    (`src/text/mod.rs:532-551`, `src/text/stack.rs:722-728, 629-635`; regression
    `tests/unit/text/stack_tests.rs:448-476`).
11. `GlyphAtlas` uv stays in normalized `[0,1]` with `UV_EPS = 1e-4`
    (`src/text/stack.rs:818-833`; host side `zephyra-core/src/paint.rs:997-1004`);
    cache validity is `revision`, not glyph count (`src/text/atlas.rs:810-820`).
12. Preserve the `render_stable` repass contract: eviction inside `glyph_quads` changes
    revision, so ZephyraCore re-renders until stable and the shape cache lives across
    those repasses (`zephyra-core/src/paint.rs:180-205, 232-259, 907-996`;
    `paint/shape_cache.rs:1-22`). Cache key is layout-input fingerprint + revision;
    never reuse `measure_cache`'s stale `shaped` on a text-content change.
13. LCD text requires `g_dst` to be a real, fresh target copy for the min/max alpha
    rule (`src/paint.rs:635-650`; gate `tests/unit/lcd_range_tests.rs:1-96`).
14. Keep `AA_BAND = 0.75` in lockstep with the shader `float px = 0.75`
    (`src/render/quad.rs:116-128`; `shade.hlsli:161-163, 385-388`;
    `10_shade.wgsl.part:197-200`).
15. Any new glyph-mask mode must be added in **four** places simultaneously:
    `GlyphMask` + `mode_code` (`src/paint.rs:403-461`), `Vertex::from_glyph_*`
    (`src/render/quad.rs:418-492`), HLSL glyph branch (`shade.hlsli:247-339`),
    WGSL glyph branch (`10_shade.wgsl.part:98-166`) and the CPU reference
    (`cpu_raster.rs:294-337`), plus `PS_VARIANTS` rebuild. Modes 0..5 are taken.

---

## 9. Test anchors (regression surface for the port)

- Atlas contract / packing / eviction: `tests/unit/text/atlas_contract_tests.rs:142-299`,
  `tests/unit/text/atlas_tests.rs:48-1234`.
- Rasterization ↔ uv ↔ vertex roundtrip:
  `tests/unit/migrated_text_roundtrip.rs:51-108, 182-251, 254`;
  `tests/unit/migrated_glyph_atlas_bmp.rs:18`; `tests/unit/render/text_tests.rs:34-...`
  (px_scale, cap height, y-down offset, one SDF bitmap for every display size at :211-234).
- SDF/MSDF: `src/text/sdf.rs:163-219` (tiers, encode/decode, AA zero crossing),
  `src/text/msdf.rs:403-517` (corner sharpness, real-font alignment, error correction).
- Shaping/features/metrics/variation/hyphenation/path/shadow/ellipsis/decoration:
  `tests/unit/text/{features_tests,metrics_tests,variation_tests,hyphenation_tests,
  path_tests,shadow_tests,ellipsis_tests,decoration_tests,fontset_stack_tests,
  synthetic_bold_tests,bitmap_tests,color_tests,stack_tests}.rs` (test names/line map
  in each file head).
- Shader/DXBC/text-constant gates: `tests/unit/shader_sync_tests.rs:64-199`.
- LCD precondition: `tests/unit/lcd_range_tests.rs:1-96`.
- Host landed cache: `zephyra-core/src/paint/shape_cache.rs:104-162`,
  `zephyra-core/src/paint/startup.rs:124-160`.

**Bottom line:** the shader-side half of Skia's mask gamma / 12-tap LCD / min-max alpha
stack is faithfully present and pinned; the atlas-side AA zero-crossing and several
SkParagraph-style features are present as simplified ports; hinting, phase-keyed masks,
native rasterizer integration, LCD descriptor flags, true per-channel dst blending and
mask filters are absent or explicitly out of bounds. The dominant remaining cost is
first-time MSDF generation (`src/text/msdf.rs:341-395`), which is amortized by the
existing atlas cache and ZephyraCore's landed paint shape cache.
