# CRITICAL SHADER FIX — Skia-equivalent text shader mode: implementation + real-MCP verdict

Date: 2026-11-27. Outcome: **implementation complete; §5.3 A/B still FAIL. Exact non-shader blocker identified below.**

---

## 1. Shader mode design (owned files only)

Mode codes 0–5 are already occupied (`Coverage=0`, `Sdf=1`, `Msdf=2`, `LcdRgb=3`, `LcdBgr=4`, `ColorRgba=5`, pinned by `paint.rs:429-444` and `gpu_oracle.rs:650-663`, both outside my ownership). New modes therefore take the next free codes:

| mode | name | semantics |
|---|---|---|
| 6 | `SKIA_A8` | atlas alpha = CPU scaler's final A8 coverage; apply **exactly one** Skia correcting LUT, skip mode 0's `apply_text_contrast` + `gamma_correct_coverage` entirely |
| 7 | `SKIA_LCD16` | atlas RGB = 5/6/5 LCD16 coverage; 32-level upscale × src alpha, per-channel Skia LUT, min/max alpha rule (SkBlitter_ARGB32.cpp:76-84), no second correction |

HLSL:
- `shaders/hlsl/shade.hlsli:70-101` `skia_correcting_lut(...)` — mirrors `gpu_oracle.rs::skia_build_correcting_lut` (`:345`) with `skia_lum8` (`:302`, BT.709 `(54,183,19)>>8`), `skia_scale255(3, bucket)` (`:309`, `bucket<<5`), `contrast * lin_dst` taper (SkMaskGamma.cpp:92), and the crbug-141425 mid-gray discontinuity branch. Pinned constants: contrast `0.5`, gamma `0` → sRGB transfer.
- `shaders/hlsl/shade.hlsli:103-116` `skia_lcd16_coverages(...)` — mirrors `upscale_31_to_32` (`v+(v>>4)`) and `skia_blend_lcd16` (`gpu_oracle.rs:438-488`).
- `shaders/hlsl/shade.hlsli:312`, `:372-392`, `:396` — new dispatch branches + `skip_text_correction` so the generic contrast/gamma block cannot double-correct.
- No FIR was added on GPU: the 4× subsample/FIR belongs to the scaler and is already supposed to be baked into the CPU mask. Adding a second FIR would broaden the edge again.

WGSL mirror:
- `shaders/wgsl/10_shade.wgsl.part:39-67`, `:147`, `:190-207` (same constants, same LUT, same skip flag).

Quad wiring (only `src/render/quad.rs`):
- `src/render/quad.rs:57-69` `SKIA_A8_MODE=6`, `SKIA_LCD16_MODE=7`, `glyph_shape_mode()`.
- `src/render/quad.rs:460` and `:519` — `shape` channel now uses `glyph_shape_mode(mask)`. When `ZEPHYRA_SKIA_TEXT=1` (via `crate::text::skia_text_enabled()`) a `GlyphMask::Coverage` glyph is emitted as mode 6; every other mask and the switch-OFF path are byte-identical to before. `corner.x/w` handling was left tied to `mode_code()` (`:463`) so the new modes keep the coverage-contract `w=0`.

**Reality check on the task premise:** the current integrated CPU path does **not** emit a pre-corrected mask. `src/text/stack.rs:272` uses `GammaTables::linear()` and `:491` calls `generate_a8_mask`; so the atlas holds raw area coverage. Mode 6 therefore performs the single Skia LUT application that would otherwise have to happen on CPU. This is still exactly-once Skia correction and still removes the double correction that caused the A/B softness; it is not a second application.

---

## 2. DXBC rebuild / byte-match proof

`powershell E:\zephyra-workspace\tmp\text-compare\rebuild_dxbc.ps1` (fxc `10.0.26100.0`, vs_5_0 + ps_5_0):

```text
VSMain done
PS variants recompiled: 39
```

- **40 DXBC files** rebuilt (1 VS + 39 PS). Full SHA-256 list: `docs/skia-shader/dxc_hashes.txt`.
- `zephyra.PSMain.ps.bin`: 45156 B, SHA-256 `ED54C2D82C684D738396741E433E793F7666887EE861E2657E2D4F7377FAB22D` (MD5 `05ebe1943e96f4533362a8d23c9563af`).
- `zephyra.vs.bin`: SHA-256 `188046C20E18D2292BEAB35B73CBFBB28F12A69D74486FE262A27BDFAD2FE28E`.
- Gate tests both green: `shader_sync_tests::committed_dxbc_matches_hlsl_sources ... ok`, `committed_nv12_dxbc_matches_hlsl_sources ... ok` (`tmp/skia-shader-test.log:696-697`).
- fxc emitted a benign `X4000` warning; exit code 0. The tmp rebuild helper was adjusted to treat stderr warnings as non-fatal (it previously aborted on any stderr line) — no shader semantics changed.

---

## 3. Gates

| Gate | Result |
|---|---|
| `cargo fmt --all -- --check` | PASS (only the pre-existing nightly `wrap_comments` warning) |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS |
| `cargo test --workspace` | PASS: lib 673 passed / 0 failed / 1 pre-existing ignored; harnesses 27+62+20+35+6+103 passed; both DXBC byte-match gates green |
| `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps -p zephyra-vector` | PASS |

Logs: `E:\zephyra-workspace\tmp\skia-shader-{clippy,test,doc}.log`. Isolated target `E:\zephyra-workspace\tmp\skia-shader-vector-target`, `CARGO_BUILD_JOWS/JOBS=1`.

---

## 4. Deployment

Built from `E:\zephyra-workspace\zephyra-gallery` with
`cargo --config E:/zephyra-workspace/zephyra-gallery/.cargo/config.toml build --offline -p zephyra-gallery --bin gallery`
(isolated `tmp\skia-shader-gallery-target`, jobs=1). Gallery `Cargo.lock` was not modified by me (hash matches pre-build backup).

- Old `target2\debug\gallery.exe`: SHA-256 `8DE7CB147B2241F9D56E07017A094E2FB3984582A969B8A4EC6ACA9CCEC774F6`, backed up to `E:\zephyra-workspace\tmp\skia-shader-gallery-prev.exe`.
- New deployed `E:\zephyra-workspace\zephyra-gallery\target2\debug\gallery.exe`: 71361536 B, SHA-256 `094224BB70AFFB3186F29D8A1AFE326803903EBAB005D63090C39A7512739808`; byte-equal to the freshly built binary.
- `verify_dxbc.py` on the deployed exe: **40/40 patched DXBC embedded**, local PSMain embedded, git PSMain absent.

---

## 5. Real MCP A/B (deployed binary, 1400×800, window 9, port base 7910)

Captures (all `screenshot(repaint=true)`, real `zephyra mcp` stdio JSON-RPC):

| switch | page | PNG |
|---|---|---|
| OFF (`ZEPHYRA_SKIA_TEXT=0`) | home | `docs/skia-shader/off_home_v1.png` |
| ON (`ZEPHYRA_SKIA_TEXT=1`) | home | `docs/skia-shader/on_home_v1.png` |
| OFF | allcontrols | `docs/skia-shader/off_allcontrols_v1.png` |
| ON | allcontrols | `docs/skia-shader/on_allcontrols_v1.png` |
| ON | allcontrols second repaint | `docs/skia-shader/on_allcontrols_v1_repaint2.png` |

Zoom crops read back from the PNGs: `off_home_v1_title_zoom.png` / `on_home_v1_title_zoom.png`, `off_home_v1_cjk_zoom.png` / `on_home_v1_cjk_zoom.png`, `off_home_v1_home_zoom.png` / `on_home_v1_home_zoom.png`. Determinism: static crop `(288,250,908,370)` MD5 `ec1e7a3a12f1bc5bb0e17c3f3faf39ad` for both ON repaints.

Metrics (identical crops, exact `analyze_aa::text_metrics` used by the audit; script `docs/skia-shader/ab_metrics.py`; bands: fringe ±1pp, runMean ≤3%, g95 ±0.05):

| crop | A fringe% | B fringe% | Δfr | A runMean | B runMean | Δrun | A g95 | B g95 | Δg95 | verdict |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| top CJK title (home) | 8.53 | 10.53 | +2.00 | 2.917 | 3.279 | +12.4% | 0.675 | 0.581 | −0.094 | FAIL |
| Home heading | 12.26 | 18.32 | +6.06 | 3.356 | 5.901 | +75.8% | 0.700 | 0.528 | −0.172 | FAIL |
| WinUI Gallery title | 15.40 | 23.81 | +8.41 | 3.122 | 4.179 | +33.9% | 0.700 | 0.569 | −0.131 | FAIL |
| card title (home) | 9.69 | 12.53 | +2.84 | 2.391 | 3.094 | +29.4% | 0.629 | 0.517 | −0.112 | FAIL |
| AC title | 12.20 | 20.77 | +8.57 | 3.134 | 5.141 | +64.0% | 0.706 | 0.558 | −0.148 | FAIL |
| AC subtitle | 10.14 | 23.00 | +12.87 | 3.452 | 4.135 | +19.8% | 0.693 | 0.605 | −0.088 | FAIL |
| AC card title | 6.04 | 7.40 | +1.36 | 2.220 | 3.090 | +39.2% | 0.624 | 0.551 | −0.073 | FAIL |
| AC card body | 14.50 | 16.62 | +2.13 | 1.000 | 1.333 | +33.3% | 0.219 | 0.197 | −0.023 | FAIL |

`scripts/measure_fontfix.py` on the same crops reports OFF title fringe 8.53% / runMean 2.917 / g95 0.675 and ON title fringe 10.53% / runMean 3.279 / g95 0.581 — i.e. fringe improved from the audit's +2.83pp to +2.00pp and runMean from +18.3% to +12.4%, but still outside every band.

Coverage-byte gate (§5.3 item 1, ≤1/255), script `docs/skia-shader/coverage_diff.py`:

| crop | max Δ/255 | pixels >1/255 | mean Δ/255 |
|---|---:|---:|---:|
| top CJK title | 255.00 | 17.7% | 18.73 |
| Home heading | 255.00 | 26.5% | 33.11 |
| WinUI Gallery | 255.00 | 18.2% | 18.27 |
| card title | 238.83 | 22.4% | 22.85 |

---

## 6. Blunt verdict and exact blocker

**FAIL.** The new SKIA_A8 shader mode is correct in isolation (single Skia LUT, no double correction, all engineering gates green, measureably better than the old mode-0 double correction), but it cannot reach §5.3 bands because the CPU mask fed to it is geometrically wrong.

The read-back PNGs are not merely soft: glyph counters are **filled in solid**, strokes are fragmentary, and Latin/CJK glyphs look like blocks (`on_home_v1_cjk_zoom.png`, `on_home_v1_title_zoom.png`). Cause, pinned outside my ownership:

- `src/text/coverage_raster.rs:1030-1087` — `rasterize_a8_fixed` iterates `for contour in contours` and accumulates winding/crossings **per contour**, calling `add_span` independently for each contour. Non-zero winding is never accumulated across contours, so inner contours (glyph counters/holes) are always added as ink. Independent probe: `tmp/skia-mask-probe/e_a8_zoom.png` shows the 24 px MiSans `e` mask as a solid blob with its counter filled (2 contours → hole lost); `G_a8_zoom.png` (1 contour) is fine. The probe uses the real public `msdf::outline_contours` + `coverage_raster::generate_a8_mask` from the deployed source.
- `src/text/stack.rs:491` calls `generate_a8_mask` (1× analytic), not `generate_mask` with `rasterize_4x_a8_fixed` + the 12-tap FIR; so the CPU mask also lacks Skia's 4× reconstruction. Even after the winding bug is fixed, this must be validated against the oracle before claiming 1:1.
- `src/text/stack.rs:272` keeps `GammaTables::linear()`; mode 6 applies the LUT once in the shader. That is deliberate and correct, but it means the CPU side cannot be "fixed" from the shader.

No shader constant or FIR change can restore coverage bytes that were never rasterized. The fix must be made in `coverage_raster.rs` (accumulate winding across all contours before filling) and then `stack.rs` must switch to the 4× FIR generator; both files are forbidden to me by the ownership boundary. I did not claim success, did not mutate-test, did not `git init`/commit, and stopped only the gallery PIDs I started.

---

## 7. Ownership

Written: `shaders/hlsl/shade.hlsli`, `shaders/wgsl/10_shade.wgsl.part`, `src/render/quad.rs`, all 40 `shaders/dxbc/*.bin` (fxc rebuild), new `docs/skia-shader/*` (this report, metrics scripts, PNGs, hash list), and tmp helper `tmp/text-compare/rebuild_dxbc.ps1` (stderr-warning handling only). Deployed: `zephyra-gallery/target2/debug/gallery.exe` (backup in tmp).

Not written: `src/paint.rs`, `src/text/{mod,stack,gpu_oracle,coverage_raster,skia_math,shaper,hinting,sfnt,text_cache}.rs`, gallery frontend/source, ZephyraCore, Cargo.toml/deps. No git commits.
