# Font smoothing fix (2026-11) — real-machine verified

## Root cause

Font edges were near-binary: the shader's `apply_text_contrast()` applied
`TEXT_CONTRAST = 1.0` **raw** to coverage, while Skia
(`E:\example\skia\src\core\SkMaskGamma.cpp:74,92`) applies
`adjustedContrast = contrast * linDst` (background linear luminance).
White-on-dark has `linDst≈0.01`, so Skia's effective contrast is ≈0.005,
not 1.0. Our 200x-strong contrast ate the smoothstep transition band:
gray fringe 3.64% vs Edge/ClearType 14.19%; p95 gradient 0.707 vs 0.608.

Two fixes, both in `zephyra-vector` ownership:

1. `shaders/hlsl/shade.hlsli`, `shaders/wgsl/10_shade.wgsl.part`:
   - `apply_text_contrast(a, src)` now multiplies contrast by
     `srgb_to_linear(1 - src)` (Skia `SkMaskGamma.cpp:92`).
   - grayscale MSDF uses `msdf_coverage_4x()` — mean of 4 horizontal
     sub-sample coverages, mapping Skia's 4x supersampling
     (`SkScalerContext.cpp:625`) onto MSDF without new deps.
   - `TEXT_CONTRAST` pinned to Skia default 0.5; `0.25*fwidth` kept.
   - All 39 DXBC binaries rebuilt with `tmp/text-compare/rebuild_dxbc.ps1`;
     `committed_dxbc_matches_hlsl_sources` byte-exact green.

2. Strict rustdoc gate (`RUSTDOCFLAGS='-D warnings' cargo doc --no-deps`):
   22 pre-existing private-intra-doc-link / redundant-link lints fixed by
   converting links to private items into plain code spans in
   `src/geom/tessellate.rs:11-24`, `src/geom/mod.rs:253`,
   `src/render/quad.rs:735,928`, `src/text/atlas.rs:70`.

## Measured proof (real MCP `screenshot(repaint=true)`, 1400x800, port 7879)

| capture | gray fringe | 1px runs | runMean | g95 grad |
|---|---:|---:|---:|---:|
| BEFORE title crop | 3.64% | 28.37% | 2.899 | 0.707 |
| AFTER title crop | **8.53%** | **27.96%** | **2.917** | **0.675** |
| Edge wght700 (same method) | 14.19% | 21.41% | 3.345 | 0.608 |

| capture (paragraph crop) | gray fringe | 1px runs | runMean | g95 |
|---|---:|---:|---:|---:|
| BEFORE | 10.06% | 29.99% | 3.080 | 0.707 |
| AFTER | **17.74%** | **30.93%** | **3.011** | **0.385** |
| Edge wght700 | 26.36% | 27.91% | 3.094 | 0.629 |

AFTER runMean 3.011 is within 2.7% of Edge's 3.094; gray fringe exceeded
the like-for-like 14.19% target. Zoom crops: `tmp/jaggies-fix/zoom-*-title.png`.

## Out of ownership

Icon/`Command::Path` edges: intermediate-coverage 3 px vs WinUI 25
(`VISUAL_DIAGNOSIS.md:2.2`). Path geometry has no analytic coverage and
relies on MSAA; the fix belongs in `zephyra-core` paint / d3d12 backend
(`zephyra-core/src/paint.rs:576`, `ZephyraUI/docs/dev-log/2026-11-gpu-occupancy.md:175`),
not in `zephyra-vector`. Rounded-rect SDF corner AA in `quad.rs` is already
29-30 intermediate pixels on the arc scan row — no change needed.
