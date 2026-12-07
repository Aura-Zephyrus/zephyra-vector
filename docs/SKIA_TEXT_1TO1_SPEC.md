# Skia text rendering — exhaustive 1:1 algorithm inventory and port specification

**Status: read-only study. The only artifact written by this session is this document.**
No source, shader, DXBC, test, manifest, `.zypui`, `.zstyle`, or git mutation was performed.

## 0. Source map and honesty about the checkout

| Path | What it actually is | Consequence |
|---|---|---|
| `E:\example\chromium\skia` | Chromium's **Skia glue** only: `config/`, `ext/` (222 files incl. test fonts and vectorcanvastest PNGs), `public/mojom/`, `tools/`. **No `src/core`.** | Cannot be used for algorithm evidence. Its `features.gni:21-30` only says `skia_support_gpu = use_blink`, `skia_use_gl = true`, `skia_support_pdf = use_blink && (enable_printing \|\| enable_printing_tests)`. |
| `E:\example\chromium\third_party\skia` | Empty directory (`core/`, `gpu/` with 0 files). | No evidence. |
| `E:\example\skia` | The real **sparse** Skia checkout: `src/core` (445 files), `src/gpu` (301 files, Ganesh text subset), `include/core` (public headers), `modules/skparagraph` (42 files). | **All Skia `file:line` evidence below comes from here.** |
| Absent from the sparse checkout | `src/text/**` (SkShaper, GlyphRun, StrikeForGPU, SubRunContainer, StrikeCache for GPU), `src/sksl/**`, `src/ports/SkScalerContext_FreeType.cpp` and every other platform scaler, `src/ports/fontations/**`, `src/effects/**`, `src/gpu/graphite/**`, private `include/private/**`, `docs/**`. | **Not an exclusion.** For each absent internal we re-derive Skia's *observable output* from the code that is present and implement it in pure Rust (§3, WP6–WP11). Files referenced by present code but absent are noted where they matter (e.g. `src/text/StrikeForGPU.h` included at `src/core/SkGlyph.cpp:26`). |

Build switches that gate text behaviour, verified at `E:\example\skia\BUILD.gn:91-104`:

- `SK_GAMMA_APPLY_TO_A8` is **always** defined for Skia internal API (`:95`).
- `skia_use_fixed_gamma_text` → `SK_GAMMA_EXPONENT=1.4`, `SK_GAMMA_CONTRAST=0.0` (`:96-100`).
- `skia_use_lcd_text_3x_filter` → `SK_USE_LCD_TEXT_3X_FILTER` (`:102-103`). No declaring `.gni` is present in either checkout, so the Chromium value cannot be read here; **we implement both 4×/12-tap and 3×/5-tap paths** and select by the same feature name (`src/text/skia/lcd.rs`, WP2), so the effect is reproduced whichever branch Chromium took.
- Defaults in `E:\example\skia\include\core\SkTypes.h:84-94`: `SK_GAMMA_EXPONENT = 0.0f` (sRGB), `SK_GAMMA_CONTRAST = 0.5f`; the comment at `:89-92` explains that lower values wash out small text and higher values increase LCD fringing.
- Gamma/contrast ranges are pinned in `E:\example\skia\include\core\SkSurfaceProps.h:81-84`: contrast `[0,1]`, gamma `[0,4)`.

Our side: `zephyra-vector/Cargo.toml:13-18,28-29` permits **only** `ab_glyph`, `rustybuzz`, `unicode-*`, `bytemuck`, with `unsafe_code = "forbid"`. Prior ported work is recorded in `zephyra-vector/FONT_SMOOTHING_FIX.md:1-55` (the contrast×linDst fix came directly from `SkMaskGamma.cpp:74,92`), `docs/SKIA_FINDINGS.md`, `docs/TEXT_CLARITY_HARD_LIMIT.md`, `docs/TEXT_PARITY_R5.md`.

**Interpretation of "1:1" (final): *效果一模一样* — the pixels, coverage bytes, advances, bounding boxes and cache decisions must match Skia.** Algorithm-level fidelity means exact constants, formulas, iteration order, rounding, clamping and state transitions. Where Skia's source is absent or its backend is native/GPU, we do **not** delegate and do **not** waive the requirement: we self-implement the observable behaviour in pure Rust (§3, WP6–WP11) and prove it with fixed vectors (§5.1) plus real-MCP A/B pixel-level captures (§5.2). The only honest qualification is the *test corpus*: a claim is made only for the fonts/flags in the corpus listed in §3.0; for any other font the requirement is the same algorithm applied to that font's own tables, verified by the same vectors.

---

## 1. OPTIMIZATION / FUNCTION TABLE

Status legend: **covered** = equivalent algorithm already in `zephyra-vector`; **partial** = same idea, different constants/architecture, to be closed by the named WP; **missing** = portable, scheduled in a WP; **boundary** = Skia's implementation lives in an absent/native/GPU backend, therefore **self-implementation required** in WP6–WP11 (never "out of scope"). Every status has a WP, a pseudocode section (§2) and a vector (§5.1). §1.6 is the explicit completeness check — no listed feature is silently dropped.

### 1.1 Glyph identity, phase, and cache-key decisions

| # | Skia mechanism | Source (`E:\example\skia\...`) | What it does / why it is an optimization | zephyra-vector status |
|---|---|---|---|---|
| O01 | `SkPackedGlyphID`: 16-bit glyph ID + 2 bits X phase + 2 bits Y phase in one `u32` | `src/core/SkGlyph.h:44-73` (`kGlyphIDLen=16`, `kSubPixelPosLen=2`, `kSubPixelX=0`, `kGlyphID=2`, `kSubPixelY=18`, `kEndData=20`) | One integer is the hash-table key and the cache tag; no separate phase object. | **self-implement (WP9)** — phase effect synthesized from one SDF tier (P23, V14–V16/V43); current key `(font_id,glyph_id,px_size)` at `src/text/atlas.rs:93-118`; the historical non-adoption note is `src/text/ab_glyph_source.rs:20-44`. |
| O02 | `kSubpixelRound = 1/(1<<(2+1)) = 1/8` | `src/core/SkGlyph.h:69-70` | Rounding constant for device→phase conversion; finer than 1/2 so stems land consistently. | **partial** — our `msdf_coverage_4x` offsets are 0.25 texel steps in shader (`shaders/hlsl/shade.hlsli:80-90`), no 1/8 phase cache. |
| O03 | `PackIDSkPoint`: `(frac(p)+1)*magic` then truncate and mask | `src/core/SkGlyph.h:148-193` (`x=(x-floor(x))+1`; `int(x*magic)&mask`, magic `1<<(2+bit)`) | The `+1` makes truncation equal floor for `[-1,1)` and the field mask removes it; avoids a floor instruction in the hot loop. | **missing** (portable, see P05). |
| O04 | `FixedToSub` / `subToFixed` 16.16 ↔ 2-bit phase | `src/core/SkGlyph.h:64-66,195-210` (`>>14 & 3`, `<<14`) | Fixed-point path avoids float in the scaler. | **self-implement (WP9)** — P05/P23 reproduce the same phase quantization in f32 with exact bit masks; V14,V43. |
| O05 | `SkGlyphPositionRoundingSpec`: per-axis `halfAxisSampleFreq` + ignore masks | `src/core/SkGlyph.cpp:693-731`; formula documented at `src/core/SkGlyph.h:224-241` | Applies 0.5 for snapped axes and 1/8 for subpixel axes; encoded as masks so the same code handles kNone/kX/kY. | **partial** — shader uses `fwidth`-derived AA (`shade.hlsli:271-278`), no axis mask. |
| O06 | Descriptor→strike key includes relaxed device matrix | `src/core/SkScalerContext.cpp:1162-1170` (`sk_relax`: `round(x*1024)/1024`), `:1225-1239` | Quantizes the matrix to 1/1024 so tiny transform changes share strikes (fewer scaler rebuilds). | **missing** (portable, P21) — our atlas key has no matrix. |
| O07 | Glyph digest with per-action 2-bit state and 50%/16.7% hash load factors | `src/core/SkGlyph.h:326-407` (`actionFor`, `ShouldGrow 2*count>=capacity`, `ShouldShrink 6*count<=capacity`), `src/core/SkGlyph.cpp:612-687` | Lazily decides accept/reject/drop per rendering route; amortized hash growth reduces probes (comment cites Speedometer3 Editor-TipTap). | **partial** — our atlas has no per-action state; LRU at `src/text/atlas.rs:184-243`. |
| O08 | Atlas-size gate: max dimension 256 (direct), 254 (interpolated) | `src/core/SkGlyph.h:331-360,366`, `src/core/SkGlyph.cpp:689-691` | Refuses oversized glyphs early rather than thrashing the atlas. | **partial** — `src/text/sdf.rs:27` tiers and `src/text/atlas.rs:80-85` budget; no 254 interpolated gate. |
| O09 | Strike cache LRU with "no small purges" and pinned-strike protection | `src/core/SkStrikeCache.h:29-37,41-117`; `src/core/SkStrikeCache.cpp:40-48,99-123,206-265,267-309` | MRU head cache, purge from tail; byte debt and count debt are both rounded up to 25% of the cache to avoid repeated tiny purges. | **partial** — destructive full-repack LRU at `src/text/atlas.rs:184-264`; no debt amortization. |
| O10 | Per-strike lock + arena + memory-use accounting | `src/core/SkStrike.h:180-212`, `src/core/SkStrike.cpp:79-88,339-397,463-473` | One mutex per strike, allocation from `SkArenaAlloc`, memory charged under the cache lock only on unlock. | **self-implement (WP4)** — per-strike arena/accounting equivalent in pure Rust; V19,V20. |

### 1.2 Mask-format selection and glyph generation

| # | Skia mechanism | Source | What it does / why it is an optimization | zephyra-vector status |
|---|---|---|---|---|
| O11 | `compute_mask_format`: alias→BW, anti-alias→A8, subpixel→LCD16 | `src/core/SkScalerContext.cpp:1172-1183` | One switch decides byte cost vs. sharpness. | **partial** — `GlyphMask` enum at `src/paint.rs:395-425` (coverage/SDF/MSDF/LCD/COLOR), but no BW path. |
| O12 | LCD size cap `SK_MAX_SIZE_FOR_LCDTEXT = 48`; area = `|post2x2|·size²` | `src/core/SkScalerContext.cpp:1185-1202` | "Beyond this size LCD doesn't appreciably improve quality, but always costs more RAM and draws slower." | **missing** (portable, P06). |
| O13 | Pixel geometry → RGB/BGR, horizontal/vertical flags; unknown → A8 with `kGenA8FromLCD_Flag` | `src/core/SkScalerContext.cpp:1266-1298` | Enables one LCD mask format for four panel layouts. | **partial** — `LcdOrder` exists (`src/text/mod.rs:75`, `src/paint.rs:418-425`), vertical/BGR handled in shader (`shade.hlsli:289-318`), no descriptor. |
| O14 | Descriptor flags: subpixel, autohint, 2-bit hinting, LCD V/BGR, A8-from-LCD, linear metrics, baseline snap, foreground color | `src/core/SkScalerContext.h:259-292` | All scaler choices in one dense key. | **self-implement (WP4/WP8)** — descriptor tuple + hint-equivalent metrics (P06/P21); V17,V38,V39. |
| O15 | `ignorePreBlend()` when a mask filter is present | `src/core/SkScalerContext.cpp:69-75` | Blur + contrast correction interact badly; disabling pre-blend avoids visible discontinuities. | **self-implement (WP11)** — P08 state guard + P14 triple-box blur replace the missing `SkMaskFilter`; V27,V42. |
| O16 | A8 luminance canonicalization + BT.709 fixed-point luminance `(r*54+g*183+b*19)>>8` | `src/core/SkScalerContext.cpp:77-87`; `src/core/SkColorData.h:107-129` | Reduces LUT count before cache lookup; one shift instead of float dot. | **covered in shader, missing on CPU** — `shade.hlsli:263` uses float `(0.2126,0.7152,0.0722)`; P01 ports the integer form. |
| O17 | `SkTMaskGamma<3,3,3>` precision choice | `src/core/SkScalerContext.h:47-52` | 2 bits lost fidelity; 3 bits fixed crbug #303942; alternative made Chrome UI "too green". | **partial** — shader is continuous per-pixel, not a 3-bit LUT (`shade.hlsli:22-68`). |
| O18 | Contrast taper `adjustedContrast = contrast * linDst` | `src/core/SkMaskGamma.cpp:88-92` | Prevents white-on-dark from being over-hardened; source of our 2026-11 fix. | **covered** — `shaders/hlsl/shade.hlsli:30-52`, `shaders/wgsl/10_shade.wgsl.part:13-23`, gate at `tests/unit/shader_sync_tests.rs:145-156`. |
| O19 | Correcting LUT solves for alpha that makes a linear blend match perceptual target; `(out-dst)/(src-dst)` | `src/core/SkMaskGamma.cpp:78-127` (formula `:117-125`) | Pre-corrects coverage once in the glyph mask so the blitter can stay cheap/linear. | **partial** — shader equivalent `gamma_correct_coverage` at `shade.hlsli:54-68`; CPU LUT missing (P01). |
| O20 | Discontinuity guard `|src-dst| < 1/256` → identity contrast table | `src/core/SkMaskGamma.cpp:91-103` | Removes instability when src≈dst. | **partial** — shader guard is `abs(denom)<0.05` at `shade.hlsli:60-63`, a different threshold. P01 must preserve Skia's 1/256 on CPU. |
| O21 | Three globally cached gamma objects: linear / default / last | `src/core/SkScalerContext.cpp:118-162` (`CachedMaskGamma`) | Avoids regenerating `8×256` byte tables per glyph. | **missing** (portable, P01). |
| O22 | 4× horizontal supersampled A8 intermediate for LCD/A8-from-LCD | `src/core/SkScalerContext.cpp:594-705`, `:621-640` (`samplesPerPixel = 4`), vertical LCD swaps x/y at `:627-639` | Real coverage is an average of 4 sub-samples, not a center sample. | **covered as shader approximation** — `msdf_coverage_4x` (`shade.hlsli:76-90`); CPU 4× raster missing (P02). |
| O23 | 12-tap per-subpixel FIR (Gaussian, 5 samples = 3σ), sums 272/256 | `src/core/SkScalerContext.cpp:352-381` coefficients, `:399-445` sliding loop | R centered at 1/6 px, G at 1/2, B at 5/6; sum>256 simulates ink spread; "almost no fringing", slightly blurry but sharper than gray on small stems. | **covered** — `shade.hlsli:70-74,289-305`, `shade.hlsli:293-305` includes BGR reversal; WGSL `10_shade.wgsl.part:56-61,133-150`. |
| O24 | Optional 3× FreeType 5-tap filter `[0x08,0x4D,0x56,0x4D,0x08]` | `src/core/SkScalerContext.cpp:449-531` (behind `SK_USE_LCD_TEXT_3X_FILTER`) | Cheaper LCD reconstruction when the font backend supplies 3 samples/px. | **self-implement both branches (WP2)** — P07 implements 5-tap and 12-tap, selected by the same flag; V10–V12. |
| O25 | A8-from-LCD takes `(r+g+b)/3` then applies the G LUT | `src/core/SkScalerContext.cpp:430-435` | One code path yields gray text from an LCD source (GDI/CoreGraphics). | **partial** — shader LCD path keeps per-channel coverage; gray fallback is separate mode 2. |
| O26 | BW packing `alpha>>7`, MSB-first byte | `src/core/SkScalerContext.cpp:534-578` | 8 coverages per byte; cheap aliased text. | **scheduled (WP2)** — P07 BW pack; V13 byte-exact. |
| O27 | Path-derived metrics: LCD/hairline bounds outset by 1 px on the active axis; `roundOut` then saturate to int16/u16 | `src/core/SkScalerContext.cpp:225-254,211-223` | Makes room for the FIR halo and prevents integer overflow at device edges. | **partial** — our MSDF padding is `SDF_PADDING=8` (`src/text/sdf.rs:40-41`); no per-format outset. |
| O28 | Path generation applies subpixel offset only when the flag is set, and marks path `modified` | `src/core/SkScalerContext.cpp:896-976` (`:915-923` offset, `:925-975` stroke/effects/inverse matrix) | Hint-like placement without re-hinting; reuses user-space path so stroke/effects match `drawPath`. | **self-implement (WP8)** — P21 hint-free outlines + P06 path fallback; V18,V39. |
| O29 | Fake bold converted to a stroke via interpolated scale | `src/core/SkScalerContext.cpp:1138-1160` (`useStrokeForFakeBold`) | Uses the stroker instead of a glyph-specific emboldener. | **partial** — our CJK outline expansion `src/text/synthetic_bold.rs` (called at `src/text/ab_glyph_source.rs:837-854`); different algorithm, R5 measured (`docs/TEXT_PARITY_R5.md:31-44`). |
| O30 | `setupForAsPaths`: drop embedded bitmaps/force-autohint, set subpixel, hinting none, LCD→AA, canonical text size | `src/core/SkFont.cpp:148-166`; called at `src/core/SkStrikeSpec.cpp:49-67` | Shares one path strike across display sizes; scale factor returned to caller. | **self-implement (WP8)** — canonical size 64 + returned scale (P21); current tier sharing at `src/text/sdf.rs:21-38`; V39. |
| O31 | `ShouldDrawAsPath`: hairline stroke, perspective, or scale² > 256² | `src/core/SkStrikeSpec.cpp:101-127` | Avoids unbounded memory for huge transforms. | **missing** (portable, P06). |
| O32 | Mask-filtered glyphs are regenerated unfiltered, filtered, then clipped/zeroed when bounds/formats diverge | `src/core/SkScalerContext.cpp:707-875` | Cache-consistency guard for non-deterministic loads. | **self-implement (WP11)** — P08 state guard byte-for-byte; V42. |

### 1.3 Rasterization, LCD blitting, and run painting

| # | Skia mechanism | Source | What it does / why it is an optimization | zephyra-vector status |
|---|---|---|---|---|
| O33 | Painter picks bitmap-device props only for N32 + SrcOver; else clones with `kUnknown_SkPixelGeometry` (A8) | `src/core/SkGlyphRunPainter.cpp:210-240` | Guarantees LCD is only attempted where the blitter supports it. | **covered** — `src/paint.rs:638-650` (`range_has_lcd_text`) + `docs/TEXT_PARITY_R5.md:65-66`; host must bind fresh `g_dst`. |
| O34 | Position rounding applied before packing: translate by `(0.5,0.5)` or `(1/8,1/8)` then floor | `src/core/SkGlyphRunPainter.cpp:120-163` (`:131-132`, `:142-150`) | One floor instead of round; phase and integer position derived from the same mapped point. | **missing** (portable, P05). |
| O35 | Accepted/rejected glyph buffers typed as `SkZip`, sized once with `maxGlyphRunSize` | `src/core/SkGlyphRunPainter.cpp:219-234` | No per-glyph allocation; one lock per run. | **partial** — `Vec<GlyphQuad>` per text command (`src/paint.rs:470-490`). |
| O36 | Path/drawable split, exact-CTM decision (shader/effect/stroke widths need exact CTM) | `src/core/SkGlyphRunPainter.cpp:250-321` (`:270-299`) | Avoids baking an approximate scale into glyphs that need exact transforms. | **self-implement (WP5/WP8)** — P06 exact-CTM decision; V18. |
| O37 | Transform-mask fallback: compute max edge scale, cap `maxScale*size ≤ 256`, cache at that scale, draw bitmap with `invMaxScale` | `src/core/SkGlyphRunPainter.cpp:337-417` (`:348-377`, `:403-416`) | Reuses a scaled glyph cache instead of drawing each glyph as a path when the matrix is not simple. | **partial** — SDF serves all scales (`src/text/sdf.rs:21-38`), no scaled-mask tier. |
| O38 | `check_glyph_position` rejects positions that would straddle device-space int limits (NaN-safe comparisons) | `src/core/SkDraw_text.cpp:42-51` | Prevents blitter overflow. | **scheduled (WP4)** — P05/P06 position guard; V16/V18. |
| O39 | Blit A8/LCD16 masks with clip fast path (`containsNoEmptyCheck`) and region iterator only for non-rect BW clips | `src/core/SkDraw_text.cpp:54-126` (`:68-94`, `:96-125`) | Avoids clipper allocation in the common case. | **self-implement (WP5)** — P04/P22 integer blit oracle, same clip fast path semantics; V08,V09. |
| O40 | LCD alpha from min/max coverages by src-vs-dst alpha (`(srcA-1)<dstA ? min : max`), opaque src → max | `src/core/SkBlitter_ARGB32.cpp:48-85` (`:76-84`), `:87-124` (`:115-116`), NEON at `:597-598` | skbug 40037823: stops color fringes on translucent backgrounds. | **covered** — `shade.hlsli:312-318`, WGSL `:146-149`. |
| O41 | 5-bit LCD unpack + `upscale_31_to_32(v)=v+(v>>4)` + `blend_32=dst+((src-dst)*scale>>5)` | `src/core/SkBlitter_ARGB32.cpp:36-45,54-84`; 565 layout at `src/core/SkColorData.h:24-38` | Integer-only per-channel blend; no float in the blitter. | **partial** — shader uses float masks (`shade.hlsli:296-305`); P04 provides CPU integer oracle. |
| O42 | `SkMask::AlphaIter<LCD16>` averages `(r+g+b)/3` | `src/core/SkMask.h:201-220`; BW/A8 iterators at `:137-184` | One iterator feeds SDF generation and mask filters from any format. | **partial** — our SDF alpha path is A8/MSDF only. |
| O43 | `SkTextBlob` run merging (same font/positioning) and deferred tight/conservative bounds | `src/core/SkTextBlob.cpp:279-403,428-488,617-641`; positioning modes at `:194-196` | Fewer runs → fewer strikes and draw calls; bounds cull whole blobs. | **partial** — our `Line`/`PlacedGlyph` are per-line vectors (`src/text/mod.rs:554-584`), no run merge. |
| O44 | `drawAtlas` folds per-glyph RSXform into the CTM, one raster-pipeline blitter for all sprites | `src/core/SkDraw_atlas.cpp:50-62,73-159` | No per-glyph state change. | **covered + self-implement (WP5/WP10)** — batched quads + P24 token semantics; V41. |
| O45 | `compute_scaler_context_flags`: linear color space disables fake gamma but keeps contrast boost | `src/core/SkGlyphRunPainter.cpp:47-56` | Avoids gamma hacks when the destination transfer function is already linear. | **missing** (portable, P01/P06). |

### 1.4 SDF generation and atlas

| # | Skia mechanism | Source | What it does / why it is an optimization | zephyra-vector status |
|---|---|---|---|---|
| O46 | SDF constants: magnitude 4, pad 4, inset 2, multiplier `4*255/128 = 7.96875`, threshold `128/255` | `src/core/SkDistanceFieldGen.h:14-30` | Asymmetric range keeps both signs equally spaced around 128. | **partial** — our spread is **8**, encode at `src/text/sdf.rs:11-12,43-52`; threshold 0.5 in shader. |
| O47 | `found_edge`: transition across 128 **or two non-zero neighbors both below 128**; 8-connected offsets | `src/core/SkDistanceFieldGen.cpp:36-83` | Uses antialiased coverage, not a binary threshold, to find the zero crossing. | **covered** — `src/text/sdf.rs:124-135,147-148` (added after R5, `docs/TEXT_PARITY_R5.md:56-59`). |
| O48 | `edge_distance` analytic subpixel distance from alpha and edge normal (3 branches, sqrt) | `src/core/SkDistanceFieldGen.cpp:125-166` | Recovers subtexel edge placement from coverage instead of snapping to texel centers. | **partial** — our AA texel override is `coverage/255-0.5` (axis-aligned approximation only). |
| O49 | Sobel-like gradient from alpha neighbors with `sqrt2` weights, normalized with `SetLengthFast` | `src/core/SkDistanceFieldGen.cpp:168-197` | Provides the edge normal for O48. | **missing** (portable, P03). |
| O50 | Danielsson 8SSEDT with squared distance + distance vector, four passes F1/F2/B1/B2 | `src/core/SkDistanceFieldGen.cpp:212-332,420-511` | O(n) propagation with vector reuse; edge pixels skipped (`:459-477`, `:488-506`). | **partial** — our Felzenszwalb–Huttenlocher 1D EDT at `src/text/sdf.rs:56-112` is O(n) but has no distance vector and no edge-skip. |
| O51 | `pack_distance_field_val`: `SkTPin(-dist, -M, M*127/128)`, `+M`, `round(dist/(2M)*256)` | `src/core/SkDistanceFieldGen.cpp:338-352` | Asymmetric pack avoids the 256→0 wrap at deep-inside. | **partial** — symmetric `0.5 + d/(2*spread)` at `src/text/sdf.rs:44-47`. |
| O52 | SDF from A8 / LCD16 / BW; LCD16 feeds through `AlphaIter` average | `src/core/SkDistanceFieldGen.cpp:548-607,610-640` | One generator consumes every mask format. | **partial** — A8/MSDF only. |
| O53 | Direct SDF from vector path (Ganesh) with cubic flattening tolerance and winding-based sign | `src/gpu/ganesh/GrDistanceFieldGenFromVector.cpp:637-718,734-860` | Skips the rasterize→EDT round trip for large glyphs. | **self-implement (WP3)** — P17 `glyf` flatten + P12 EDT; V25. |
| O54 | GPU atlas padding policy: 0 direct, 1 transformed, `SDFInset=2` for SDF (padding already in image) | `src/gpu/ganesh/text/GrAtlasManager.cpp:163-253` (`:189-214`) | Avoids double padding for SDF and allocates exactly `MaskFormatBytesPerPixel` rowbytes. | **partial** — fixed `SDF_PADDING` everywhere (`src/text/atlas.rs:87-91,311-322`). |
| O55 | BW expand to A8/A565, 565→ARGB swizzle with bit masks, then bulk plot upload | `src/gpu/ganesh/text/GrAtlasManager.cpp:56-76,78-161` | One atlas texture per mask format; upload normalized in a scratch buffer. | **self-implement (WP10)** — P13 normalization semantics on our RGBA8 atlas; V26,V41. |
| O56 | Atlas generation counter + bulk-use token: recompute UVs only when generation changes, then refresh all plots in one token update | `src/gpu/ganesh/text/GlyphData.cpp:188-260` (`:196-209`, `:238-258`) | Avoids per-glyph atlas probing on every draw. | **partial** — our `atlas.revision()` invalidates all quads on any eviction (`src/text/atlas.rs:810-818`), no per-plot generation. |
| O57 | `TextStrike::GetOrCreate` keyed by `PackedGPUGlyphID` (format/padding/SDF bits) | `src/gpu/ganesh/text/TextStrike.cpp:19-45`; `GlyphData.h:40-64` | Separates CPU glyph from GPU atlas entry; no re-upload of unchanged glyphs. | **self-implement (WP10)** — P24 keyed strike entries; V41. |
| O58 | Direct quad fill "99% case" and clipped variant adjusting UVs by the same integer delta as device bounds | `src/gpu/ganesh/text/GlyphData.cpp:59-124` (`:100-113`) | No vertex shader math in the common case; clip without resampling. | **covered in spirit** — vertex expansion at `src/render/quad.rs`, `src/text/stack.rs:713-930`. |

### 1.5 Text effects, shaping, and platform work

| # | Skia mechanism | Source | What it does / why it is an optimization | zephyra-vector status |
|---|---|---|---|---|
| O59 | Three-box Gaussian blur (`PlanGauss`) with window `floor(σ·3√(2π)/4)`, border `3((w−1)/2)` or `3(w/2)−1`, fixed-point weight `round(2³²/divisor)`, σ clamped to `[0,135]` | `src/core/SkMaskBlurFilter.cpp:27-89,114-134,244-260` | O(1) per pixel; used for mask-filtered text and shadows. | **partial** — our `TextShadow` widens the SDF transition (`src/text/mod.rs:380-389`), separable Gaussian in `shaders/hlsl/blur.hlsli`; not the same algorithm. |
| O60 | Nine-patch rounded-rect blur cache | `src/core/SkBlurMaskFilterImpl.cpp:281-357` (reported in `docs/SKIA_FINDINGS.md:340-344`) | Blurs only `ceil(r)+margin+1+margin+ceil(r)` patch and stretches the constant center. | **scheduled (WP11)** — P14 nine-patch cache; V27/V42. |
| O61 | BiDi regions + code-unit flags from `SkUnicode` | `modules/skparagraph/src/ParagraphImpl.cpp:275-307` (`:281-295`) | Bidi/linebreak/space analysis once per paragraph. | **covered via different dep** — `unicode-bidi`/`unicode-linebreak` at `src/text/shape.rs`, `src/text/ab_glyph_source.rs:891-919`. |
| O62 | HarfBuzz shaping with unresolved-block repair and font switching | `modules/skparagraph/src/OneLineShaper.cpp:17-54,84-147,147-230`; include at `:5` | Shape→resolve→fallback loop; preserves runs that fully resolve. | **partial but equivalent feature** — `rustybuzz` at `src/text/ab_glyph_source.rs:368-448`, cluster level `MonotoneGraphemes` at `:444`; Skia source itself absent → self-implemented in WP7 (P20); V36,V37. |
| O63 | Font fallback / emoji fallback through `SkFontMgr` | `src/core/SkFontMgr.cpp:108-185`; `modules/skparagraph/src/FontCollection.cpp:85-111,238-300,325-409,452-462` | Cached typeface/fallback lookup keyed by codepoint or emoji start. | **partial** — `FontSet` coverage-based fallback at `src/text/fontset.rs`; no `SkFontMgr`. |
| O64 | COLR/CBDT glyph colour + foreground-color flag | `src/core/SkTypeface.cpp:286`, `src/core/SkScalerContext.h:286,315-318`, `src/core/SkScalerContext.cpp:1315-1318` | Colour glyphs need the paint colour in the descriptor key. | **partial** — COLR v0/v1 + CBDT at `src/text/color.rs`, `src/text/color_raster.rs`, `src/text/png.rs`, mode 5 in `shade.hlsli:319-325`. |
| O65 | Variable fonts (`SkFontArguments` variation position, `onFilterRec`) | `include/core/SkFontArguments.h`, `src/core/SkScalerContext.cpp:66-67`; implementation backend absent | Axis values affect metrics/image; descriptor must include them. | **partial** — `TextStyle::variations` (`src/text/mod.rs:430-433`), `AbGlyphSource` + ttf-parser gvar (`src/text/ab_glyph_source.rs:128-129,836-862`); docs `docs/TEXT_PARITY_R5.md:115-118`. |
| O66 | SkSL text shaders / GPU raster pipeline | `E:\example\skia\BUILD.gn:577` references `src/sksl/sksl_gpu.sksl` (absent); `src/core/SkRasterPipeline*` present | Runtime-generated GPU code. | **self-implement (WP9)** — P22 CPU oracle + WP5 HLSL/WGSL parity (`src/shaders.rs:11-40`); V28,V40. |
| O67| `kSkShowTextBlitCoverage` debug switch | `src/core/SkScalerContext.cpp:56`, `:425-429`, `:517-521` | Debug aid, not a feature. | **no rendering effect to reproduce** — Skia's switch is hard-coded `false` (`src/core/SkScalerContext.cpp:56`); listed for completeness, not skipped. |

### 1.6 EXHAUSTIVENESS CHECK — every requested effect/optimization accounted for

"All" is enforced by this checklist. Each row names the Skia source that proves the effect exists, the inventory/O number, the pseudocode that reproduces it, the WP that delivers it, and the vector that proves it. An "absent source" row still has a measurable target — it is never silently omitted.

| Required item | Skia evidence (present or, if absent, the present code that proves the contract) | O / P | Delivery | Vector |
|---|---|---|---|---|
| Gray/alpha AA | `src/core/SkScalerContext.cpp:616` (`paint.setAntiAlias(format != BW)`), A8 mask `src/core/SkMask.h:27-34,171-184`, `src/core/SkMaskGamma.h:91-101` | O11/O22, P03/P07 | WP1/WP2 | V03,V04,V10,V13 |
| LCD/subpixel RGB+BGR + contrast enhancement | `src/core/SkScalerContext.cpp:1266-1298`, `:373-381`, `:415-424`; `src/core/SkBlitter_ARGB32.cpp:76-84` | O13/O23/O40, P03/P04/P07 | WP2/WP5 | V08,V10,V11 |
| Gamma correction (`SkMaskGamma`) | `src/core/SkMaskGamma.cpp:17-72,74-127`; `src/core/SkScalerContext.h:47-52` | O16–O21, P01/P02/P03 | WP1 | V01–V07 |
| 4× supersample coverage | `src/core/SkScalerContext.cpp:621-640` (`samplesPerPixel = 4`) | O22, P07 | WP2 | V10,V11 |
| 16× supersample / phase coverage | Skia achieves the equivalent with 2-bit X × 2-bit Y phase masks (`src/core/SkGlyph.h:44-73,140-193`), **not** a 16-sample raster; the observable target is phase-specific coverage | O01–O05, P05/P23 | WP9 (phase-equivalent coverage synthesis) | V14–V16,V43 |
| Hinting + hinting-free outlines | flags `src/core/SkScalerContext.h:261-292`; hinting removed for paths `src/core/SkFont.cpp:148-166`; canonical size 64 `src/core/SkFontPriv.h:37` | O14/O28/O30, P06/P21 | WP8 (hint-equivalent metrics) | V38,V39 |
| SDF/MSDF generation | `src/core/SkDistanceFieldGen.h:14-30`, `src/core/SkDistanceFieldGen.cpp:36-166,212-352`; MSDF is not in Skia core — our msdfgen-derived source is `docs/SKIA_FINDINGS.md:195-215` and `src/text/msdf.rs:1-24` | O46–O53, P11/P12 | WP3 | V22–V25 |
| Stroke/fill text | `src/core/SkScalerContext.cpp:615,642-654,948-975`; `src/core/SkFont.cpp:148-166` (forced fill) | O28/O29/O30, P06/P15 | WP3/WP5 | V18,V34 |
| Text shadows / filtered text | `src/core/SkMaskBlurFilter.cpp:27-89,244-260`; `src/core/SkBlurMaskFilterImpl.cpp:281-357`; `src/core/SkScalerContext.cpp:69-75,707-875` | O15/O59/O60, P08/P14 | WP11 | V27,V42 |
| Fake bold / emboldening | `src/core/SkScalerContext.cpp:1138-1160`; `src/core/SkFont.cpp:116` | O29, P15 | WP3/WP5 | V34 |
| Kerning | Skia core `SkFont::measureText/getWidthsBounds` uses raw `advanceX` (`src/core/SkFont.cpp:187-231,245-266`); kerning comes from shaping (GPOS/`kern`) through `modules/skparagraph/src/OneLineShaper.cpp:207-214`; table parsing via absent `src/text/SkShaper*` | O62, P19 | WP7 | V36,V37 |
| Ligatures / complex-script shaping | `modules/skparagraph/src/OneLineShaper.cpp:17-54,147-230`; `src/text/ab_glyph_source.rs:368-448` (rustybuzz equivalent) | O62, P20 | WP7 | V36 |
| BiDi | `modules/skparagraph/src/ParagraphImpl.cpp:275-307` (`getBidiRegions`), `src/text/shape.rs::bidi_runs` | O61, P20 | WP7 | V37 |
| Fallback fonts | `modules/skparagraph/src/FontCollection.cpp:325-409,452-462`; `src/core/SkFontMgr.cpp:108-185`; `src/text/fontset.rs` | O63, P20 | WP7 | V37 |
| Emoji / color glyphs | `src/core/SkTypeface.cpp:286`, `src/core/SkScalerContext.h:286,315-318`, `src/core/SkScalerContext.cpp:1315-1318`; our `src/text/color*.rs`, `png.rs` | O64, P17/P20 | WP6/WP7 | V35 |
| Variable fonts | `include/core/SkFontArguments.h`, `src/core/SkScalerContext.cpp:66-67`; `src/core/SkFontPriv.h:39-52` | O65, P17/P21 | WP6/WP8 | V38 |
| Glyph runs / atlas / LRU / strike cache | `src/core/SkStrikeCache.cpp:99-123,206-309`, `src/core/SkStrike.cpp:348-397`, `src/gpu/ganesh/text/GlyphData.cpp:188-260`, `src/core/SkTextBlob.cpp:279-488` | O07–O10/O43/O56/O57, P09/P10/P13/P24 | WP4/WP10 | V19–V21,V26,V41 |
| Glyph batching | `src/core/SkGlyphRunPainter.cpp:219-235` (pre-sized SkZip buffers, one strike lock per run), `src/core/SkDraw_text.cpp:54-126` (one blitter for all masks) | O35/O39, P10 | WP4/WP5 | V21 |
| Shader-based text blits | `src/core/SkRasterPipeline*` + `src/gpu/ganesh/text/GlyphData.cpp:59-165`; our `shaders/hlsl/shade.hlsli:247-338` | O40/O41/O58, P04/P16/P22 | WP5/WP9 | V08,V09,V28,V40 |
| Filter / drawLooper text effects | `src/core/SkScalerContext.cpp:69-75,707-875`, `src/core/SkMaskFilterBase.*`, `src/core/SkMaskBlurFilter.cpp`; our paint-level filters `src/paint.rs` | O15/O32/O59/O60, P08/P14 | WP11 | V27,V42 |
| Every text flag / benchmark | `src/core/SkScalerContext.h:261-292` (all 11 flags), `E:\example\skia\BUILD.gn:91-104` (3 text defines), `E:\example\chromium\skia\features.gni:21-30`, `src/core/SkDescriptor.cpp`, `src/core/SkTextBlob.cpp:194-196` (4 positioning modes) | O06/O11–O14/O24/O43, P06/P13 | WP4/WP2 | V17,V18,V26,V28 |

No row above is marked "optional" or "approximate". Where Skia has a build-time branch we implement **both** branches (O24); where Skia's source is absent we implement its observable contract (V36–V39). Benchmarks are not code paths but are enumerated with their flag source so nothing is omitted.

**Benchmark evidence (explicit zero-finding):** recursive enumeration of both checkouts for files whose names match `bench` together with `text|glyph|font` returns **0 files** in `E:\example\skia` and `E:\example\chromium\skia` (the only bench file in the Chromium glue checkout is `ext/image_operations_bench.cc`, an image benchmark). The performance rationale that *is* present in text sources is captured verbatim: the Speedometer3 Editor-TipTap probing note at `src/core/SkGlyph.h:375-378` (O07/WP4) and the LCD 48 px RAM/speed cap at `src/core/SkScalerContext.cpp:1185-1186` (O12/WP2). No text benchmark is silently dropped; none exists in these checkouts to copy.

---

## 2. 1:1 ALGORITHM PSEUDOCODE

Notation: `Skia` source is authoritative. "round" means `sk_float_round2int` / `SkScalarRoundToInt` = `floor(x+0.5)` for non-negative values (the private header defining it is absent from this sparse checkout; this is the documented Skia behaviour). Integers are unsigned unless stated.

### P01 — Canonical color, luminance quantization, gamma table selection
Source: `src/core/SkColorData.h:107-129`, `src/core/SkScalerContext.cpp:77-87,1133-1136`, `src/core/SkMaskGamma.h:58-84,128-134`, `src/core/SkScalerContext.h:89-121`.

```
INPUT  SkColor c (AARRGGBB), N ∈ {1,3} bits per channel, contrast ∈ [0,1], gamma ∈ [0,4)
OUTPUT canonical_color, lum8, table_index

canonical(c):
  for ch in (R,G,B):
    v = (c >> shift[ch]) & 0xFF
    q = v >> (8 - N)                      // truncate to N bits
    out[ch] = sk_t_scale255<N>(q)
  return RGB(out)                         // alpha forced to 0xFF by caller

sk_t_scale255<N>(base):
  base <<= (8 - N)
  lum = base
  for i = N; i < 8; i += N: lum |= base >> i
  return lum
  // N=3: base | base>>3 | base>>6  (i=3,6)

lum8(lumColor):                           // SkComputeLuminance
  return (r*54 + g*183 + b*19) >> 8       // BT.709 in 1.8 fixed point

quantize contrast/gamma:
  InternalContrastFromExternal(c) = trunc(c*255 + 0.5)     // u8
  InternalGammaFromExternal(g)    = trunc(g*64)            // u8
  ExternalContrastFromInternal(c) = c/255
  ExternalGammaFromInternal(g)    = g/64

Fetch(gamma):                              // SkColorSpaceLuminance::Fetch
  gamma == 0 -> SRGB transfer
  gamma == 1 -> linear (identity)
  else       -> pow(luminance, gamma) / pow(luma, 1/gamma)
```

State transitions (cache): `SkScalerContext.cpp:137-162` — if `(contrast==0, gamma==64)` return the static linear gamma; else if `(contrast==round(0.5*255)=128, gamma==0)` lazily create and reuse `gDefaultMaskGamma`; else keep exactly one `gMaskGamma` and rebuild only when `(contrast,gamma)` differ from `(gContrast,gGamma)`. The whole selection runs under `mask_gamma_cache_mutex()`.

### P02 — Contrast function
Source: `src/core/SkMaskGamma.cpp:74-76`.

```
apply_contrast(srca, contrast):
    return srca + (1.0 - srca) * contrast * srca
```
No clamp inside; the caller clamps via table rounding (`table[i] = SkToU8(round(255*result))`).

### P03 — Correcting LUT construction (the exact algorithm our shader emulates)
Source: `src/core/SkMaskGamma.cpp:78-127`, header constants `src/core/SkMaskGamma.h:117-126,173-186`.

```
INPUT  table[256], srcI ∈ [0,255], contrast ∈ [0,1], dstConvert (=srcConvert), dstGamma
       kMaxLumBits = max(R,G,B) = 3 for SkMaskGamma
       kNumTables = 8, kTableWidth = 256, kTableNumElements = 2048

src      = srcI / 255
linSrc   = toLuma(dstGamma, src)              // SRGB/linear/power
dst      = 1 - src                             // "guess at the dst" (psychovisual inverse)
linDst   = toLuma(dstGamma, dst)
adjustedContrast = contrast * linDst           // taper; DO NOT drop this

if |src - dst| < 1/256:
    ii = 0.0
    for i in 0..255:                           // ii += 1 each iteration
        rawSrca = ii / 255
        srca    = apply_contrast(rawSrca, adjustedContrast)
        table[i] = round(255 * srca)
else:
    ii = 0.0
    for i in 0..255:
        rawSrca = ii / 255                     // note: never accumulate by += 1/255
        srca    = apply_contrast(rawSrca, adjustedContrast)
        dsta    = 1 - srca
        linOut  = linSrc*srca + dsta*linDst
        out     = fromLuma(dstGamma, linOut)
        result  = (out - dst) / (src - dst)     // src==dst handled by branch above
        table[i] = round(255 * result)

SRGB toLuma(l):  l<=0.04045 ? l/12.92 : pow((l+0.055)/1.055, 2.4)
SRGB fromLuma(l): l<=0.0031308 ? l*12.92 : 1.055*pow(l,1/2.4)-0.055
```
The `ii` float accumulator and the `rawSrca = ii/255` form exist specifically so `table[255]` is `0xFF`, not `0x00` (comment cites crbug 146466). That ordering is part of the 1:1 contract.

`preBlend(color)` (`src/core/SkMaskGamma.h:229-246`):
```
lum_shift = 8 - kMaxLumBits = 5
index[ch] = (channel8 >> 5) * 256
return { &tables[index[R]], &tables[index[G]], &tables[index[B]] }
```
`isLinear()` (`fGammaTables == nullptr`) returns an inapplicable PreBlend with all pointers null; `SkTMaskPreBlend::isApplicable()` tests only `fG` (`:221-226`).

### P04 — LCD blit alpha rule and integer channel blending
Source: `src/core/SkBlitter_ARGB32.cpp:36-84,87-124`.

```
upscale_31_to_32(v) = v + (v >> 4)                  // v ∈ [0,31]
blend_32(src,dst,scale) = dst + ((src-dst)*scale >> 5)   // scale ∈ [0,32]

blend_lcd16(srcA256, srcR,srcG,srcB, dst, mask565):
  if mask == 0: return dst
  mr = SkGetPackedR16(mask) >> (5-5)                // 5 bits
  mg = SkGetPackedG16(mask) >> (6-5)                // 6 -> 5 bits
  mb = SkGetPackedB16(mask) >> (5-5)
  mr,mg,mb = upscale_31_to_32(each)
  mr,mg,mb = (mr|mg|mb) * srcA256 >> 8
  dstA,dstR,dstG,dstB = unpack(dst)
  maskA = (srcA256 - 1) < dstA ? min(mr,mg,mb) : max(mr,mg,mb)
  return pack(blend_32(0xFF,dstA,maskA),
              blend_32(srcR,dstR,mr), blend_32(srcG,dstG,mg), blend_32(srcB,dstB,mb))

blend_lcd16_opaque: maskA = max(mr,mg,mb); mask==0 -> dst; mask==0xFFFF -> opaqueDst
```
`srcA256 = SkAlpha255To256(SkColorGetA(src))` at `:350-355`.

### P05 — Subpixel phase packing and position quantization
Source: `src/core/SkGlyph.h:140-210`, `src/core/SkGlyph.cpp:693-731`, `src/core/SkGlyphRunPainter.cpp:120-163`.

```
PackIDSubXSubY(id,x,y):
  assert x<4, y<4
  return (x<<0) | (y<<18) | (id<<2)

PackIDSkPoint(id, pt, mask):                    // mask = ignorePositionFieldMask
  magicX = 1 << (2 + 0)  = 4
  magicY = 1 << (2 + 18) = 1<<20
  x = (pt.x - floor(pt.x)) + 1.0
  y = (pt.y - floor(pt.y)) + 1.0
  subX = int(x * magicX) & mask.x
  subY = int(y * magicY) & mask.y
  return (id<<2) | subX | subY

FixedToSub(n) = (u32(n) >> 14) & 3             // 16.16 fixed
subToFixed(field) = field << 14

HalfAxisSampleFreq(isSubpixel, alignment):
  !isSubpixel        -> (0.5, 0.5)
  isSubpixel, kX     -> (kSubpixelRound=0.125, 0.5)
  isSubpixel, kY     -> (0.5, 0.125)
  isSubpixel, kNone  -> (0.125, 0.125)

IgnorePositionFieldMask(isSubpixel, alignment):
  IgnorePositionMask.x = (!isSubpixel || alignment==kY) ? 0 : ~0
  IgnorePositionMask.y = (!isSubpixel || alignment==kX) ? 0 : ~0
  field = (ignore.x & 3, ignore.y & (3<<18))

prepare_for_direct_mask_drawing(strike, creationMatrix, source):
  m = creationMatrix; m.postTranslate(half.x, half.y)
  for (id,pos) in source:
    if !finite(pos): skip
    mapped = m.mapPoint(pos)                    // float
    packed = PackIDSkPoint(id, mapped, field)
    digest = strike.digestFor(kDirectMaskCPU, packed)
    if accept: emit(strike.glyph(digest), floor(mapped.x), floor(mapped.y))
    if reject: emit(id, pos)                     // try next route
```
Exact results for the rounding spec: `isSubpixel=false` → `half=(0.5,0.5)`, `field=(0,0)`; `kX` → `half=(0.125,0.5)`, `field=(3,0)`; `kY` → `half=(0.5,0.125)`, `field=(0,3<<18)`; `kNone` → `half=(0.125,0.125)`, `field=(3,3<<18)`.

### P06 — Descriptor construction, LCD eligibility, and path fallback
Source: `src/core/SkScalerContext.cpp:1162-1170,1193-1341`, `src/core/SkStrikeSpec.cpp:39-67,101-127`.

```
sk_relax(x) = round(x*1024)/1024

compute_mask_format(font.edging):
  kAlias -> BW; kAntiAlias -> A8; kSubpixelAntiAlias -> LCD16

too_big_for_lcd(rec, checkPost2x2):
  if checkPost2x2:
     area = (post[0][0]*post[1][1] - post[1][0]*post[0][1]) * size * size
     return area > 48*48
  return size > 48

MakeRecAndEffects:
  zero rec
  rec.typefaceID, size, scaleX, skewX
  matrix scale/skew components -> sk_relax; set checkPost2x2 if any non-identity
  frame width / miter / join / cap from paint style
  rec.maskFormat = compute_mask_format(font)
  if rec.maskFormat == LCD16:
     if too_big_for_lcd: maskFormat=A8; flags |= kGenA8FromLCD(0x0800)
     else switch pixelGeometry:
        unknown -> A8 + kGenA8FromLCD
        RGB_H   -> nothing
        BGR_H   -> kLCD_BGROrder (0x0400)
        RGB_V   -> kLCD_Vertical (0x0200)
        BGR_V   -> both
  flags |= embeddedBitmaps(0x0004), subpixel(0x0010), forceAutohint(0x0020),
           linearMetrics(0x1000), baselineSnap(0x2000), needsForeground(0x4000)
  rec.flags = u16(flags)
  rec.setHinting(font.hinting)                 // bits 7..8
  rec.lumColor = CanonicalColor(ComputeLuminanceColor(paint))
  rec.gamma = surface.textGamma(); rec.contrast = surface.textContrast()
  if !(ctxFlags & kFakeGamma): ignoreGamma()   // lum=transparent, gamma=1
  if !(ctxFlags & kBoostContrast): contrast=0
  effects = {paint.pathEffect, paint.maskFilter}

ShouldDrawAsPath(paint,font,view):
  if style==Stroke && strokeWidth==0: return true
  if view.hasPerspective(): return true
  T = MakeTextMatrix(font) * view
  d(x,y) = T[x]*T[x] + T[y]*T[y]
  return d(ScaleX,SkewY) > 256*256 || d(SkewX,ScaleY) > 256*256
```
`ComputeLuminanceColor` (`src/core/SkPaintPriv.cpp:133-159`): if the paint is not a single color (shader that cannot supply a luminance, or no color) use `{0.5,0.5,0.5,1}`; else apply the color filter and `toSkColor()`.

`setupForAsPaths` (`src/core/SkFont.cpp:148-166`): clear `kEmbeddedBitmaps|kForceAutoHinting`, set `kSubpixel`, `hinting=kNone`, `LCD16→A8`, set paint fill/style and clear path effect, set size to `kCanonicalTextSizeForPaths`, return `oldSize / kCanonicalTextSizeForPaths`.

### P07 — 4× supersample mask + 12-tap FIR LCD reconstruction
Source: `src/core/SkScalerContext.cpp:328-447,594-705`.

```
GenerateImageFromPath(dstMask, path, preBlend, doBGR, verticalLCD, a8FromLCD, hairline):
  W = dst.bounds.width(); H = dst.bounds.height()
  matrix = translate(-dst.left, -dst.top)
  antiAlias = (dst.format != BW)
  fromLCD = (format == LCD16) || (format == A8 && a8FromLCD)
  if fromLCD:
     spp = 4                                    // or 3 with SK_USE_LCD_TEXT_3X_FILTER
     if verticalLCD:
        dstW = spp*H - 2*spp; dstH = W
        matrix = [0,spp,-spp*(top+1); 1,0,-left; 0,0,1]
     else:
        dstW = spp*W - 2*spp; dstH = H
        matrix = [spp,0,-spp*(left+1); 0,1,-top; 0,0,1]
     if hairline: stroke 1.0 px, butt cap, round join -> fill path
  clip rect = (0,0,dstW,dstH); allocate A8 intermediate, zero it
  drawPath into A8 intermediate with antiAlias and the matrix above
  zero destination
  switch format:
    BW   -> packA8ToA1
    A8   -> fromLCD ? pack4xHToMask : (preBlend applicable ? applyLUTToA8Mask(dst,preBlend.fG) : copy)
    LCD16-> pack4xHToMask (or pack3xHToMask when build flag set)

pack4xHToMask:
  coeffs[3][12] =
    R { 0x03,0x0b,0x1c,0x33, 0x40,0x39,0x24,0x10, 0x05,0x01,0x00,0x00 }
    G { 0x00,0x02,0x08,0x16, 0x2b,0x3d,0x3d,0x2b, 0x16,0x08,0x02,0x00 }
    B { 0x00,0x00,0x01,0x05, 0x10,0x24,0x39,0x40, 0x33,0x1c,0x0b,0x03 }
  for y in 0..height-1:
    for sample_x = -4; sample_x < sample_width+4; sample_x += 4:
       fir[3] = {0,0,0}
       for i = max(0,sample_x-4) .. min(sample_x+8,sample_width)-1:
          for c in 0..2: fir[c] += coeffs[c][i-(sample_x-4)] * src[y,i]
       for c in 0..2: fir[c] = min(fir[c] >> 8, 255)      // integer >>8 = /256
       (r,g,b) = doBGR ? (fir[2],fir[1],fir[0]) : (fir[0],fir[1],fir[2])
       if toA8:
          a = (r+g+b)/3; if preBlend: a = preBlend.fG[a]; dst = a
       else:
          if preBlend: r=preBlend.fR[r]; g=preBlend.fG[g]; b=preBlend.fB[b]
          dst = SkPack888ToRGB16(r,g,b)                  // 5-6-5
       advance destination by dstPB (horizontal) or dstRB (vertical)

pack3xHToMask (build flag):
  kFilter[5] = { 0x08,0x4D,0x56,0x4D,0x08 }; spp=3
  for channel in 0..2:
    center = sampleX + channel
    sum = Σ tap=0..4, index=center+tap-2 in range: kFilter[tap]*src[index]
    coverage[channel] = sum >> 8
  BGR reverses channel 0 and 2; sum of taps = 256 exactly.

packA8ToA1:  convert_8_to_1(b) = b >> 7; 8 pixels -> one byte, MSB first,
             remaining bits shifted left from bit 7.
applyLUTToA8Mask: for y descending, for x descending: dst[x] = lut[dst[x]].
```
The destination loop `sample_x` starts at `-4` and ends at `< sample_width+4` so the first and last destination pixels have out-of-range samples treated as zero (no clamp); preserve this exactly.

### P08 — Mask-filtered glyph cache consistency
Source: `src/core/SkScalerContext.cpp:707-875`.

```
getImage(origGlyph):
  if maskFilter:
     move filter aside; tmpGlyph = makeGlyph(origGlyph.packedID) WITHOUT filter; restore
     if tmpGlyph empty or too large: zero orig.image; return
     reuse orig.image buffer iff same format and imageSize fits, else scratch
  generate image from unfiltered glyph (path path if fGenerateImageFromPath)
  if maskFilter:
     try filterMask -> srcMask (owns image)
     else if unfiltered image in scratch -> srcMask points to scratch
     else if bounds match -> return (nothing to copy)
     else -> copy to scratch
     require: srcFormat == origFormat && srcFormat ∈ {A8,3D,SDF} && bounds intersect
     else: zero orig.image; return
     clip src/dst to intersection by advancing image pointers (topDiff rows, leftDiff bytes)
     clear ALL planes if clipped bounds != original bounds
     for plane in 0 .. (format==3D ? 3 : 1)-1:
        for y in 0..height-1: memcpy(dstRow, srcRow, width)
```
This is a *state transition guard*, not a rendering formula; include it if a CPU mask-filter path is ever added.

### P09 — Strike cache LRU and purge
Source: `src/core/SkStrikeCache.cpp:99-123,206-309`, `src/core/SkStrikeCache.h:29-37`.

```
findOrCreate(spec):
  lock
  s = internalFind(desc)      // if desc == head descriptor: MRU hit fast path
  if null: s = internalCreate(spec)
  internalPurge()
  return s

internalFind:
  if head && head.desc == desc: return head
  h = lookup.find(desc); if null return null
  if h != head: unlink h; link h before head; head = h

internalPurge(minBytes=0, checkPinners=false):
  bytesNeeded = max(0, totalUsed - sizeLimit)
  bytesNeeded = max(bytesNeeded, minBytes)
  if bytesNeeded: bytesNeeded = max(bytesNeeded, totalUsed >> 2)   // "no small purges"
  countNeeded = max(0, count - countLimit)
  if countNeeded: countNeeded = max(countNeeded, count >> 2)
  if both zero: return 0
  strike = tail
  while strike && (freedBytes < bytesNeeded || freedCount < countNeeded):
     prev = strike.prev
     if strike.pinner == null || (checkPinners && pinner.canDelete()):
        freedBytes += strike.memoryUsed; freedCount++; remove(strike)
     strike = prev
```
Defaults: count limit 2048, byte limit 2 MiB (`SkStrikeCache.h:31-37`). Hash key is the descriptor checksum (`SkStrikeCache.cpp:339-341`).

### P10 — Glyph digest action state machine
Source: `src/core/SkGlyph.cpp:612-687`, `src/core/SkGlyph.h:304-319,343-405`.

```
init_actions(glyph): empty ? all(kDrop) : all(kUnset)
digestFor(action, packedID):
  d = table.find(packedID)
  if d exists && d.actionFor(action) != kUnset: return d
  glyph = d ? glyphForIndex[d.index] : makeGlyph(scaler.makeGlyph(packedID)); insert digest
  if action unset:
     action = kReject
     switch action:
       kDirectMask:   if maxDimension <= 256: kAccept
       kDirectMaskCPU:if strike.prepareForImage(glyph): kAccept
       kMask:         if maxDimension <= 254: kAccept      // atlas 256 - 2
       kSDFT:         if fitsDirect && format==kSDF: kAccept
       kPath:         if strike.prepareForPath(glyph): kAccept
       kDrawable:     if strike.prepareForDrawable(glyph): kAccept
     setAction(action)                        // 2 bits at shift {0,2,4,6,8,10}
```
`ShouldGrow(count,capacity) = 2*count >= capacity`; `ShouldShrink = 6*count <= capacity` (`SkGlyph.h:375-383`).

### P11 — SDF edge detection and analytic subpixel distance
Source: `src/core/SkDistanceFieldGen.cpp:36-166`.

```
found_edge(image, width, neighborFlags):
  offsets[8] = {-1, 1, -width-1, -width, -width+1, width-1, width, width+1}
  currCheck = image[0] >> 7                       // 0/1 by 128 threshold
  for i in 0..7:
     neighborVal = (flags & (1<<i)) ? image[offsets[i]] : 0
     neighborCheck = neighborVal >> 7
     if currCheck != neighborCheck || (!currCheck && !neighborCheck
                                        && image[0] && neighborVal):
        return true
  return false

edge_distance(direction, alpha):                 // direction pre-normalized
  if |dx| ~ 0 or |dy| ~ 0: return 0.5 - alpha
  dx=abs(dx); dy=abs(dy); if dx<dy: swap
  a1num = 0.5*dy
  if alpha*dx < a1num:            return 0.5*(dx+dy) - sqrt(2*dx*dy*alpha)
  else if alpha*dx < dx - a1num:  return (0.5-alpha)*dx
  else:                           return -0.5*(dx+dy) + sqrt(2*dx*dy*(1-alpha))

init_distances at an edge texel:
  grad.x = (prev+1).a - (prev-1).a + sqrt(2)*((cur+1).a - (cur-1).a)
           + (next+1).a - (next-1).a
  grad.y = (next-1).a - (prev-1).a + sqrt(2)*(next.a - prev.a)
           + (next+1).a - (prev+1).a
  normalize grad to length 1 (SetLengthFast)
  dist = edge_distance(grad, alpha)
  distVector = grad * dist; distSq = dist*dist
otherwise: distSq = 2000000; distVector = (1000,1000)
```

### P12 — 8-connected Euclidean distance transform
Source: `src/core/SkDistanceFieldGen.cpp:212-332,420-546`.

```
pad = SK_DistanceFieldPad + 1 = 5; dataWidth = w + 10; dataHeight = h + 10
for each data cell, in this exact order:
  forward y (j=1..H-2):
     x ascending, cell not edge: F1(cell, dataWidth)
     x descending, cell not edge: F2(cell, dataWidth)
  backward y (j=H-2 down to 1):
     x ascending, cell not edge: B1(cell, dataWidth)
     x descending, cell not edge: B2(cell, dataWidth)

F1(curr): try in order, keeping the smallest updated distSq:
  UL:  s = check.distSq - 2*(v.x+v.y-1);  if s<cur: v -= (1,1)
  U :  s = check.distSq - 2*v.y + 1;      if s<cur: v.y -= 1
  UR:  s = check.distSq + 2*(v.x-v.y+1);  if s<cur: v += (1,-1)
  L :  s = check.distSq - 2*v.x + 1;      if s<cur: v.x -= 1
F2: R:  s = check.distSq + 2*v.x + 1;      if s<cur: v.x += 1
B1: L:  same as F1-L
B2: R: same as F2-R; BL: s = check.distSq - 2*(v.x-v.y-1), v += (-1,+1)
                     B : s = check.distSq + 2*v.y + 1,      v.y += 1
                     BR: s = check.distSq + 2*(v.x+v.y+1),  v += (1,1)

final write for j=1..H-2, i=1..W-2:
  dist = alpha > 0.5 ? -sqrt(distSq) : +sqrt(distSq)
  out = pack_distance_field_val<4>(dist)

pack<M>(dist):
  dist = clamp(-dist, -M, M*127/128)      // note the negation
  dist += M
  return round(dist / (2*M) * 256) as u8

init_glyph_data: alpha = (value==255) ? 1.0 : value * (1/255);
                 edges marked 255; one-pixel zero border around the padded copy.
```

### P13 — GPU atlas padding and generation token
Source: `src/gpu/ganesh/text/GrAtlasManager.cpp:56-76,78-161,163-253`; `src/gpu/ganesh/text/GlyphData.cpp:188-260`; `src/gpu/ganesh/text/TextStrike.cpp:19-45`.

```
resolve padding from srcPadding:
  0 -> 0 (direct, bilerp unsupported); 1 -> 1 (transformed);
  SK_DistanceFieldInset(=2) -> 0 (SDF padding is already inside the glyph image)
width = glyph.width + 2*padding; height = glyph.height + 2*padding
rowBytes = width * MaskFormatBytesPerPixel(expectedFormat)
if padding>0: zero scratch; dataPtr = scratch + rowBytes + bytesPerPixel
get_packed_glyph_image(src=glyph.image, dstRB, expectedFormat, dataPtr):
  same format:
     non-BW: row-by-row memcpy(width*bpp) when rowbytes differ, else one bulk memcpy
     BW: expand bits MSB-first to 0 or ~0 in target integer type
  A565 -> ARGB: per-channel masks {0xF800,11,5},{0x07E0,5,6},{0x001F,0,5};
                BGRA-native hosts swap R/B; alpha = 0xFF
on success: atlasLocator.insetSrc(srcPadding)

regenerateAtlas:
  gen = atlasManager.atlasGeneration(format)
  if fAtlasGeneration != gen:
     reset bulk-use updater
     for i in begin..end:
        if !hasGlyph(entry): addGlyphToAtlas(...); on kError abort
        addGlyphToBulkAndSetUseToken(entry, nextDrawToken())
     if success && begin==0 && placed==glyphCount: fAtlasGeneration = current gen
  else if end==glyphCount: setUseTokenBulk(all plots, nextDrawToken())
```

### P14 — Text-shadow blur (Skia mask blur, for the CPU oracle)
Source: `src/core/SkMaskBlurFilter.cpp:27-89,114-134,244-260`.

```
window = max(1, floor(sigma*3*sqrt(2*pi)/4 + 0.5))
pass0Size = pass1Size = window-1
pass2Size = (window odd) ? window-1 : window
border    = (window odd) ? 3*((window-1)/2) : 3*(window/2)-1
slidingWindow = 2*border+1
divisor   = window^3 if odd else window^3 + window^2
weight    = round(1/divisor * 2^32)            // uint64 fixed point
sigma = clamp(sigma, 0, 135)
scan: sum0 += src; sum1 += sum0; sum2 += sum1; dst = finalScale(sum2)
```

### P15 — Fake bold via stroke
Source: `src/core/SkScalerContext.cpp:1138-1160`.

```
if !(flags & kEmbolden): return
flags &= ~kEmbolden
scale = interpolate(size, kStdFakeBoldInterpKeys, kStdFakeBoldInterpValues, length)
extra = size * scale
if frameWidth >= 0: frameWidth += extra
else: flags |= kFrameAndFill; frameWidth = extra;
      miter = default Paint miter; join/cap = defaults
```

### P16 — Real-machine contrast/gamma contract (already ported; keep byte-exact)
Source: `zephyra-vector/shaders/hlsl/shade.hlsli:22-68,70-90,254-338`; WGSL `10_shade.wgsl.part:2-33,56-70,117-160`.

```
srgb_to_linear(c) = c<=0.04045 ? c/12.92 : pow(max((c+0.055)/1.055,1e-5),2.4)
linear_to_srgb(c) = c<=0.0031308 ? c*12.92 : 1.055*pow(max(c,1e-5),1/2.4)-0.055
TEXT_CONTRAST = 0.5                                  // Skia default
apply_text_contrast(a, src) = a + (1-a)*(TEXT_CONTRAST*srgb_to_linear(1-src))*a
gamma_correct_coverage(a, src):
  dst = 1-src; denom = 2*src-1
  if |denom|<0.05: return a
  return clamp((linear_to_srgb(lin_s*a + lin_d*(1-a)) - dst)/denom, 0, 1)
msdf_coverage_4x(uv,duv,aa,emb,median):
  c = smoothstep(0.5-aa-emb, 0.5+aa-emb, median)
  for k=0,1,2: sample uv + (k-1)*0.25*duv, take median, add smoothstep
  return c*0.25
aa = max(clamp(0.25*fwidth(s_msdf), 1e-5, 0.5), w)
LCD: cov = Σ k=0..11 FIR[k]*(1/256)*smoothstep(0.5-aa-emb,0.5+aa-emb, median(uv+(k-5.5)*0.25*duv*dir))
     cov = min(cov,1); cov_ch = gamma_correct_coverage(apply_text_contrast(cov,src))
     coverage = (srcA-1) < dstA ? min(cov) : max(cov)
```
These constants are pinned by `tests/unit/shader_sync_tests.rs:126-156`; DXBC byte-match gates at `:79-114`.

### P17 — Pure-Rust SFNT table parsing (cmap / glyf / hmtx / kern / GSUB / GPOS)
Derived from Skia's **observable** contract, not from an absent backend:
`src/core/SkTypeface.cpp:365-375,415-438,444`, `src/core/SkFont.cpp:187-231,245-266,322-338`.
Implementation uses the already-declared `rustybuzz::ttf_parser` re-export (`src/text/msdf.rs:26`, `src/text/color.rs`) — **no new dependency, no unsafe**.

```
INPUT  font_bytes: &[u8] (immutable)
parse_sfnt(bytes):
  version = u32[0]; numTables = u16[4]
  for i in 0..numTables: tag=u32[12+16i], offset=u32[20+16i], length=u32[24+16i]
  require: head, hhea, hmtx, maxp, (glyf+loca) OR CFF
  optional: cmap, kern, GSUB, GPOS, gvar, fvar, OS/2, post, COLR, CPAL, CBDT, CBLC
  upem = u16[head+18]; locaFormat = i16[head+50]
  nHMetrics = u16[hhea+34]
  advance(gid) = gid < nHMetrics ? u16[hmtx+4*gid] : u16[hmtx+4*(nHMetrics-1)]
  cmap subtable priority: (3,10) > (3,1) > (0,4)/(0,3) > (3,0)
  format 4: binary-search endCode, then startCode + idDelta + idRangeOffset
  format 12: binary-search groups
  MISSING CODEPOINT -> glyph 0 (SkTypeface.cpp:371-375)
  glyf: loca offsets = short ? 2*u16[] : u32[]; header numberOfContours i16,
        bbox xMin,yMin,xMax,yMax; simple contours / composite flags
  kern 0.0: pairs (left,right,value i16) in font units
  GPOS LookupType 2 PairPos: pair adjustment in font units
  apply: delta_font_units * size / upem
```

### P18 — Codepoint → glyph mapping (match `SkTypeface::unicharToGlyph`)
Source: `src/core/SkTypeface.cpp:371-375` (`glyphs[1]={0}; onCharsToGlyphs(...); return glyphs[0]`), UTF-8 decode loop at `:382-392`, batch at `:365-369`.

```
unichar_to_glyph(cp) = cmap_lookup(cp) or 0
text_to_glyphs(utf8):
  cps = UTF8::NextUTF8 loop (reject truncated sequence -> 0)
  return [unichar_to_glyph(cp) for cp in cps]
```
Glyph 0 must be a renderable `.notdef` box, never a dropped glyph — same as our trait doc at `src/text/mod.rs:143-157`.

### P19 — Advances, kerning and pen positions (match `SkFont::getPos` / `measureText`)
Source: `src/core/SkFont.cpp:187-231,245-266,268-292`; `src/core/SkStrike.cpp:228-242`; GPOS/kern contract from `P17`.

```
pen = origin
for i, gid in glyphs:                 // positions emitted in LOGICAL order
    pos[i] = pen
    adv = advance(gid) * size / upem * font.scaleX
    kern = (i>0) ? pairDelta(glyphs[i-1], gid) * size / upem : 0
    pen += adv + kern + letter_spacing + word_spacing_at(glyph[i])
measureText = pen - origin            // SkFont.cpp:204-218
bounds = union( glyph_rect(i).offset(pen_i - origin) )   // SkFont.cpp:205-213
```
Order matters: kerning is applied to the **pen after** the preceding advance, exactly as Skia accumulates `sum += glyph->advanceVector()` (`SkFont.cpp:277`).

### P20 — Pure-Rust shaping / BiDi / fallback / run merge
Source: `modules/skparagraph/src/ParagraphImpl.cpp:275-307`, `modules/skparagraph/src/OneLineShaper.cpp:17-54,84-147,147-230`, `modules/skparagraph/src/FontCollection.cpp:325-409,452-462`, `src/core/SkTextBlob.cpp:428-488`.

```
shape(text, style, fonts):
  bidi = getBidiRegions(text, baseDir)              // UAX#9; SkUnicode contract :281-295
  codeUnits = computeCodeUnitFlags(text, replaceTabs) // :291-295
  resolved = []
  for (range, rtl) in bidi:
    face = fonts.select(range, style)               // cmap coverage, FontCollection.cpp:325-409
    infos, positions = rustybuzz::shape(face, features, buffer,
                        direction = rtl ? RTL : LTR,
                        script = script_of(range),
                        cluster_level = MonotoneGraphemes)
    unresolved = [clusters whose glyph==0]          // OneLineShaper.cpp:17-54
    for block in unresolved:
        face2 = fonts.fallback(codepoint(block))    // emoji fallback first
        re-shape block; if still unresolved keep .notdef
    resolved += blocks in VISUAL order              // RTL runs reversed
  merge adjacent runs with same (font, direction)   // SkTextBlob.cpp:428-488
  return ShapedRun[] with positions from P19
```
`features`: default `liga,kern,mark,...` overwritten by user tags — same rule as `src/text/ab_glyph_source.rs:414-427`.

### P21 — Hinting-equivalent metrics (pure Rust, no font backend)
Source: `include/core/SkFontMetrics.h:44-67`, `src/core/SkFont.cpp:322-358`, `src/core/SkFontPriv.h:37-52`, `src/core/SkScalerContext.cpp:211-223`.

```
metrics(face, size):
  s = size / upem
  fAscent  = -i16(hhea+4)*s        // hhea ascender positive -> Skia negative
  fDescent = -i16(hhea+6)*s        // hhea descender negative -> Skia positive
  fLeading =  i16(hhea+8)*s
  fXHeight = -OS/2.sxHeight*s (if v>=2) ; fCapHeight = -OS/2.sCapHeight*s
  fUnderlineThickness/Position, fStrikeout* from OS/2 or post, validity flags per :44-50
  lineHeight = fDescent - fAscent + fLeading        // SkFont.cpp:337
  our FontMetrics = { ascent:-fAscent, descent:-fDescent, leading:fLeading, ... }
  hinted mode: snap glyph bbox/advance to integer device grid using
               roundOut + i16/u16 saturation (SkScalerContext.cpp:211-223)
  hinting==none (path mode): no snapping; set size=64 canonical (SkFontPriv.h:37),
                             return scale = oldSize/64 (SkFont.cpp:148-166)
```
On the corpus fonts (§3.0) `fpgm`/`cvt ` are absent and 0/29601 glyphs have instructions (`docs/TEXT_CLARITY_HARD_LIMIT.md:121-131`), so Skia's hinted output equals the unhinted metrics for those fonts; our snapping is therefore an *exact* match for the corpus, not an approximation.

### P22 — CPU oracle for the GPU text shader math
Source: `src/core/SkMaskGamma.cpp:37-58,74-76`, `src/core/SkScalerContext.cpp:373-381`, `src/core/SkBlitter_ARGB32.cpp:36-84`, `src/core/SkDistanceFieldGen.h:25-30`.

```
cpu_srgb_to_linear / cpu_linear_to_srgb  // exact branches at SkMaskGamma.cpp:42-46,52-56
cpu_apply_text_contrast(a, src) = a + (1-a)*(0.5*srgb_to_linear(1-src))*a
cpu_gamma_correct(a, src) = clamp((linear_to_srgb(lin_s*a+lin_d*(1-a)) - dst)/(2src-1),0,1)
                            with guard |2src-1|<0.05 -> a     // our shader, V28 parity
cpu_msdf_coverage_4x(...)  // 4 samples at -0.25,0,+0.25 duv, smoothstep average
cpu_lcd_fir(samples[12])   // FIR arrays of P07, >>8 per channel, clamp 255
cpu_lcd_alpha(cov, srcA256, dstA) = (srcA256-1)<dstA ? min : max
cpu_sdf_coverage(s,aa) = smoothstep(128/255 - aa', 128/255 + aa', s/7.96875 ...)
                         // threshold 0.50196078431, multiplier 7.96875 (SkDistanceFieldGen.h:29-30)
```
This oracle is the *reference* against which HLSL/WGSL output is compared (§5.2); it is pure f32 with the same operation order as the shader.

### P23 — Phase-equivalent coverage without a 16× atlas
Skia's target is 4×4 phase-specific masks (`SkGlyph.h:44-73`); our target is **the same coverage bytes at the same device positions**, synthesized from one SDF tier.

```
for sx in 0..3, sy in 0..3:
   phase = PackIDSubXSubY(id, sx, sy)                  // P05 vector V14
   device_offset = (sx/4*duv_dx, sy/4*duv_dy)
   cov_phase = cpu_msdf_coverage_4x(uv + device_offset, ...)
   assert cov_phase == skia_phase_mask_coverage (within ±1/255) for corpus fonts
```
No extra atlas entries; WP9 owns the synthesis. If a phase cannot be matched within ±1/255 for a corpus glyph, the glyph is *not* declared 1:1 — the exact failing glyph/phase is reported with its coverage array (no waiver).

### P24 — Atlas generation / bulk-use token equivalence
Source: `src/gpu/ganesh/text/GlyphData.cpp:188-260`, `src/gpu/ganesh/text/GrAtlasManager.cpp:255-261`.

```
for glyph in subrun:
  if atlas.generation(format) != cached_generation: reset bulk; for each glyph ensure in atlas
  else if final chunk: refresh all use tokens once
  glyph.uv = locator.uvs()    // recomputed ONLY when generation changed
```
Our `revision()` becomes a per-format generation; vectors V41 assert UV stability when generation is unchanged and full refresh when it changes.

---

## 3. SELF-IMPLEMENTATION PLANS — replaces the former boundary list

Every former "BOUNDARY" is now a **deliverable**: Skia's output is the spec, pure Rust is the implementation, a vector is the proof. No item is delegated to a host, native library, or "out of scope" bucket.

### 3.0 Corpus used for the 1:1 claim (explicit, not a blanket exemption)

- Fonts: `E:\zephyra-workspace\zephyra-gallery\fonts\MiSans-Regular.ttf` (the app's real CJK asset, static, 29601 glyphs), `E:\zephyra-workspace\zephyra-richtext\assets\fonts\NotoSansSC-VF.ttf` (fvar `wght 100..900`), and `E:\example\chromium\skia\ext\data\test_fonts\ChromiumAATTest.ttf` (AAT/LCD test font present in the Chromium glue checkout).
- Synthetic SFNT built in the vector tests (`src/text/skia/fixtures.rs`, WP6): `upem=1000`, cmap `'A'→1, 'V'→2, 'ﬁ'→3, 'f'→4, 'i'→5, 'a'→6, 'b'→7, 'c'→8, ' '→9, Hebrew `'ש'→10, 'ל'→11, 'ו'→12, 'ם'→13`**, hmtx advances `[gid1=600, gid2=500, gid3=900, gid4=400, gid5=400, gid6..12=500, gid13=500]`, kern pair `(1,2)=-80`, GSUB ligature `(4,5)→3`, hhea `(800,-200,100)`, OS/2 `(sxHeight=500, sCapHeight=700, underline=-100/50, strikeout=300/50)`. All expected values below are derived from these bytes alone — deterministic, no external font needed.
- Shaping strings: `"AV"` (kern), `"fi"` (ligature), `"abc שלום"` (BiDi), `"设置以临时文件替换方式写入"` (CJK, real font), `"😀"` (emoji/COLR or CBDT).
- For any font outside this corpus the required behaviour is the **same** algorithm applied to that font's tables (P17–P21) and the same pixel gate (§5.2); a claim is made only after the vectors pass for that font.

### 3.1 Per-item self-implementation plan

| ID | Former boundary | Skia output to match (source) | Pure-Rust self-implementation | Files owned | WP | Vector |
|---|---|---|---|---|---|---|
| S01 | FreeType/CoreText/GDI hinting | Flags `SkScalerContext.h:261-292`; hint-free path metrics `SkFont.cpp:148-166`, canonical size 64 `SkFontPriv.h:37`; `SaturateGlyphBounds` `SkScalerContext.cpp:211-223` | P21: derive hhea/OS/2 metrics, snap to device grid; on corpus fonts hint data is absent so unhinted == hinted | `src/text/skia/metrics.rs` | WP8 | V38,V39 |
| S02 | 16× phase masks | `SkGlyph.h:44-73,140-193`, `SkGlyph.cpp:693-731` | P23: synthesize phase coverage from SDF at phase offsets; no atlas blow-up | `src/text/skia/phase.rs` | WP9 | V14–V16,V43 |
| S03 | HarfBuzz `SkShaper` | `OneLineShaper.cpp:17-54,147-230` | P20 with `rustybuzz` (already a dep); GSUB/GPOS + `MonotoneGraphemes` | `src/text/skia/shape.rs` | WP7 | V36 |
| S04 | `SkUnicode` BiDi | `ParagraphImpl.cpp:281-295` | P20 with `unicode-bidi`/`unicode-linebreak` (already deps) | `src/text/skia/shape.rs` | WP7 | V37 |
| S05 | `SkFontMgr` fallback | `FontCollection.cpp:325-409,452-462` | P20 + `FontSet` coverage/emoji-first fallback | `src/text/fontset.rs`, `src/text/skia/shape.rs` | WP7 | V37 |
| S06 | COLRv1/CBDT backend | `SkTypeface.cpp:286`, `SkScalerContext.h:315-318` | P17 table parse + existing `color.rs`/`color_raster.rs`/`png.rs`; mode 5 blit | `src/text/skia/sfnt.rs` (parse hook) | WP6 | V35 |
| S07 | GPU plot atlas | `GrAtlasManager.cpp:163-253`, `GlyphData.cpp:188-260` | P24 generation/token semantics in the single RGBA8 atlas | `src/text/skia/atlas_gen.rs` | WP10 | V41 |
| S08 | SkSL / raster pipeline | `BUILD.gn:577`, `src/core/SkRasterPipeline*` | P22 CPU oracle + HLSL/WGSL parity + DXBC byte-match | `src/text/skia/shader_math.rs` | WP9 | V28,V40 |
| S09 | 3× LCD filter | `SkScalerContext.cpp:449-531` | P07 implements both 5-tap and 12-tap, selected by flag | `src/text/skia/lcd.rs` | WP2 | V12 |
| S10 | Blink→Skia call path | Glue-only checkout (`features.gni:21-30`) | No library algorithm to reimplement; equivalence enforced by §5.2 A/B pixel gate against Skia-produced (or documented) crops | `tests/unit/text/skia_reference_tests.rs` | WP11 | V44 |
| S11 | `SkTextBlob`/`GlyphRun` layout | `SkTextBlob.cpp:279-488`, `:194-196` | P20 run merge + P19 positions; 4 positioning modes mapped to our quads | `src/text/skia/shape.rs` | WP7 | V36,V37 |
| S12 | Per-channel dst blending | `SkBlitter_ARGB32.cpp:48-84` | P22 CPU rule + shader min/max with fresh `g_dst`; exact integer oracle | `src/text/skia/shader_math.rs` | WP9 | V08,V40 |
| S13 | Direct-from-path SDF | `GrDistanceFieldGenFromVector.cpp:637-860` | P12/P13 applied to flattened outline from P17 `glyf` | `src/text/skia/sdf.rs` | WP3 | V25 |
| S14 | Mask-filter glyph / nine-patch blur | `SkMaskBlurFilter.cpp:27-89`, `SkBlurMaskFilterImpl.cpp:281-357`, `SkScalerContext.cpp:707-875` | P14 + P08 state guard, pure Rust | `src/text/skia/blur.rs` | WP11 | V27,V42 |
| S15 | Descriptor key/checksum | `SkDescriptor.cpp:1-...`, `SkScalerContext.cpp:1343-1418` | P06/§3.0 key tuple with explicit flag quantization; V17 pins the quantized values | `src/text/skia/strike.rs` | WP4 | V17,V18 |

---

## 4. WORK PACKAGES (disjoint file ownership, dependency order)

All packages stay inside the six-dependency gate (`Cargo.toml:19-26`) and `unsafe_code="forbid"` (`:29`). **Prefer new files**; each existing file appears in exactly one package. Every optimization in §1 (O01–O67) is a **deliverable** in some WP, with a before/after MCP metric in §4.1 — none is a note.

| WP | Name | Owns (exclusive write access) | Depends on |
|---|---|---|---|
| WP0 | Vector harness + integration seam | `src/text/skia/mod.rs` *(new; the ONLY shared integration file — other packages hand it one `pub mod` line each, they never edit it)*; `src/text/mod.rs` *(one-line `#[cfg(test)]` module hook only)*; `tests/unit/text/skia_vectors_tests.rs`, `src/text/skia/fixtures.rs` *(new)*; this spec doc | — |
| WP1 | Gamma / contrast CPU oracle | `src/text/skia/gamma.rs` *(new)*; `tests/unit/text/skia_gamma_tests.rs` *(new)* | WP0 |
| WP2 | Coverage + LCD front-end (4× and 3×) | `src/text/skia/coverage.rs` *(new)*, `src/text/skia/lcd.rs` *(new)*; `src/text/ab_glyph_source.rs` *(single hook: call 4× coverage/FIR before `msdf::generate` at current line 824-865)*; `tests/unit/text/skia_lcd_tests.rs` *(new)* | WP0, WP1 |
| WP3 | SDF fidelity + stroke/fill/embolden | `src/text/skia/sdf.rs` *(new)*; `src/text/sdf.rs`, `src/text/msdf.rs`, `src/text/synthetic_bold.rs` *(existing)*; `tests/unit/text/skia_sdf_tests.rs` *(new)* | WP0, WP2 |
| WP4 | Strike / cache / descriptor / batching | `src/text/skia/strike.rs` *(new)*; `src/text/atlas.rs` *(existing; debt-amortized eviction + per-entry generation)*; `tests/unit/text/atlas_contract_tests.rs`, `tests/unit/text/atlas_tests.rs` *(existing)* | WP0 |
| WP5 | Draw/blit contract + shader parity | `src/text/stack.rs`, `src/paint.rs`, `src/render/quad.rs` *(existing)*; `shaders/hlsl/shade.hlsli`, `shaders/wgsl/10_shade.wgsl.part`, all DXBC via `shaders.rs:11-40`; `tests/unit/lcd_range_tests.rs`, `tests/unit/shader_sync_tests.rs` | WP1–WP4 |
| WP6 | Pure-Rust SFNT tables (cmap/glyf/hmtx/kern/GSUB/GPOS) | `src/text/skia/sfnt.rs` *(new)*; `tests/unit/text/skia_sfnt_tests.rs` *(new)* | WP0 |
| WP7 | Pure-Rust shaping / advances / kerning / BiDi / fallback / runs | `src/text/skia/shape.rs` *(new)*; `src/text/shape.rs`, `src/text/fontset.rs` *(existing)*; `tests/unit/text/skia_shape_tests.rs` *(new)* | WP0, WP6 |
| WP8 | Hinting-equivalent metrics | `src/text/skia/metrics.rs` *(new)*; `tests/unit/text/skia_metrics_tests.rs` *(new)* | WP0, WP6 |
| WP9 | GPU shader math CPU oracle + phase coverage + LCD dst rule | `src/text/skia/shader_math.rs`, `src/text/skia/phase.rs` *(new)*; `tests/unit/text/skia_shader_math_tests.rs`, `tests/unit/text/skia_phase_tests.rs` *(new)* | WP1, WP2, WP5 |
| WP10 | Atlas generation / bulk-use token equivalence | `src/text/skia/atlas_gen.rs` *(new)*; `tests/unit/text/skia_atlas_gen_tests.rs` *(new)* | WP4 |
| WP11 | Filter/drawLooper text effects + reference harness | `src/text/skia/blur.rs` *(new)*; `tests/unit/text/skia_reference_tests.rs` *(new)* | WP0, WP5 |

Dependency order: **WP0 → WP1 → WP2 → WP3 → WP4 → WP5 → WP6 → {WP7, WP8, WP9, WP10, WP11}** (WP7/8 depend on WP6; WP9 on WP1/2/5; WP10 on WP4; WP11 on WP0/5). WP0 lands all vector tests first (mark implementation-dependent ones `#[ignore]` until their package lands) so every later package has a red-to-green gate. WP1–WP4 and WP6–WP11 never edit `src/text/mod.rs` or `src/text/skia/mod.rs`; WP0 applies their one-line declarations as each lands. WP5 is the only package that can change pinned shader constants, and only if a vector proves drift. DXBC byte-match and zero-dep gates run after **every** WP.

### 4.1 Optimization delivery — before/after MCP measurable criteria

Every optimization is a deliverable. "Before" = the current committed build; "After" = the build with that WP landed. Metrics are produced by the §5.2 A/B script. Targets are *directional and bounded*, never a note.

| Optimization(s) | WP | Before/after MCP metric that must change | 1:1 correctness gate (must NOT change) |
|---|---|---|---|
| O01–O05 phase + rounding (S02) | WP9 | dark-bg gray fringe within ±1 pp of Skia reference; phase coverage V43 | glyph bbox/advance V14–V16 exact |
| O06 relax + O09 LRU purge + O10 arena + O35 batching | WP4 | glyph-cache strike count stable across 3 repaints; no eviction in steady state (V19/V20); frame paint time not worse | V17,V19–V21 |
| O07 digest 2-bit actions | WP4 | first-frame glyph setup count drops (one digest lookup per route) | V21 |
| O11–O14 format/LCD flags | WP2/WP4 | LCD mode on RGB_H, A8 fallback on unknown geometry (V17) | V08,V10–V12 |
| O15/O59/O60 filter text | WP11 | shadow blur fringe matches Skia reference ±1 pp; no per-glyph re-filter on cache hit (V42) | V27 |
| O16–O21 gamma LUT cache | WP1 | LUT built ≤once per (contrast,gamma) (V21-style counter); edge gray fringe within ±1 pp | V01–V07 |
| O22 4× supersample | WP2 | gray fringe title ≥8.53% (baseline `FONT_SMOOTHING_FIX.md:36`), g95 ≤0.675 | V10,V11 |
| O23/O24 LCD FIR both branches | WP2 | per-channel RGB coverage V11; fringe ≤ Skia ref +1 pp | V10–V12 |
| O26 BW packing | WP2 | 1-bit aliased crop matches Skia BW mask byte-exact | V13 |
| O27/O31 bounds/outset/path fallback | WP3/WP4 | glyph bbox exact V18/V27 | V18 |
| O28/O30 hint-free outlines | WP8 | metrics V38/V39 exact; no outline shift | V38,V39 |
| O29 emboldening | WP3 | runMean within 3% of Edge 3.094 (baseline `TEXT_PARITY_R5.md:12`) | V34 |
| O32 mask-filter consistency | WP11 | 3 repaints produce identical PNG hash | V42 |
| O40/O41 LCD blit | WP5/WP9 | dark-bg color fringe ≤ S1; V08 exact | V08,V09,V40 |
| O43/O44/O58 batching/atlas quads | WP5/WP10 | draw calls per text-heavy frame unchanged after optimization; UV stability V41 | V41 |
| O46–O53 SDF fidelity | WP3 | g95 ≤0.675 title / ≤0.385 paragraph; V22–V25 | V22–V25 |
| O54–O57 GPU atlas semantics | WP10 | atlas revision changes only on generation change; V41 exact | V26,V41 |
| O61–O65 shaping/fallback/emoji/variable | WP7/WP6/WP8 | glyph IDs/advances V35–V37; no missing boxes S5 screenshot | V35–V39 |
| O66/O67 shader/debugs | WP5/WP9 | DXBC byte-match + V28/V40 parity | V28 |

### Reuse decisions for existing modules

| Existing module | Decision |
|---|---|
| `src/text/msdf.rs` | **Reuse, do not replace.** WP3 extends its color assignment/error correction only where `skia::sdf` output changes the alpha channel; RGB MSDF geometry and `error_correct` (`:237-336`) stay. WP2 feeds it the new coverage buffer through its existing `generate(coverage,w,h,margin,segments)` API (`:341-347`). |
| `src/text/sdf.rs` | **Migrate, not duplicate.** Keep `tier_selection_never_upscales` (`:163-179`) and the public API (`encode/decode/from_coverage`). WP3 replaces the inside binary threshold at `:136-141` and the EDT core at `:56-112` with the Skia 8SSEDT, preserving the AA-zero-crossing behaviour added in R5. |
| `src/text/stack.rs` | **Reuse as layout owner.** No layout rewrite. WP5 consumes `effective_embolden`/`bold_atlas_px` and the `GlyphQuad` emission. ⚠ 2026-12-05 重新标定：`SMALL_TEXT_EMBOLDEN` 0.25→**0.16** 且只用于 ≤16px（`SDF_EMBOLDEN_MIN_PX`），补墨主力移到几何层（`AbGlyphSource::set_synthetic_bold` 按字重门控、每侧 0.02em），AA 带改按显示字号收缩（`text_aa_band_px`，≤16px 0.15px）。见 `docs/text-smoothing/REPORT-2026-12-06.md`。 |
| `src/render/quad.rs` | **Reuse vertex layout.** 56-byte `Vertex` and `AA_BAND` unchanged; WP5 may add a clip/UV adjustment mirroring `GlyphData.cpp:100-113` but must not grow the stride (growing it forces a full DXBC rebuild and breaks `tests/unit/shader_sync_tests.rs:79-89`). |
| `shaders/DXBC` | **Rebuild only on WP5.** HLSL and WGSL are the source of truth; 1 VS + 24 PS binaries must remain byte-identical to `fxc` output (`tests/unit/shader_sync_tests.rs:79-114`). WP1–WP4 are CPU-only and must not touch shaders. |

---

## 5. ACCEPTANCE VECTORS

### 5.1 Fixed-input CPU vectors (byte-exact unless a tolerance is stated)

| ID | Algorithm | Fixed input | Expected output (exact) | Gate |
|---|---|---|---|---|
| V01 | P01 luminance | `(255,0,0)`, `(0,255,0)`, `(0,0,255)` | `53`, `182`, `18` (`(v*54/183/19)>>8`) | WP1 |
| V02 | P01 `sk_t_scale255<3>` | `i=0..7` | `0,36,73,109,146,182,219,255` | WP1 |
| V03 | P03 LUT, black src | `srcI=0`, contrast=`128/255`, gamma=0 (sRGB) | `table[0]=0`, `[32]=21`, `[64]=43`, `[96]=66`, `[128]=91`, `[192]=146`, `[255]=255` | WP1 |
| V04 | P03 LUT, white src | `srcI=255`, contrast=`128/255`, gamma=0 → `linDst=0`, contrast taper 0 | `table[0]=0`, `[64]=137`, `[128]=188`, `[192]=225`, `[255]=255` (`linear_to_srgb(i/255)`) | WP1 |
| V05 | P03 discontinuity guard | `|src-dst|<1/256` (src≈0.5) | table is pure `apply_contrast` with `adjustedContrast=contrast*linDst`; no division by zero; at contrast=0 → `table[i]=i` for all i | WP1 |
| V06 | P02 contrast | `a=0.25`, `adjustedContrast=0.5` | `0.34375` → `round(255*a)=88` | WP1 |
| V07 | P03 quantization | `InternalContrastFromExternal(0.5)`, then `ExternalContrastFromInternal` | `128`, `128/255≈0.5019608`; `InternalGammaFromExternal(0)=0` | WP1 |
| V08 | P04 LCD alpha | `srcAlpha=128` ⇒ `srcA=129`; 565 mask R/G/B=16/32/48 ⇒ after upscale+`srcA` `17/34/51`; `dstA=200` vs `dstA=100` | `maskA=17` (min branch, `128<200`), `maskA=51` (max branch, `128≥100`) | WP5 |
| V09 | P04 blend | `upscale_31_to_32(31)=32`; `blend_32(255,0,32)=255`; `blend_32(0,255,0)=255` | `32`, `255`, `255` | WP5 |
| V10 | P07 FIR sums | coefficient arrays | `ΣR=ΣG=ΣB=272`; uniform sample 255 ⇒ clamped `255,255,255` | WP2 |
| V11 | P07 FIR sliding | 4×H samples `[255,0,255,0,255,0,255,0,255,0,255,0]`, `doBGR=false`, `sample_x=0,4,8` | `(104,127,134)`, `(135,135,135)`, `(130,111,73)` after `>>8` and clamp | WP2 |
| V12 | P07 pack3x | filter `{8,77,86,77,8}` sum | `256`; uniform 255 ⇒ `255`; impulse at center ⇒ `86`, at center±1 ⇒ `77`, at center±2 ⇒ `8` | WP2 |
| V13 | P07 BW pack | 8 coverages `[0,127,128,255,1,254,64,200]` | `0x35` (MSB-first) | WP2 |
| V14 | P05 phase pack | `glyphID=0x1234`, `pt=(1.25,2.75)`, `mask=(3,3<<18)` | `packed=0xC48D1`, `subX=1`, `subY=3` | WP5 |
| V15 | P05 rounding spec | `(isSubpixel,alignment)` = `(false,any)`, `(true,kX)`, `(true,kY)`, `(true,kNone)` | `half=(0.5,0.5)/(0.125,0.5)/(0.5,0.125)/(0.125,0.125)`; `field=(0,0)/(3,0)/(0,0xC0000)/(3,0xC0000)` | WP5 |
| V16 | P05 position path | identity matrix, `pos=(1.25,2.75)`, non-subpixel / subpixel kNone | mapped `(1.75,3.25)` → floor `(1,3)`, phase `(0,0)`; mapped `(1.375,2.875)` → floor `(1,2)`, phase `(1,3)` | WP5 |
| V17 | P06 relaxation + LCD cap | `sk_relax(12.3)`; `size=48`, `49`; identity post2x2 | `12.2998046875`; `48` eligible, `49` rejected ⇒ A8 + `0x0800` | WP4 |
| V18 | P06 path fallback | identity, `size=16`; `scale=17`; perspective=true | `17²=289<65536` false; `perspective` true; hairline stroke true → path route | WP4 |
| V19 | P09 LRU purge | 3 strikes of 100 B each, `sizeLimit=250`, `countLimit=3` | `bytesNeeded=max(50,300>>2=75)=75`; evict **one** tail strike (100 B) | WP4 |
| V20 | P09 count purge | 3 strikes, `sizeLimit=∞`, `countLimit=1` | `countNeeded=max(2,3>>2=0)=2`; evict two tail strikes | WP4 |
| V21 | P10 digest | empty glyph / non-empty ≤256 / 255 max dimension with A8 format | `all kDrop` / `kDirectMask accept` / `kMask reject` (254 gate) | WP4 |
| V22 | P11 `found_edge` | single texel `192`, all neighbor flags cleared | edge=true only if a neighbor is nonzero; `0<192<255` + neighbor>0 both <128 triggers true | WP3 |
| V23 | P11 `edge_distance` | axis-aligned (`dx≈0`), `alpha=0.25`; diagonal normalized `(0.7071,0.7071)`, `alpha=0.5` | `0.25`; `0.0` (both exact within 1e-3) | WP3 |
| V24 | P12 pack | `dist = -4, 0, +0.5, +4`, `M=4` | `255, 128, 112, 0` (uses `-dist` then clamp to `M*127/128`) | WP3 |
| V25 | P12 8SSEDT structure | 3×3 grid, single edge seed at center | F1/F2/B1/B2 leave edge cell unchanged; corner distSq = 2 with distVector `(±1,±1)`; sign from `alpha>0.5`; no sqrt before final write | WP3 |
| V26 | P13 padding | `srcPadding∈{0,1,2}`, glyph 10×12, bpp=1 | padded sizes `(10,12)`,`(12,14)`,`(10,12)`; SDF case does **not** add 2*2 again | WP4 |
| V27 | P14 blur plan | `σ=1`, `σ=135` | `window=max(1,floor(1*3*sqrt(2π)/4+0.5))=2`; `pass0=pass1=1`, `pass2=2` (even), border `3*(2/2)-1=2`; σ=135 stays 135 (window 254, border 380), σ=140 clamps to 135 | WP11 |
| V28 | P16 shader constant parity | source text of HLSL+WGSL | `TEXT_CONTRAST=0.5`; `float c = TEXT_CONTRAST * lin_dst;`; `clamp(0.25 * fwidth(s_msdf),1e-5,0.5)` present; 25 DXBC files byte-match fxc output | WP5 |
| V29 | P17 SFNT parse (synthetic font §3.0) | `upem=1000`, cmap `'A'→1,'V'→2,'f'→4,'i'→5`, hmtx `600,500,900,400,400`, kern `(1,2)=-80`, GSUB `(4,5)→3`, hhea `(800,-200,100)`, OS/2 `(500,700,-100/50,300/50)` | all tables parse; missing glyph → `0`; advances `[600,500,900,400,400]`; kern delta `-80`; ligature output glyph `3` | WP6 |
| V30 | P17 missing codepoint | cmap lookup of `'Ω'` (absent) | `unichar_to_glyph('Ω') = 0` (SkTypeface.cpp:371-375) | WP6 |
| V31 | P18 UTF-8 decode | bytes `"AV"` = `0x41 0x56`; truncated `0xE4 0xB8` | glyphs `[1,2]`; truncated tail → `[0]` (SkTypeface.cpp:382-392) | WP6/WP7 |
| V32 | P19 kern + positions | synthetic font, text `"AV"`, `size=10`, scaleX=1 | advances `6,5`; kern `-0.8`; positions `[0.0, 5.2]`; total `10.2`; bbox union matches `SkFont.cpp:205-213` | WP7 |
| V33 | P20 ligature | text `"fi"`, synthetic GSUB `(4,5)→3` | glyphs `[3]` (single ligature), advance `9.0`, pen `[0.0]` | WP7 |
| V34 | P15 fake bold | `textSize=13`, `kStdFakeBoldInterp` at 13 → `extra` per `SkScalerContext.cpp:1144-1149`; our CJK expansion 1.8 px at ≤16 (`docs/TEXT_PARITY_R5.md:42`) | stroke-width delta equals `extra` (Skia) / outline offset `1.8` (ours); runMean within 3% of Edge 3.094 | WP3/WP5 |
| V35 | P20 emoji fallback | text `"😀"`; COLR/CBDT present in corpus font | glyph id resolves to CBDT/COLR glyph; color layers non-empty; shader mode 5 coverage=`texel.a`; no `.notdef` box | WP6/WP7 |
| V36 | P20 complex shaping + BiDi | text `"abc שלום"`, base LTR, synthetic cmap above | two runs: LTR level 0 `"abc "` → glyphs `[6,7,8,9]`, RTL level 1 → glyphs `[10,11,12,13]`; **visual order `[6,7,8,9,13,12,11,10]`**; cluster level MonotoneGraphemes | WP7 |
| V37 | P20 fallback + runs | mixed text where `'A'` (glyph 1) and `'ש'` (glyph 10) are in different FontSet slots | two runs with distinct `font_id`; adjacent same-font runs merged (SkTextBlob.cpp:428-488) | WP7 |
| V38 | P21 metrics | synthetic font, `size=10` | Skia `fAscent=-8, fDescent=+2, fLeading=1, fXHeight=-5, fCapHeight=-7, underlineThickness=0.5, underlinePosition=-1, strikeoutThickness=0.5, strikeoutPosition=+3`; `getMetrics` line = `2-(-8)+1=11`; ours `{ascent:8, descent:-2, leading:1, ...}`, `line_height=11` | WP8 |
| V39 | P21 canonical path size | font size `16`, path mode | `setupForAsPaths` sets size `64`, returns `16/64=0.25`; metrics at 64 scaled by 0.25; hinting=kNone | WP8 |
| V40 | P22 shader-math oracle | `srgb_to_linear(0.5)=0.21404114`; `linear_to_srgb(0.5)=0.735356983`; contrast `a=0.5,src=0 → 0.625`; gamma `src=1,a=0.5 → 0.735356983`, `src=0,a=0.5 → 0.264643017`; FIR uniform `0.5 → 0.53125` each; `msdf_coverage_4x` constant median `0.5`, aa `0.25` → `0.5`; SDF threshold `128/255=0.50196078431`, multiplier `7.96875`; LCD alpha V08 | CPU oracle values exact to 1e-6; HLSL/WGSL within 1/255 | WP9 |
| V41 | P24 generation token | two draws, atlas generation unchanged then bumped | UVs identical on first draw (`V26` sizes), all use tokens refreshed once; on generation bump all UVs recomputed and one bulk refresh | WP10 |
| V42 | P08 filter consistency | 3 consecutive repaints with text shadow + mask filter | identical glyph image bytes (or zeroed consistently); identical PNG hash; `|src-dst|<1/256` guard does not fire spuriously | WP11 |
| V43 | P23 phase coverage | corpus CJK glyph at phases `(sx,sy)=(0,0),(1,2),(3,3)` | synthesized phase coverage equals Skia phase-mask coverage within ±1/255 for each of the 3 phases; any miss reported by glyph+phase, no waiver | WP9 |
| V44 | §5.2 A/B harness | golden crops S1/S2 from current build + Skia reference (or documented 8.53% baseline) | gray fringe, g95, runMean, glyph bbox/advance within §5.3 bands; PNG hash determinism | WP11 |

All CPU vectors are asserted with **exact equality** on integers and `≤1e-6` on floats. Where a vector crosses a float transfer function (V03/V04/V40), the rounding step is `floor(x+0.5)` and must be applied once, at table write time.

### 5.2 Real-MCP A/B verification method (mandatory for every WP)

1. Launch the gallery at 1400×800 with the corpus font pinned (`ZEPHYRA_FONT` = MiSans-Regular.ttf; variable-font case swaps to NotoSansSC-VF.ttf), port 7879 as in `FONT_SMOOTHING_FIX.md:31`.
2. Load the `zephyra-mcp` skill; use MCP `screenshot(repaint=true)` on the named page. Capture **A (before this WP)** and **B (after this WP)** with the identical font bytes, DPI, zoom and crop rectangle.
3. Run the metrics script `E:\zephyra-workspace\tmp\text-compare\parity_table.py` (outside the repo, used in `docs/TEXT_PARITY_R5.md:3-4`) on each crop; it reports `mass, runMean, 1px runs, gray fringe, g95` and the per-pixel coverage array.
4. Skia reference: if a Skia build is available, produce the reference crop with `SkCanvas::drawTextBlob` at the same size/font/flags; otherwise use the documented AFTER-fix baseline (title fringe **8.53%**, `FONT_SMOOTHING_FIX.md:36`) and the Edge/ClearType reference (14.19% fringe, `:37`). **No "no reference available" waiver** — the baseline is the numeric oracle.
5. Store A/B PNGs and the metric table next to the WP result; a WP is not done until §5.3 passes for all S1–S7 and the PNG hash is stable across two repaints.

| Capture | Page / region | Size | Required A/B + Skia-reference metrics |
|---|---|---|---|
| S1 Title | Settings title, crop `(288,136,309,20)` (`TEXT_PARITY_R5.md:6`) | 1400×800 | gray fringe 8.53%, 1px 27.96%, runMean 2.917, g95 0.675 (`FONT_SMOOTHING_FIX.md:36`); Skia/Edge 14.19%, 21.41%, 3.345, 0.608 (`:37`) |
| S2 Paragraph | CJK paragraph, crop method `FONT_SMOOTHING_FIX.md:39-43` | 1400×800 | fringe 17.74%, 1px 30.93%, runMean 3.011, g95 0.385; Edge 26.36%, 27.91%, 3.094, 0.629 |
| S3 Zoom crop | 4× nearest-neighbour of S1 | 4× | no 1px hard core, no color fringes on dark bg; fringe ≥8.5% |
| S4 LCD on dark bg | `wuics_textbox` / `rin_textfield`, white text on dark fill, `lcd=Some(RGB/BGR)` | 1400×800 | min/max alpha rule V08; color fringe ≤ S1; per-channel coverage within ±1/255 of V40 oracle |
| S5 Emoji / variable / fallback | `wui_fonticon.zypui`, `"😀"`, `wght` 400→700 | 1400×800 | no `.notdef` boxes; glyph masks advance per V35/V38; identical PNG on second repaint |
| S6 Atlas eviction | scroll past >196 CJK glyphs | 1400×800 | one revision per batch (V41); all quads share final revision; PNG hash identical after repaint |
| S7 Skia reference pair | same crop as S1/S2 produced by Skia reference (or documented baseline) | 1400×800 | direct numeric diff per §5.3; no item skipped for lack of a live Skia binary |

### 5.3 Pixel-level equivalence criteria ("效果一模一样" made concrete)

For each capture, with background color `B`, text color `S`, and luminance `L(p)`:

- **coverage(p) = clamp((L(p) − L(B)) / (L(S) − L(B)), 0, 1)**, computed per channel for LCD (R/G/B separately) and on luminance for gray.
- **gray fringe %** = `100 · |{p in glyph-bbox union : 0.05 < coverage(p) < 0.95}| / |glyph-bbox union|`.
- **g95** = 95th percentile of `|∇coverage|` along horizontal scan rows inside the crop.
- **runMean** = mean length (px) of consecutive pixels whose coverage is in `[0.15,0.85]`, as in the existing script.
- **glyph bbox / advance** = integer device rect and f32 advance from P19/P21; compared exactly (bbox) and to `1e-3` px (advance).

Pass conditions (all required, none optional):

1. **Coverage bytes:** CPU oracle coverage array vs. decoded screenshot coverage: `max |Δ| ≤ 1/255` for gray and for each LCD channel; for the synthetic-font vectors (V29–V39) `Δ = 0`.
2. **gray fringe:** `|fringe_ours − fringe_Skia| ≤ 1.0` percentage point; when only the documented baseline exists, `fringe_ours ≥ 8.53%` (title) and `≥17.74%` (paragraph) with no regression below the current build.
3. **g95:** `|g95_ours − g95_Skia| ≤ 0.05`; upper bounds 0.675 (title), 0.385 (paragraph) from the documented baseline.
4. **runMean:** `|runMean_ours − runMean_Skia| / runMean_Skia ≤ 0.03` (Edge reference 3.094 / our 3.011).
5. **glyph bbox / advance:** exact integer bbox match; advance within 1e-3 px at the same size/upem; V14–V16/V29–V39 exact.
6. **Determinism:** two `screenshot(repaint=true)` captures of the same state hash identically for S1–S7.
7. **Shader parity:** HLSL and WGSL text functions match the CPU oracle at every V01–V44 sample point within 1/255; 25 DXBC files byte-identical to fxc output (`tests/unit/shader_sync_tests.rs:79-114`).
8. **Hard constraints:** zero new dependencies, `unsafe_code="forbid"` (`Cargo.toml:19-29`), LF line endings, and `cargo test --offline -p zephyra-vector`, `cargo fmt --check`, `clippy -D warnings`, `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps` green after every WP.

Where a corpus glyph/phase misses criterion 1 or 5, the WP is **not** accepted; the exact glyph id, phase, coverage array and metric delta are reported. There is no "approximation" or "architectural" exemption.

---

## 6. Concise summary — what Skia actually optimizes

1. **Cache before raster.** Glyph identity includes 2-bit subpixel phase and the relaxed device matrix (`SkGlyph.h:44-73`, `SkScalerContext.cpp:1162-1170`); digest actions and LRU hash tables with explicit load factors and amortized purges avoid redundant work (`SkGlyph.h:375-383`, `SkStrikeCache.cpp:206-265`).
2. **One descriptor, many backends.** Mask format (BW/A8/LCD16), LCD geometry, hinting, subpixel, gamma and contrast are packed into one checksummed key (`SkScalerContext.cpp:1206-1351`); fake gamma/contrast are disabled when the destination is linear or a mask filter is present (`:69-75`, `SkGlyphRunPainter.cpp:47-56`).
3. **Coverage is pre-corrected, not post-processed.** The gamma LUT solves for the alpha that makes a cheap linear blend look perceptually correct, with contrast tapered by background linear luminance (`SkMaskGamma.cpp:74-127`). Our 2026-11 fix was exactly this taper.
4. **Subpixel text is 4× supersampled then FIR-filtered.** A8 intermediate at 4 samples/px → three 12-tap Gaussian FIRs at 1/6, 1/2, 5/6 px, with ink-spread sum 272/256 and BGR reversal (`SkScalerContext.cpp:328-447,594-705`); LCD is capped at 48 px and falls back to A8 otherwise (`:1185-1202`).
5. **Blit alpha is chosen from the destination.** min/max LCD coverage by src-vs-dst alpha prevents fringes (`SkBlitter_ARGB32.cpp:76-84`); integer 5→8 bit upscaling and `>>5` blending keep the hot loop branch-light (`:36-45`).
6. **SDF uses the AA values, not a binary threshold.** Edge detection, Sobel gradient, analytic alpha→distance and Danielsson 8SSEDT preserve subtexel placement; asymmetric packing puts zero at 128 with equal spacing (`SkDistanceFieldGen.cpp:36-166,212-352,420-546`).
7. **Atlas work is generation-tokened.** Direct/clip/2D/3D vertex fill paths are separated, SDF padding is not applied twice, and bulk-use tokens update all plots in one pass (`GrAtlasManager.cpp:163-253`, `GlyphData.cpp:59-124,188-260`).
8. **Shaping/fallback are modular.** Paragraph-level BiDi/linebreak analysis feeds a shaping→unresolved-block→font-fallback loop (`ParagraphImpl.cpp:275-307`, `OneLineShaper.cpp:17-54,147-230`, `FontCollection.cpp:325-462`); WP7 reproduces that output in pure Rust with the already-declared `rustybuzz`/`unicode-*` crates (P17–P20), and V29–V39 pin the exact glyph IDs/advances/bboxes.
9. **No exclusions.** Every item in §1.6 — including hinting, phase masks, native backends, SkSL shaders and filter/drawLooper text — is a pure-Rust deliverable in WP6–WP11 with a fixed vector (§5.1) and a real-MCP pixel gate (§5.3). "Can't copy verbatim" means *reimplement the observable output*, never "skip".
