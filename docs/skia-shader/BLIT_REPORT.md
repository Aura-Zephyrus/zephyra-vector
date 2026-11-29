# Skia integer LCD16 blit — 1:1 shader port, real A/B still gated by a stale destination copy

Date: 2026-11-27. No mutation testing, no `git init`/commit, jobs=1, isolated
targets, no global taskkill (every gallery process was stopped by its own PID).

---

## 0. Blunt verdict

**The shader now performs Skia's exact integer LCD16 blit** — the new mode-7
math is byte-identical to `SkBlitter_ARGB32.cpp:36-85` / `gpu_oracle.rs:438-488`
over **9,830,400 exhaustive cases** (all 65,536 5/6/5 words × 5 source colours ×
5 destinations × 6 alphas, 0 byte mismatches, including the Skia alpha formula;
on the pipeline's opaque text surface the emitted SrcOver alpha=1 equals Skia's
255). The second shader LUT is gone; the CPU stack supplies post-LUT 5/6/5 bytes.

**The real MCP A/B still FAILS the §5.3 bands against the Skia source-derived
reference.** On the pinned `"WinUI Gallery"` crop: fringe **30.33% vs 26.42%
(+3.91 pp)**, runMean **4.073 vs 3.032 (+34.3%)**, g95 **0.540 vs 0.522
(+0.018, PASS)**. The remaining error is **not** the shader blit: pixel-level
evidence shows `g_dst` at the text pixel contains the header/clear colour
`(21,28,39)` rather than the painted content background `(28,46,56)`. The
backend copies the destination **once at the start of the display-list range**
(`ZephyraCore/zephyra-base/zephyra-winit-d3d12/src/renderer.rs:3535-3542`,
D3D11 `.../zephyra-winit/src/renderer.rs:1573-1577`), before the background
command in that range has been drawn. Fixing that copy timing belongs to the
renderer owner (other repo, forbidden here). No PASS is claimed.

---

## 1. Shader changes (file:line)

| file:line | change | Skia citation |
|---|---|---|
| `shaders/hlsl/shade.hlsli:101-141` | Replaced the old float `skia_lcd16_coverages` with integer helpers: `skia_unorm8_to_byte`, `skia_upscale_31_to_32` (`v + (v>>4)`), `skia_blend_32` (`dst + ((src-dst)*scale >> 5)`, written as `floor(x/32)` so negative products keep C++ arithmetic-shift semantics), `skia_lcd16_scales` (5/6/5 → 0..32 → ×`srcA256` → `>>8`; green = 6-bit `>>1`). | `SkBlitter_ARGB32.cpp:36-46,57-69`; oracle `src/text/gpu_oracle.rs:438-461,463-488` |
| `shaders/hlsl/shade.hlsli:404-436` | Mode-7 branch: **removed both `skia_correcting_lut` calls**; decode source bytes from the premultiplied vertex colour; `g_dst.Load(int3(int2(i.clip.xy),0))` for an exact UNORM8 destination byte; per-channel `blend_32(src, dst, scale)`; min/max alpha rule `(srcA256-1) < dstA`; returns the **final RGB** with `alpha=1` so the fixed SrcOver writes it verbatim (opaque destination ⇒ Skia's `final_a == 255`). `final_a` is computed at `:435` for parity documentation. | `SkBlitter_ARGB32.cpp:48-85` (`:76-79` skbug 40037823); oracle `gpu_oracle.rs:463-488`; vertex premultiplication `src/render/quad.rs:670-671` |
| `shaders/wgsl/10_shade.wgsl.part:57-81` | WGSL mirror of all four integer helpers (`vec3i` scales). | same |
| `shaders/wgsl/10_shade.wgsl.part:213-230` | Mode-7 mirror: no second LUT, `textureLoad(g_dst, vec2i(i.clip.xy), 0)`, per-channel integer blend, min/max alpha, final RGB + alpha 1. | same |

Modes 0–6, NV12 variants and all non-text branches are source-identical except
for the added unused helper functions; their **runtime** output is unchanged
(the only behavioural change is the mode-7 branch). `ZEPHYRA_SKIA_TEXT` still
defaults to 0. `skia_correcting_lut` is retained unchanged for mode 6 only.

One necessary wiring change outside the shader ownership (one predicate, no
renderer/core edit): `zephyra-vector/src/paint.rs:736-743` now includes
`GlyphMask::SkiaLcd16` in `range_has_lcd_text`, so all three GPU backends bind
the `g_dst` copy for mode-7 glyphs. Without it the new blit would read the
atlas instead of the destination. This is the **vector** paint.rs (type owner),
not the forbidden `ZephyraCore` paint.rs.

### Mathematical proof

`tmp/blit-rework-backup/blit_oracle_check.rs` includes the pinned oracle and
reproduces the shipped HLSL/WGSL integer path, including the atlas 5-bit round
trip (`src/text/text_cache.rs:1735-1744`, `coverage_raster.rs:442-454`):

```text
atlas 5-bit round trip: 32/32 exact
shader vs Skia oracle: 9830400 cases, 0 byte mismatches
```

The harness `tests/skia_reference_harness.rs` stays **66 passed / 0 failed**,
including `fir_stage_is_byte_identical_to_ported_rasterizer` (5/5 rows) and
`lut_order_changes_mask_bytes` (max 73/255). The CPU LUT-before-565 packing is
owned/landed by the stack agent (`src/text/stack.rs:283-308,467-518`).

---

## 2. DXBC rebuild + hash proof

Rebuilt with `powershell -File E:\zephyra-workspace\tmp\text-compare\rebuild_dxbc.ps1`
(fxc 10.0.26100.0): `VSMain done`, `PS variants recompiled: 39` → 40/40 files.

- `docs/skia-shader/dxc_hashes.txt` updated to the new 40-file list
  (SHA-256 of the list file itself: `4883D453A6F4E2673F42264DB1DCB323B80F28D6FA06F25259AFA20EB72E4AAE`).
- Verification after update: **40 list entries / 0 hash mismatches**.
- Both byte-match gates green: `shader_sync_tests::committed_dxbc_matches_hlsl_sources ... ok`,
  `committed_nv12_dxbc_matches_hlsl_sources ... ok`.
- `zephyra.PSMain.ps.bin`: 44,068 B, SHA-256
  `FEC64BFF0D9920BB16E72A2B3C3F81D7716025C7E02085A9A654C7A12FB31A8E`
  (was `ED54C2D82C684D738396741E433E793F7666887EE861E2657E2D4F7377FAB22D`).
- `zephyra.vs.bin`: unchanged (`188046C20E18D2292BEAB35B73CBFBB28F12A69D74486FE262A27BDFAD2FE28E`).

**Exactly 30 of 40 DXBC changed** (all PS variants compiling `shade.hlsli`);
the 10 unchanged files are `zephyra.vs.bin`, `PSBackdropBlur`, `PSBlurH`,
`PSBlurV`, `PSComposite`, `PSHighlight`, `PSHollowShadow`, `PSInnerShadow`,
`PSLens`, `PSRefraction`. Changed files:

```text
zephyra.PSColor.ps.bin                 zephyra.PSColorNv12.ps.bin
zephyra.PSColorBurn.ps.bin             zephyra.PSColorBurnNv12.ps.bin
zephyra.PSColorDodge.ps.bin            zephyra.PSColorDodgeNv12.ps.bin
zephyra.PSDarken.ps.bin                zephyra.PSDarkenNv12.ps.bin
zephyra.PSDifference.ps.bin            zephyra.PSDifferenceNv12.ps.bin
zephyra.PSExclusion.ps.bin             zephyra.PSExclusionNv12.ps.bin
zephyra.PSHardLight.ps.bin             zephyra.PSHardLightNv12.ps.bin
zephyra.PSHue.ps.bin                   zephyra.PSHueNv12.ps.bin
zephyra.PSLighten.ps.bin               zephyra.PSLightenNv12.ps.bin
zephyra.PSLuminosity.ps.bin            zephyra.PSLuminosityNv12.ps.bin
zephyra.PSMain.ps.bin                  zephyra.PSMainNv12.ps.bin
zephyra.PSMultiply.ps.bin              zephyra.PSMultiplyNv12.ps.bin
zephyra.PSOverlay.ps.bin               zephyra.PSOverlayNv12.ps.bin
zephyra.PSSaturation.ps.bin            zephyra.PSSaturationNv12.ps.bin
zephyra.PSSoftLight.ps.bin             zephyra.PSSoftLightNv12.ps.bin
```

Full old→new SHA-256 pairs are preserved in
`tmp/blit-rework-backup/dxbc_hashes.txt.bak` and
`tmp/blit-rework-backup/dxbc_hashes_new.txt`.

---

## 3. Gates

| Gate | Result | log |
|---|---|---|
| vector `cargo fmt --all -- --check` | PASS (only the pre-existing nightly `wrap_comments` warning) | `tmp/blit-rework-vector-fmt.log` |
| vector `cargo clippy --workspace --all-targets -- -D warnings` | PASS | `tmp/blit-rework-vector-clippy.log` |
| vector `cargo test --workspace` | **all suites 0 failed**: lib 687 passed/1 ignored; harnesses 27 + 62 + 20 + 35 + 6 + 66 + 109 passed | `tmp/blit-rework-vector-test.log` |
| vector `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps -p zephyra-vector` | PASS | `tmp/blit-rework-vector-doc.log` |
| core `cargo fmt --all -- --check` | PASS | `tmp/blit-rework-core-fmt.log` |
| core `cargo clippy --workspace --all-targets -- -D warnings` | PASS (after unrelated in-flight core edits settled; earlier transient failures in `zephyra-app-config` / `zephyra-core/frame.rs` were not mine) | `tmp/blit-rework-core-clippy5.log` |
| core `cargo test --workspace` | PASS (92 suites; 0 failures) | `tmp/blit-rework-core-test2.log` |
| core `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --workspace` | PASS | `tmp/blit-rework-core-doc.log` |
| DXBC | 40/40 rebuilt, both byte-match gates green, 40/40 hash list match | `tmp/blit-rework-vector-test.log` |

`CARGO_TARGET_DIR=tmp/blit-rework-{vector,core}-target`, `CARGO_BUILD_JOBS=1`,
`--offline`. Core was re-run only because I touched vector `paint.rs`.

---

## 4. Gallery deployment

```text
cargo --config E:/zephyra-workspace/zephyra-gallery/.cargo/config.toml build --offline -p zephyra-gallery --bin gallery
```

FROM `E:\zephyra-workspace\zephyra-gallery`, `CARGO_TARGET_DIR=target2`,
`CARGO_BUILD_JOBS=1`; finished in 46m41s. No `Cargo.lock` change
(SHA-256 `19F7CF60C4543168EB3B72D0D5E3B467B2A8FED785C6DE4894AF8E46C2B98736`).

- Previous deployed binary backed up: `tmp/blit-rework-backup/gallery_prev.exe`
  (SHA-256 `8440B1CFBD5E5941A3EAF2770BD12C470EEF1F42AD76B3C1580E4925DDC22A11`).
- Fresh binary copied to `tmp/blit-rework-backup/gallery_new.exe` and back onto
  `target2/debug/gallery.exe`; **byte-identical** (deployed SHA-256
  `3F41924BE85854DF419911A71F385D46D22A96773807B87EEED948E52CC89322`,
  76,045,312 B).
- `python scripts/verify_dxbc.py <deployed.exe>`: **40/40 patched DXBC embedded**,
  local PSMain embedded, git PSMain absent (`tmp/blit-rework-dxbc-deployed.log`).

---

## 5. Real MCP A/B (read back, not inferred)

Captured with the real `zephyra mcp` JSON-RPC bridge,
`screenshot(repaint=true)`, 1400×800, window 9, isolated debug ports
8410/8430/8450/8470; each process stopped by its own PID. All four PNGs were
read back and visually inspected: text is fully rendered, no solid blocks.

| switch | route | PNG | bytes | SHA-256 |
|---|---|---|---:|---|
| ON `ZEPHYRA_SKIA_TEXT=1` | home | `docs/skia-shader/blit-on_home.png` | 171,744 | `C6C54BFFC2F36A1E5E4E0256BEE7B2BD0DAC444E44AADD4A14E6DCEC0E6430D4` |
| ON | allcontrols | `docs/skia-shader/blit-on_allcontrols.png` | 225,632 | `5A6B52305669F98499E44DD41B523F81C27D2E4DF63FD16DC7D714568D734B3A` |
| OFF | home | `docs/skia-shader/blit-off_home.png` | 154,736 | `534943D63345359FC005DC7D03EC6B03D3F8381B7B49EE85E372C33AE674473F` |
| OFF | allcontrols | `docs/skia-shader/blit-off_allcontrols.png` | 200,401 | `F06236C8F5AEE3800765022AA4764F0FFC18D2AD66E9CB4AD60DAB4F5E8DCB93` |

### 5.1 New ON vs the Skia source-derived reference (same crop definitions)

Reference is the harness `reference_vs_our_shader_on_wingallery` output for
`"WinUI Gallery"` @16 px, MiSans-Regular pinned bytes, kNone, phase 0, RGB LCD,
contrast 0.5/gamma 0, `src=(231,240,244)`, `dst=PAGE_BG=(28,46,56)`
(`src/text/skia_ref/{conditions,mask,raster,metrics}.rs`, harness 66/66).
Bands: fringe ±1 pp, runMean ≤3%, g95 ±0.05.

| crop | NEW ON fringe | Skia-ref fringe | Δfr | NEW ON runMean | Skia-ref runMean | Δrun | NEW ON g95 | Skia-ref g95 | Δg95 | verdict |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| WinUI Gallery title (16 px, `(288,170,220,28)`) | 30.33 | 26.42 | **+3.91** | 4.073 | 3.032 | **+34.3%** | 0.540 | 0.522 | +0.018 | **FAIL** (fringe, run) |
| top CJK title `(4,6,150,40)` | 15.91 | not byte-exact here (synthetic bold outside reference scope) | — | 3.699 | — | — | 0.553 | — | — | unproven |
| all other crops | see §5.2 | no source-derived reference for those strings/sizes in harness | — | — | — | — | — | — | — | unproven |

### 5.2 OFF → NEW ON (`docs/skia-shader/ab_metrics.py`, `tmp/text-compare/compare_all.py` cross-check)

| crop | OFF fr% | NEW ON fr% | Δfr | OFF run | NEW ON run | Δrun | OFF g95 | NEW ON g95 | Δg95 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| top CJK title | 8.53 | 15.91 | +7.38 | 2.917 | 3.699 | +26.8% | 0.675 | 0.553 | −0.122 |
| Home heading | 12.26 | 26.02 | +13.76 | 3.356 | 4.131 | +23.1% | 0.700 | 0.562 | −0.138 |
| WinUI Gallery title | 15.40 | 30.33 | +14.93 | 3.122 | 4.073 | +30.5% | 0.700 | 0.540 | −0.160 |
| card title | 9.69 | 15.20 | +5.51 | 2.391 | 2.867 | +19.9% | 0.629 | 0.541 | −0.088 |
| card body | 13.48 | 17.93 | +4.45 | 0.000 | 0.000 | — | 0.236 | 0.233 | −0.003 |
| AC title | 12.20 | 27.24 | +15.04 | 3.134 | 3.920 | +25.1% | 0.706 | 0.547 | −0.159 |
| AC subtitle | 10.14 | 32.89 | +22.76 | 3.452 | 4.353 | +26.1% | 0.693 | 0.563 | −0.131 |
| AC card title | 6.04 | 10.23 | +4.19 | 2.220 | 3.029 | +36.5% | 0.624 | 0.558 | −0.066 |
| AC card body | 14.50 | 17.71 | +3.21 | 1.000 | 1.000 | — | 0.219 | 0.223 | +0.003 |

`compare_all.analyse` on the same title crop reproduces the new numbers exactly
(`gray=30.33%`, `runMean=4.0728`, `g95=0.54015`, `mass=0.2802`;
`tmp/blit-rework-compare-all.log`). `measure_fontfix.py` is **not present** in
this checkout; `ab_metrics.py` is the pinned metric implementation it was
reported against (`docs/skia-shader/ab_metrics.py:1-5`).

### 5.3 Exact remaining delta and owner

Inside the title crop the new build produces pixels such as `(21,28,61)` and
`(21,28,76)`: R/G equal the **header/clear colour** `(21,28,39)`, not the
painted page background `(28,46,56)`, while B is lifted by the LCD blue scale.
With the same FIR/LUT input the shader reproduces Skia byte-for-byte (§1), so
this can only be the destination value fed to it. The backend takes the LCD
destination copy once per display-list range before the range is replayed:

- D3D12 `zephyra-base/zephyra-winit-d3d12/src/renderer.rs:3535-3542`
- D3D11 `zephyra-base/zephyra-winit/src/renderer.rs:1573-1577`

and binds it at `renderer.rs:3796-3797` (D3D12). A background command later in
that range overwrites the page area, but the copy is not refreshed before the
glyph draw. **Owner: GPU backend renderer maintainer (other repo, forbidden
for this subagent).** Required fix: refresh/copy the destination immediately
before the first LCD glyph run, or split the range so the background command is
in an earlier range. Then re-run §5.1; only then can a PASS be claimed.

---

## 6. Ownership / files written

Written: `shaders/hlsl/shade.hlsli`, `shaders/wgsl/10_shade.wgsl.part`,
`shaders/dxbc/*.bin` (40), `docs/skia-shader/dxc_hashes.txt`,
`docs/skia-shader/blit-*.png` (4), `docs/skia-shader/BLIT_REPORT.md`,
`src/paint.rs` (one-line `range_has_lcd_text` predicate — vector type owner),
`target2/debug/gallery.exe` (deployment). Temp/proof scripts and logs in `tmp/`.

Not written: `src/text/stack.rs` (other agent; CPU LUT already landed),
`text_cache.rs`, `coverage_raster.rs`, `gpu_oracle.rs`, `skia_ref/*`, tests,
ZephyraCore sources, gallery source, `Cargo.toml`/`Cargo.lock`, other repos.
No global taskkill. No `git init`/commit.
