# R5 — closing the remaining CJK text-parity gap

Status: complete. Real-machine before/after screenshot capture and the same CLI
metrics are in `E:\zephyra-workspace\tmp\text-compare\parity_table.py` (outside the repo).

## Real screenshot metrics (1400×800 gallery, 15px CJK, crop 288,136,309,20)

| capture | mass | runMean | 1px runs | gray fringe |
|---|---|---|---|---|
| BEFORE (post-first-fix baseline, real screenshot) | 0.2513 | 2.390 | 48.43% | 11.27% |
| AFTER (R5, real screenshot) | 0.3114 | **3.080** | **29.99%** | 10.06% |
| Edge headless, NotoSansSC-VF wght 700 (fresh capture) | 0.2936 | 3.094 | 27.91% | 26.36% |

runMean gap to Edge: −22.8% → **−0.5%**. Mass is ~6% above Edge (different
rasterizer: single MSDF + SDF smoothstep vs ClearType); gray fringe is lower
because this architecture has no per-subpixel phase masks.

## 1. Font weight decision

- The app's actual CJK asset is `E:\zephyra-workspace\zephyra-gallery\fonts\MiSans-Regular.ttf`
  (embedded by the gallery binary and selected through `ZEPHYRA_FONT`; `zephyra-fx`
  re-exports this crate's `from_system_font`). `MiSans-Regular.ttf` is **static**:
  its sfnt table directory has **no `fvar`**, so `TextStyle::variations` / `wght`
  is silently ignored (verified by parsing the font bytes).
- A variable Noto Sans SC VF asset exists at
  `E:\zephyra-workspace\zephyra-richtext\assets\fonts\NotoSansSC-VF.ttf`
  (`fvar wght 100..900`, default 100). It lives in **another repo**; per task
  ownership it was not copied here. Fresh headless Edge measurements with it
  (`tmp\text-compare\parity_edge_weight.png`, 15px, same Chinese sentence):
  wght 600 → runMean 2.767, wght 700 → 3.094, 1px 27.9%.
- Therefore the bolder instance is **derived from the existing asset** inside this
  crate, with existing dependencies only: `src/text/synthetic_bold.rs` expands every
  CJK outline along its outward normals by a few 128px-tier pixels, re-rasterizes
  coverage with nonzero winding and rebuilds the MSDF segments from the same offset
  contours. `FontSet` (the engine the host actually uses via `zephyra-fx`)
  delegates both `set_synthetic_bold` and `is_cjk` to its slots, so the path is
  live in the real app. Latin and non-CJK glyphs are untouched. This is a real
  geometric weight increase, not a threshold trick; no font asset, shader,
  vertex layout, or GPU API changed.
- `SMALL_TEXT_EMBOLDEN` was lowered 0.45 → 0.25 (`src/text/stack.rs`) so the
  SDF-space compensation does not overload ink once the stems are geometrically
  wider. 17–24px CJK gets a 1px outline expansion; ≤16px gets **1.8px**.
  Real-capture sweep: d=0 → runMean 2.235; d=1.8 → 3.080; d=2 → 3.152;
  d=5 → 4.576 with collapsed counters, so 1.8 is the measured optimum.

## 2. Atlas cache correctness

`GlyphAtlas` keys are `(font, glyph, px)` and 15px/20px share the 128px tier,
so a bold and a regular mask of the same glyph would collide. `stack.rs` now
uses `BOLD_FLAG` (bit 31, never used by real tiers) in the atlas key for CJK
glyphs whose display size is within the synthetic-bold range; the flag is
masked before calling `rasterize` and before computing `base_px`.

## 3. Other quick wins

- `sdf::from_coverage`: AA texels (`0 < coverage < 255`) now place the zero
  crossing at `coverage/255 - 0.5` texels (Skia `found_edge`), instead of the
  binary 128 threshold. Atlas-only; the pinned `0.25*fwidth` and
  `TEXT_CONTRAST=1.0` shader gates are unchanged.
- `core::CornerRadius::scaled_to_fit` implements CSS overlapping-curves radius
  scaling (Skia `SkRRect::scaleRadii`); wired into quad/image vertex emission.
- `filter::BlendMode::should_pre_scale_coverage` ports
  `SkBlendMode_ShouldPreScaleCoverage` exactly (RGB-coverage and grayscale
  variants), exposed as a query for hosts; no shader change.
- `g_dst` freshness remains a documented correctness precondition in
  `paint.rs::range_has_lcd_text`; no change.

## 4. Validation

All checks were executed with isolated `CARGO_TARGET_DIR` values to avoid the
shared workspace lock:

- `cargo test --offline -p zephyra-vector` → 410 + 20 + 35 + 6 passed, 1 ignored
  when this round's text changes landed (baseline 464/1 + 7 new tests). A
  concurrent GPU WP2 agent added pipeline-cache tests to `src/shaders.rs` in the
  same working tree; the final re-run is 421 + 20 + 35 + 6 passed, 1 ignored.
  Both DXBC byte-match gates green in both runs.
- `cargo fmt --check` → 0; `cargo clippy --offline -p zephyra-vector --all-targets
  -- -D warnings` → 0.
- `cargo doc --offline --no-deps -p zephyra-vector` → exit 0; the broken
  `super::SDF_BASE_PX` link is fixed; 22 pre-existing warnings remain (no new one).

## 5. Unrelated zephyra-core test failure (proven pre-existing)

`zephyra-core/tests/atlas_eviction_paint_tests.rs::all_text_quads_share_final_revision_after_eviction`
fails identically (`[0,64,144,224,304,384]`) with (a) current vector and
(b) a pristine `HEAD` clone of vector — so it is not caused by these edits.
Root cause: the test still assumes the old 64px SDF tier (`padded 32×32`,
"224² ≈ 49 glyphs"). Since R1 the minimum tier is 128 (`padded 48×48`),
so 224² holds only ~21 glyphs; the test asks for 40, i.e. eviction every pass.
Proven by changing **only** the test's atlas side 224 → 384 in a temporary
clone of zephyra-core: 5/5 tests pass, including `all_text_quads_share_final_revision_after_eviction`.
Owner: `zephyra-core` test file (line ~147 and stale comment at 145–146).
No `zephyra-core` file was edited in this repo.
