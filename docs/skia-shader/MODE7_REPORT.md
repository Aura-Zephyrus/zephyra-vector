# SKIA_LCD16 (mode 7) — selectable, but A/B is a hard FAIL with today's A8 atlas

Date: 2026-11-27. Continuation of `REPORT.md` / integrator follow-up.

---

## 0. Blunt verdict

**Mode 7 is now selectable and its shader math is oracle-exact, but the real MCP A/B moved sharply AWAY from 1:1, not toward it.** Forcing mode 7 on the masks the CPU currently produces (A8 coverage written to RGBA as `[255,255,255,a]`) makes every glyph a solid block: title solid+core coverage goes from **8.07/12.87% to 33.87%**, `runMean` from **2.917 to 18.932 (+549%)**. This is the expected, diagnostic result: mode 7 reads `texel.rgb` as 5/6/5 subpixel coverage, and an A8 atlas has RGB == white. **Mode 7 requires the integrator to emit `Mask::Lcd16` masks from `stack.rs`; no shader constant can fix it.** No mutation testing, no git init/commit.

---

## 1. File:line changes

Actual `GlyphMask` definition is in **zephyra-vector**, not `ZephyraCore/zephyra-core/src/paint.rs` — core only has `pub use zephyra_vector::paint::*` (`ZephyraCore/zephyra-core/src/paint.rs:144`). Editing core's paint.rs would not change any glyph mask, so the change was made at the definition site.

| file:line | change |
|---|---|
| `zephyra-vector/src/paint.rs:430-448` | Added `GlyphMask::SkiaLcd16` selector (associated const, sentinel `LcdMsdf { w: -1.0, embolden: 0.0, order: Rgb }`) with `#[allow(non_upper_case_globals)]` so the requested API spelling is preserved. |
| `zephyra-vector/src/paint.rs:449-452` | Added `GlyphMask::is_skia_lcd16()`. |
| `zephyra-vector/src/paint.rs:453-495` | `mode_code()` now returns **7.0** for the selector; `w()`/`embolden()` return 0 for it; codes 0–5 and all normal MSDF/LCD values unchanged. |
| `zephyra-vector/src/paint.rs:498-521` | Inline tests: selector → mode 7 / w=0 / embolden=0 / equality; all five legacy codes preserved. |
| `zephyra-vector/src/render/quad.rs:66-74` | Added `FORCE_SKIA_LCD16` / `ZEPHYRA_SKIA_MODE7` diagnostic env override (default OFF; forces mode 7 for Skia-path `Coverage` masks). |
| `zephyra-vector/src/render/quad.rs:76-95` | `glyph_shape_mode()` routes `GlyphMask::SkiaLcd16` → `SKIA_LCD16_MODE` (7) and honors the diagnostic override; other masks unchanged. |
| `zephyra-vector/src/render/quad.rs:2207-2233` | Inline tests: selector reaches vertex `shape` channel; legacy masks keep their modes. |
| `zephyra-vector/docs/skia-shader/verify_mode7_math.py` | New read-only cross-check of shipped mode-7 shader math against `gpu_oracle.rs`. |
| `zephyra-vector/docs/skia-shader/MODE7_REPORT.md` | This report. |

**`ZephyraCore/zephyra-base/zephyra-winit-d3d12/src/renderer.rs`: no edit.** The D3D12 backend consumes `zephyra_fx::quad::DrawRun` (`renderer.rs:31`, `renderer.rs:3513`, `renderer.rs:3566`), i.e. the vector `quad::expand` vertices; the glyph mode travels in the vertex `shape` channel (`quad.rs:486`, `quad.rs:545`). There is no glyph-mode switch in the renderer to change — all mapping is in `render/quad.rs`. Atlas upload (`renderer.rs:2317`) is mode-agnostic RGBA8.

**`shaders/hlsl/*`, `shaders/wgsl/*`: no edit.** Mode 7 was already compiled into all 40 DXBC. See §2 for the byte-level proof that its math matches the oracle; editing it would have required a needless 40-file rebuild.

**`src/text/stack.rs`: NOT edited** (integrator-owned). It still emits `GlyphMask::Coverage` and `Mask::A8` — see §5 for the exact API handoff.

### Why a const selector and not a new enum variant

`stack.rs:1384-1397` and `stack.rs:1439-1451` are exhaustive `match q.mask` arms. Adding a fifth/sixth enum variant makes that integrator-owned file fail to compile, and this follow-up explicitly forbids editing it. The selector encodes the same mode-7 semantics in an impossible `w = -1.0` value, so all existing matches (and all icon-AA / `path_coverage` tests) remain byte-identical. Integrator can promote it to a first-class variant after updating those two matches; the external spelling `GlyphMask::SkiaLcd16` stays the same.

---

## 2. Mode-7 shader math vs oracle (no shader change)

`python docs/skia-shader/verify_mode7_math.py` (log `tmp/mode7-math-verify.log`):

```text
LUT: 8 buckets x 256 coverages, max |shader-oracle| = 0 LSB
5/6/5 upscale x src alpha: 393216 cases, exact match (0/32 drift)
LCD16 min/max alpha rule: 4/4 boundary cases match oracle
VERDICT: shipped mode-7 shader math is mode-7 oracle-equivalent; no shader/DXBC edit needed
```

Checked: HLSL `skia_lcd16_coverages` (`shade.hlsli:103-113`) and WGSL mirror (`10_shade.wgsl.part:58-65`) reproduce `gpu_oracle.rs::upscale_31_to_32` / `skia_lcd_alpha_from_upscaled` / `skia_blend_lcd16` (`gpu_oracle.rs:438-488`) exactly; `skia_correcting_lut` (`shade.hlsli:80-99`, WGSL `:39-55`) reproduces `skia_build_correcting_lut` (`gpu_oracle.rs:345-376`) with contrast 0.5, gamma 0, sRGB transfer, including the contrast×`lin_dst` taper and crbug-141425 branch. Mode-7 branch (`shade.hlsli:378-392`, WGSL `:194-207`) applies one LUT per channel and sets `per_channel_rgb`, so the generic contrast/gamma block is skipped — no second gamma.

---

## 3. DXBC / hash proof

No shader source changed, so no rebuild was performed. Verification instead:

- `shader_sync_tests::committed_dxbc_matches_hlsl_sources ... ok`, `committed_nv12_dxbc_matches_hlsl_sources ... ok` (`tmp/mode7-vector-test.log`).
- 40 DXBC files present; SHA-256 set is **identical** to `docs/skia-shader/dxc_hashes.txt` (40/40, `tmp/mode7-dxc_hashes.txt`).
- `zephyra.PSMain.ps.bin`: 45156 B, SHA-256 `ED54C2D82C684D738396741E433E793F7666887EE861E2657E2D4F7377FAB22D`, MD5 `05ebe1943e96f4533362a8d23c9563af`.
- `zephyra.vs.bin`: SHA-256 `188046C20E18D2292BEAB35B73CBFBB28F12A69D74486FE262A27BDFAD2FE28E`.

---

## 4. Gates

| Gate | Result | log |
|---|---|---|
| vector `cargo fmt --all -- --check` | PASS (only pre-existing nightly `wrap_comments` warning) | — |
| vector `cargo clippy --workspace --all-targets -- -D warnings` | PASS | `tmp/mode7-vector-clippy.log` |
| vector `cargo test --workspace` | **687 passed / 0 failed / 1 ignored**; harnesses 27+62+20+35+6+109; both DXBC byte-match gates green | `tmp/mode7-vector-test.log` |
| vector `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps -p zephyra-vector` | PASS | `tmp/mode7-vector-doc.log` |
| core `cargo fmt --all -- --check` | PASS | `tmp/mode7-core-fmt.log` |
| core `cargo clippy --workspace --all-targets -- -D warnings` | PASS | `tmp/mode7-core-clippy.log` |
| core `cargo test --workspace` | **1850 passed / 0 failed** across 90 suites; d3d12 suite **61 passed / 0 failed / 1 ignored** | `tmp/mode7-core-test.log` |
| core `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --workspace` | PASS | `tmp/mode7-core-doc.log` |

Isolated targets `tmp/mode7-vector-target`, `tmp/mode7-core-target`; `CARGO_BUILD_JOBS=1`, `--offline`.

---

## 5. Exact handoff to integrator (`stack.rs`, not touched by me)

Public API to call: **`GlyphMask::SkiaLcd16`** (re-exported from `zephyra_core::paint` / `zephyra_fx::text`). It already returns `mode_code() == 7.0`, `w() == 0.0`, `embolden() == 0.0`. For a first-class variant, replace the const with `SkiaLcd16` in the enum and the three helper methods; nothing outside `stack.rs` needs to change.

Required `stack.rs` changes (line numbers from current source):

1. `:462` request an LCD mode instead of `MaskMode::Coverage` so `mask_options_for_size` yields `LcdRgb` (and explicitly choose `PixelGeometry::RgbH`; small/unknown geometry currently caps to Coverage — see `hinting.rs:975-1003`).
2. `:557-570` `generate_mask(..., MaskOptions { a8_from_lcd: false, fill: NonZero, .. })` so the scaler produces `Mask::Lcd16` (5/6/5 per-channel FIR) instead of `Mask::A8` (`(r+g+b)/3`). The LUT stays linear — mode 7 applies the single correcting LUT on GPU.
3. `:578-589` cache the `Mask::Lcd16` under `CacheMode::LcdRgb` (already possible via `cache_mode()`).
4. `:1327-1332` emit `mask: GlyphMask::SkiaLcd16` on the `is_skia` branch (bitmap glyphs stay `ColorRgba`).
5. `:1384-1397` add `GlyphMask::SkiaLcd16 => MaskMode::LcdRgb.code()` explicitly (the sentinel currently falls through to the `LcdMsdf { order: Rgb }` arm, which happens to give the right code 3, but make it explicit before promoting to a variant).
6. `:1439-1451` add `GlyphMask::SkiaLcd16 => q.mask` to the shadow-widening match.
7. After 5–6, delete the `w = -1.0` sentinel and `is_skia_lcd16()` and add a real `SkiaLcd16` enum variant. `quad.rs` needs no further change. The `ZEPHYRA_SKIA_MODE7=1` diagnostic override can then be removed.

**Do not ship mode 7 until 1–4 land.** The current atlas is A8; mode 7 on it is a solid-block render (§6).

---

## 6. Real MCP A/B (deployed binary, 1400×800, window 9, debug port 7920)

Built from `E:\zephyra-workspace\zephyra-gallery` with the required isolated command:

```text
cargo --config E:/zephyra-workspace/zephyra-gallery/.cargo/config.toml build --offline -p zephyra-gallery --bin gallery
```

- `Cargo.lock` unchanged (SHA-256 `19F7CF60C4543168EB3B72D0D5E3B467B2A8FED785C6DE4894AF8E46C2B98736` before and after).
- Fresh binary: 75,802,624 B, SHA-256 `00263F51F4CA90079F3FAE80773FA3F87A6C76E71B7E3127DB263C0EB50BD7D9`.
- Previous deployed backup: `tmp/mode7-gallery-prev.exe` (SHA-256 `094224BB70AFFB3186F29D8A1AFE326803903EBAB005D63090C39A7512739808`).
- Deployed `zephyra-gallery/target2/debug/gallery.exe`: SHA-256 `00263F51F4CA90079F3FAE80773FA3F87A6C76E71B7E3127DB263C0EB50BD7D9` — **byte-equal** to the fresh build.
- `verify_dxbc.py` on the deployed exe: **40/40 patched DXBC embedded**, local PSMain embedded, git PSMain absent (`tmp/mode7-dxbc-deployed.log`).

Captures (all `screenshot(repaint=true)`, real `zephyra mcp` JSON-RPC, `tmp/skia_mcp.py`):

| switch | page | PNG |
|---|---|---|
| OFF `ZEPHYRA_SKIA_TEXT=0` | home | `docs/skia-shader/mode7-off_home.png` (154,747 B) |
| ON `ZEPHYRA_SKIA_TEXT=1 ZEPHYRA_SKIA_MODE7=1` | home | `docs/skia-shader/mode7-on_home.png` (35,228 B) |
| OFF | allcontrols | `docs/skia-shader/mode7-off_allcontrols.png` (200,410 B) |
| ON | allcontrols | `docs/skia-shader/mode7-on_allcontrols.png` (41,867 B) |

Both ON PNGs were **read back** with the image reader. Glyph counters are gone; text is solid horizontal blocks with fragmentary strokes — exactly the A8-atlas-in-mode-7 signature.

Metrics (`ab_metrics.py`, bands: fringe ±1pp, runMean ≤3%, g95 ±0.05; log `tmp/mode7-metrics.log`):

| crop | A fringe% | B fringe% | Δfr | A runMean | B runMean | Δrun | A g95 | B g95 | Δg95 | verdict |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| top CJK title (home) | 8.53 | 0.09 | −8.44 | 2.917 | 18.932 | +549.0% | 0.675 | 0.501 | −0.174 | FAIL |
| Home heading | 12.26 | 8.42 | −3.84 | 3.356 | 22.175 | +560.8% | 0.700 | 0.516 | −0.184 | FAIL |
| WinUI Gallery title | 15.40 | 8.25 | −7.15 | 3.122 | 23.989 | +668.4% | 0.700 | 0.519 | −0.181 | FAIL |
| card title | 9.69 | 2.70 | −6.99 | 2.391 | 15.130 | +532.7% | 0.629 | 0.477 | −0.152 | FAIL |
| card body | 13.48 | 32.80 | +19.32 | 0.000 | 0.000 | — | 0.236 | 0.303 | +0.067 | FAIL |
| AC title | 12.20 | 7.96 | −4.24 | 3.134 | 22.040 | +603.3% | 0.706 | 0.546 | −0.160 | FAIL |
| AC subtitle | 10.14 | 0.00 | −10.14 | 3.452 | 20.558 | +495.5% | 0.693 | 0.502 | −0.192 | FAIL |
| AC card title | 6.04 | 2.07 | −3.96 | 2.220 | 15.607 | +603.2% | 0.624 | 0.924 | +0.301 | FAIL |
| AC card body | 14.50 | 29.61 | +15.11 | 1.000 | 1.818 | +81.8% | 0.219 | 0.241 | +0.022 | FAIL |

`measure_fontfix.py` on the home title: OFF `solid=8.07% core=12.87% gray=8.53% runMean=2.917 g95=0.675`; ON `solid=33.87% core=33.87% gray=0.09% runMean=18.932 g95=0.501` (`tmp/mode7-measure-*.log`). The apparent fringe% drop is not improvement — it is loss of anti-aliased edge pixels entirely.

**Comparison with §5.3 bands: every crop FAILS, by a much larger margin than the mode-6 A/B in `REPORT.md` §5.**

---

## 7. Ownership / process

Written by me: `zephyra-vector/src/paint.rs`, `zephyra-vector/src/render/quad.rs`, `zephyra-vector/docs/skia-shader/{MODE7_REPORT.md,verify_mode7_math.py,mode7-*.png}`, and `zephyra-gallery/target2/debug/gallery.exe` (deployment). Logs/temp: `tmp/mode7-*`.

Not written: `src/text/stack.rs`, `src/text/coverage_raster.rs`, `src/text/text_cache.rs`, `src/text/gpu_oracle.rs`, `src/text/mod.rs`, shaders or DXBC, ZephyraCore sources, gallery source, Cargo manifests/lock. No git init/commit. No mutation testing. `jobs=1`, isolated targets; all gallery processes I started were stopped by their own PIDs only (no global taskkill).
