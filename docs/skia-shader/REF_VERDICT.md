# Directional audit — authoritative Skia reference vs the current Skia-text path

Date: 2026-11-27. Read-only audit first, then new owned files only. No mutation
testing, no `git init`/commit, no edits to other agents' modules, shaders, DXBC, core,
gallery or other repos.

---

## 0. Blunt verdict

**The Skia text port is NOT 1:1 with Skia's real LCD16 output.** Re-judged against
the Skia source-derived reference (not against the OFF grayscale-MSDF baseline and
not against the Edge/ClearType "S1" numbers), the current mode-7 path fails the
§5.3 bands on the same FIR input:

- fringe **−9.41 pp** (17.01% vs Skia 26.42%) — FAIL;
- runMean **−14.7%** (2.585 vs 3.032) — FAIL;
- g95 **+0.060** (0.582 vs 0.522) — FAIL (band ±0.05);
- mask coverage bytes: max |Δ| **73/255**, **18.5%** of bytes differ by >1/255 — FAIL.

The FIR stage itself *is* byte-identical (5/5 sample rows). The failure is downstream:
(1) the correcting LUT is applied on the GPU **after** 5/6/5 quantisation instead of
on the CPU **before** it, and (2) mode 7 finishes with a generic min/max-alpha
SrcOver instead of Skia's per-channel integer LCD blit. The dominant metric error is
the **blend model**, not the FIR sum, not the subpixel phase, and not the font.

The earlier "runMean −7.4%" against S1 is an artefact of comparing to a **wrong
baseline** (Edge/ClearType, Noto Sans SC VF wght 700, GDI hinting), not a Skia
reference. Against the true Skia reference there is no −7.4% deficit to explain.

---

## 1. Authoritative Skia reference conditions (pinned, not assumed)

| condition | pinned value | source |
|---|---|---|
| font bytes | `zephyra-gallery/fonts/MiSans-Regular.ttf`, 8,073,152 B, **SHA-256 `6AA32DED55E110A95BE10080E0C322F2382681CD581C5CBB24F4FD4CE96FBB08`** | harness `font_bytes_are_the_pinned_misans` recomputes SHA-256; same hash at `tmp/text-compare/`, `gallery-verify/`, `zephyra-probes/text/text-lab/` |
| hinting | kNone, unhinted outlines, 2-bit phase 0, integer pen | `SkFont.cpp:148-166`, `SkGlyph.cpp:693-731`; spec `SKIA_TEXT_1TO1_SPEC.md:301,318`; our stack `stack.rs:490-495` |
| size | 16 px for nav "WinUI Gallery" (`shell.zstyle:713-715`); 15 px for the CJK corpus (`TEXT_PARITY_R5.md:6`); hero title bracketed 14/20/22 px because `text-title` lives in the main repo, not this checkout | cited |
| mask mode | `kLCD16_Format`, horizontal RGB, 4x intermediate, 12-tap FIR | `SkScalerContext.cpp:1173-1180, :1268-1271, :611-681, :635-639, :352-447`; size cap 48 px at `:1185-1202` |
| gamma / contrast | **gamma 0 (sRGB), contrast 0.5**, quantized internal `(128, 0)` | `include/core/SkTypes.h:84-93`; `SkScalerContext.h:96-102`; `SkGlyphRunPainter.cpp:47-55` keeps `kFakeGammaAndBoostContrast` on an sRGB surface so `SkScalerContext.cpp:1333-1338` does **not** call `ignoreGamma()`/`setContrast(0)` |
| correcting LUT | 8×256 byte tables, per-channel row index = `(channel>>5)`, sRGB transfer, contrast taper `contrast*linDst`, crbug-141425 discontinuity branch | `SkMaskGamma.cpp:37-127`, `SkMaskGamma.h:64-83,117-134,229-245` |
| pre-blend order | FIR bytes → LUT bytes → 565 pack → LCD16 blit | `SkScalerContext.cpp:430-443`; `SkBlitter_ARGB32.cpp:36-85` |
| blit | per-channel `blend_32(src,dst, upscale_31_to_32(m)>>…)`, alpha from min/max only for the alpha channel | `SkBlitter_ARGB32.cpp:36-85` |

**What is NOT available on this machine:** a runnable Skia binary (`E:\example\skia`
is a sparse source checkout; no `libskia`, no `out/` build) and the path rasterizer
`SkScan_AAAPath.cpp`. Therefore the authoritative reference is **computed from the
available Skia source**, not captured from a Skia process. L0 byte-exactness is
claimed for the stages that source specifies (4x→FIR→LUT→565→blit). The 4x
intermediate is reconstructed from the pinned font with an independent point/4x
winding sampler; it is an approximation of Skia's analytic AA rasterizer. That
limitation is stated, not waived — see §5.

Reference computations live in `src/text/skia_ref/{conditions,mask,metrics,raster,
vectors}.rs` (zero external deps, `#![forbid(unsafe_code)]`) and are executed by
`tests/skia_reference_harness.rs`.

---

## 2. Skia-reference vs current ON — metric table

### 2.1 Same FIR input, two downstream pipelines (controlled experiment)

Fixed string `"WinUI Gallery"`, pinned MiSans bytes, kNone/phase 0, 16 px, LCD16
RGB, white-on-page-background. `SKIA-REF` = source-derived pipeline; `OUR model` =
mode-7 shader + atlas model from `shade.hlsli:103-113,378-392,401-405` and
`text_cache.rs:1735-1744`.

| pipeline | fringe % | runMean | g95 | mass | §5.3 |
|---|---:|---:|---:|---:|---|
| **Skia reference (source-derived)** | 26.42 | 3.032 | 0.522 | 0.1750 | — |
| current ON mode-7 model | 17.01 | 2.585 | 0.582 | 0.1260 | **FRINGE FAIL (−9.41pp), RUN FAIL (−14.7%), G95 FAIL (+0.060)** |
| diagnostic A: Skia LUT **+ shader blend** | 16.88 | 2.618 | 0.584 | 0.1303 | same failure — proves the **blend**, not the LUT order, dominates the metrics |

Size bracket for the same string (`SKIA-REF`): 14 px → 29.57 / 2.762 / 0.505;
16 px → 26.42 / 3.032 / 0.522; 20 px → 21.54 / 3.406 / 0.530;
22 px → 19.95 / 3.655 / 0.544.

Coverage-byte gate on the actual string: Skia's LUT changes **max 73/255** and
**18.5%** of mask bytes (1891/10197) by >1/255. §5.3 coverage ≤1/255 → **FAIL**.

### 2.2 Real MCP ON crops vs the Skia reference

Real screenshots are in §4. Crops are `ab_metrics.py:19-31` verbatim; metric code is
`analyze_aa.py:48-76`, reimplemented in `skia_ref/metrics.rs`.

| crop | ON fringe % | Skia-ref fringe % | Δfr | ON runMean | Skia-ref runMean | Δrun | ON g95 | Skia-ref g95 | Δg95 | verdict |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| WinUI Gallery title (16 px ref) | 27.63 | 26.42 | **+1.21** | 3.754 | 3.032 | **+23.8%** | 0.552 | 0.522 | +0.030 | **FAIL** (fringe, run) |
| WinUI Gallery title (20 px bracket) | 27.63 | 21.54 | +6.09 | 3.754 | 3.406 | +10.2% | 0.552 | 0.530 | +0.022 | **FAIL** |
| top CJK title (15 px, synthetic-bold) | 15.07 | not computable byte-exact here (no `SkScan_AAAPath.cpp`, bold transform not in reference scope) | — | 3.097 | — | — | 0.563 | — | — | **unproven**, cannot be called PASS |

The controlled experiment of §2.1 is the decisive one: with **identical FIR bytes**,
the current mode-7 downstream pipeline does not reproduce Skia. Changing the A/B
baseline cannot fix that.

### 2.3 The wrong baseline, quantified

| reference | fringe | runMean | g95 | what it actually is |
|---|---:|---:|---:|---|
| "S1" used by the integrator | 14.19% | 3.345 | 0.608 | Edge/ClearType, **NotoSansSC-VF wght 700** (`FONT_SMOOTHING_FIX.md:37`, `TEXT_PARITY_R5.md:12,20-30`) — different font, different weight, different rasterizer/hinter |
| ON top CJK title | 15.07% | 3.097 | 0.563 | Skia LCD16 path, MiSans-Regular static + CJK synthetic bold |
| delta | +0.88pp | **−7.4%** | −0.045 | the number the integrator reported |
| Edge with **MiSans static 400** (measured `tmp/text-compare/edge_misans.png`, crop 20,20,320,20) | 13.87% | **2.206** | 0.666 | proves runMean is strongly font/hinting dependent: same engine, different font, −34% vs S1 |

So the −7.4% is a **font/weight/hinting baseline mismatch**, not evidence of a
Skia-port defect. It must not be "fixed" by tuning FIR, phase or gamma.

---

## 3. Root cause of the remaining (real) gap — with file:line

1. **FIR normalization: NOT the cause.** `src/text/skia_ref/mask.rs::pack_4x_h_to_channels`
   and the ported `src/text/coverage_raster.rs:481-515::pack_4x_h_row` are byte-identical
   on 5/5 deterministic rows; both sum to 272/256 (`SkScalerContext.cpp:373-381`).
   Ink spread 1.0625 is present in both. No change needed in `coverage_raster.rs`.

2. **Phase centre: NOT the cause of the downstream gap.** The controlled experiment
   holds the FIR grid (and therefore phase) fixed. `stack.rs:490-495` applies the
   2-bit phase before rasterisation and `coverage_raster.rs:586-602` applies it again
   via `generate_mask(..., (phase_x,0), ...)`; if anything that is a separate double-apply
   risk to investigate, but it does not explain the measured 9.41pp fringe loss.

3. **Gamma/LUT placement: real byte-level defect.** Skia applies the correcting LUT to
   the 8-bit FIR byte **before** 565 packing (`SkScalerContext.cpp:430-443`), with a
   per-channel row from `(channel>>5)` (`SkMaskGamma.h:229-245`). Our CPU uses an
   identity LUT (`src/text/stack.rs:298-300`, `GammaTables::linear()`), packs 565, and
   only then the shader applies **one shared luminance-bucket LUT** to the 32-level
   coverage (`shaders/hlsl/shade.hlsli:80-99,383-385`; WGSL `10_shade.wgsl.part:39-55,
   ~200`). Byte delta is up to 73/255 on 18.5% of pixels. Note the shared-bucket
   shortcut happens to be harmless for the pinned text colour `(231,240,244)` — all
   three buckets are 7 — so that part is not the issue; **quantisation order** is.

4. **Blend model: dominant metric defect.** Skia's `blend_lcd16`
   (`SkBlitter_ARGB32.cpp:48-85`) blends **each channel** with its own integer scale
   `upscale_31_to_32(m)>>…` and uses min/max only for the alpha channel (`:76-79`).
   Mode 7 returns `float4(src_rgb * cov_rgb, min/max_alpha)` (`shade.hlsli:386-391,
   401-405`) and lets fixed-function SrcOver multiply the **destination** by
   `(1 - max_alpha)` uniformly. For white-on-dark, that makes R/G darker wherever
   `mR/mG < max`, compressing fringe and shortening runs. Diagnostic A (Skia LUT +
   shader blend) reproduces the current model's failure (16.88/2.618/0.584), which
   isolates this as the dominant cause.

5. **S1 gap (−7.4%): wrong baseline.** See §2.3. Not a FIR, phase or gamma issue.

---

## 4. Real MCP screenshots (read back, not inferred)

Captured with the real `zephyra mcp` JSON-RPC bridge, `screenshot(repaint=true)`,
1400×800, window 9, isolated debug ports; each process was stopped by its own PID.

| switch | route | PNG | SHA-256 |
|---|---|---|---|
| ON (`ZEPHYRA_SKIA_TEXT=1`) | home | `docs/skia-shader/ref-on_home.png` (167,793 B) | `A3F79B6116ABD56BD8626A1C31E1ACEEE4116080A99382093515BBB50C57153E` |
| ON | allcontrols | `docs/skia-shader/ref-on_allcontrols.png` (220,084 B) | `A53BF3FF80436C1A22B5DAC8AEA075AD982EBAB7B6B692E81ABF1AE1A2F6D4ED` |
| OFF | home | `docs/skia-shader/ref-off_home.png` (154,745 B) | `0DF564A37CA644B5F471AAF211FE979F5E8D481893884D2E41C615FD59490363` |
| OFF | allcontrols | `docs/skia-shader/ref-off_allcontrols.png` (200,386 B) | `EEDBE3930C23A39803512463E43053E63695ACD0CB1DC0D4363A6A62CE89990A` |

Both ON PNGs were read back with the image reader and visually inspected: text is
rendered, not solid blocks; the failure is metric/byte parity, not a broken atlas.

Deployed binary: `zephyra-gallery/target2/debug/gallery.exe`, SHA-256
`8440B1CFBD5E5941A3EAF2770BD12C470EEF1F42AD76B3C1580E4925DDC22A11`.

Real ON crop metrics (harness output, `tmp/ref-target` logs):

| crop | fringe % | runMean | g95 | mass |
|---|---:|---:|---:|---:|
| top CJK title | 15.07 | 3.097 | 0.563 | 0.1398 |
| Home heading | 23.98 | 4.197 | 0.550 | 0.2311 |
| WinUI Gallery title | 27.63 | 3.754 | 0.552 | 0.2573 |
| card title | 18.27 | 2.636 | 0.507 | 0.1616 |
| card body | 16.66 | 0.000 | 0.153 | 0.0912 |
| AC title | 25.62 | 3.699 | 0.564 | 0.2324 |
| AC subtitle | 28.76 | 3.908 | 0.569 | 0.2990 |
| AC card title | 11.19 | 2.546 | 0.523 | 0.1319 |
| AC card body | 16.79 | 0.000 | 0.171 | 0.0966 |

These reproduce `tmp/lcd16-metrics.log:3-13` exactly, so the harness measures the
same binary and the same crops as the integrator.

---

## 5. Implementation and exact handoffs

### Written by this audit (owned files only)

| file | purpose |
|---|---|
| `src/text/skia_ref/mod.rs` | module docs, `#![forbid(unsafe_code)]`, exports |
| `src/text/skia_ref/conditions.rs` | pinned font SHA, gamma/contrast, geometry, hinting, S1 provenance — all with file:line |
| `src/text/skia_ref/mask.rs` | source-transcribed FIR, correcting LUT, 565, Skia integer LCD blit, current-shader model, stage attribution helpers |
| `src/text/skia_ref/metrics.rs` | §5.3 metric definitions ported from `analyze_aa.py` |
| `src/text/skia_ref/raster.rs` | independent hint-free SFNT outline → 4x A8 → FIR reference renderer |
| `src/text/skia_ref/vectors.rs` | fixed strings, crop table, deterministic sample rows, wrong-baseline constants |
| `src/text/skia_ref/png_read.rs` | standalone zero-dep PNG reader for the harness (the existing emoji decoder cannot read a 1400×800 screenshot) |
| `tests/skia_reference_harness.rs` | 66 tests: SHA-256, FIR byte equality, LUT delta, source-derived reference render, real MCP crop table |
| `docs/skia-shader/REF_VERDICT.md` | this report |
| `docs/skia-shader/ref-*.png` | the four real MCP captures |

Not wired into `src/text/mod.rs` (other agent's ownership): the harness includes the
new files with `#[path]`. No existing module, shader, DXBC, core, gallery or manifest
was edited.

Gates: `cargo fmt --all -- --check` clean (only the pre-existing nightly
`wrap_comments` warning); `cargo clippy ... --test skia_reference_harness -- -D warnings`
clean; `cargo test --test skia_reference_harness` **66 passed / 0 failed**;
`RUSTDOCFLAGS='-D warnings' cargo doc` unaffected because the new modules are not in
the lib crate.

### Exact handoffs (do NOT edit here — shader/stack owners)

1. **`shaders/hlsl/shade.hlsli:378-392` and `shaders/wgsl/10_shade.wgsl.part:~194-207`**
   (mode 7). After `skia_lcd16_coverages` + LUT, compute Skia's per-channel integer
   blend against the already-sampled `g_dst` and return the **final** RGB with an
   alpha chosen by `SkBlitter_ARGB32.cpp:76-84`. The current `float4(out_rgb, a)` +
   fixed SrcOver cannot reproduce per-channel scales; a single scalar alpha cannot
   express three different channel coverages. Requires DXBC rebuild (40 files) by
   the shader owner.

2. **`src/text/stack.rs:298-300` and `:586-602`**. Apply the Skia default correcting
   LUT (contrast 0.5 / sRGB gamma 0) on the CPU **before** `pack_888_to_rgb16`, i.e.
   replace `GammaTables::linear()` with the existing `coverage_raster::build_lut(0.5,
   0.0)` for the LCD16 path, and remove the second LUT application in the shader
   (`shade.hlsli:383-385`). Mode 6 (A8) needs the same decision made explicitly so it
   does not double-correct.

3. **`src/text/coverage_raster.rs:476-515`** — no change. Its FIR matches Skia
   byte-for-byte; do not "fix" the 272/256 spread.

4. **`src/text/stack.rs:490-495,586-602`** — audit the 2-bit phase: `adjust_outline`
   applies `phase_x_f` and `generate_mask` is also passed `(phase_x,0)`. Confirm with
   the owner that this is not applied twice; it is a separate potential byte-level
   defect from the two above.

5. **Baseline discipline.** Retire "S1 = Skia reference" from
   `docs/SKIA_TEXT_1TO1_SPEC.md:945-952` and `FONT_SMOOTHING_FIX.md:37`; those numbers
   are Edge/ClearType + NotoSansSC-VF wght 700. Use §1's pinned conditions or a real
   Skia `drawTextBlob` capture with those exact bytes.

### Limitation / what would close it

A real Skia capture is impossible in this sparse checkout (no binary, no
`SkScan_AAAPath.cpp`). To claim full end-to-end 1:1, the shader owner must first land
handoffs 1–2, then re-run this harness plus a real Skia render produced with the pinned
conditions; only then can whole-glyph byte equality be asserted. Until then the port
is **not** 1:1 and no band passes on the controlled experiment.
