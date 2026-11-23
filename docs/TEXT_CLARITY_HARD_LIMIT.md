# Edge-level CJK text clarity: definitive architectural hard limit (R4)

**Verdict: Edge parity is not achievable within the current `zephyra-vector` text
architecture. R4 did not implement a hinting path and claims no visual improvement.**
This document records the evidence, the rejected architectural attempt, and the
achievable ceiling. It is written so a future round does not repeat R1–R4.

## 0. What R4 was asked to do and what it found

R4 attempted the architectural change that R3 identified as the only real path to
Edge-level stem sharpness: a hinting rasterizer plus a per-subpixel mask cache. The
Stage A feasibility gate was executed first, as required. **All three gates are hard
blockers**, so per the task's own rule (`DO NOT force it — go to Stage C`) no Stage B
implementation was attempted. No source, shader, dependency, or test file was changed;
only this document was added.

## 1. Stage A, gate A1 — dependency policy: HARD BLOCKER

The crate's dependency rule is not informal; it is a documented, test-enforced gate.
A workspace-wide search for `REWRITE.md` / `DEPENDENC*.md` / `*POLICY*.md` found
no `REWRITE.md` and no dedicated dependency-policy document (only unrelated camera
and eviction-policy API pages); the governing documents are the crate manifest,
its README, and the parity checklist:

- `zephyra-vector/Cargo.toml:13-18` (verbatim):
  `门禁：cargo tree -p zephyra-vector --depth 1 只能出现下列纯 Rust 依赖：
  ab_glyph（字形栅格）、rustybuzz（GSUB/GPOS 整形）、unicode-*（BiDi/字素簇/断行/script）、
  bytemuck。全部无系统库依赖。`
  ("Gate: only the following pure-Rust dependencies may appear ... all without
  system-library dependencies.")
- `zephyra-vector/README.md:5`: "本库不依赖任何 workspace 内的 crate，也不依赖系统库；
  依赖仅为 `ab_glyph`、`rustybuzz`、`bytemuck` 与 `unicode-*` 四个纯 Rust crate。"
- `zephyra-vector/SKIA_PARITY_CHECKLIST.md:12`: "不引入新的系统依赖 / Cargo 依赖
  （vector 严格依赖门禁）" ("Do not introduce new system or Cargo dependencies").

Verified gate output (R4):

```
$ cargo tree --offline -p zephyra-vector --depth 1
zephyra-vector v0.1.0
├── ab_glyph v0.2.32
├── bytemuck v1.25.2
├── rustybuzz v0.20.1
├── unicode-bidi v0.3.18
├── unicode-linebreak v0.1.5
├── unicode-script v0.5.9
└── unicode-segmentation v1.13.3
```

`freetype-rs` is an FFI wrapper over a **native** FreeType library, so it violates
"no system-library dependencies" and "no new Cargo dependencies" simultaneously.
A pure-Rust auto-hinter crate would still violate "no new Cargo dependencies".
Inspection of the local cargo registry cache found **no** hinting or auto-hinting
crate at all: only `ab_glyph 0.2.32`, `ab_glyph_rasterizer 0.1.10`,
`ttf-parser 0.25.1`, `read-fonts 0.35/0.37`, `skrifa 0.37/0.40`,
`fontdue 0.9.5`, `fontdb 0.23.0` — none of these implements TrueType hinting or
an auto-hinter. Offline builds are therefore impossible for any hinting crate, and
online acquisition would itself breach the gate.

## 2. Stage A, gate A2 — native FreeType availability: HARD BLOCKER

Host checks performed on this Windows machine:

| Check | Result |
|---|---|
| `where freetype` | not found |
| `where freetype6.dll` | not found |
| `where vcpkg` | not found |
| `VCPKG_ROOT` | unset |
| `C:\vcpkg`, `C:\tools\vcpkg`, `C:\Program Files\vcpkg` | absent |
| `C:\Program Files\freetype`, `C:\msys64` | absent |
| `C:\Windows\System32\freetype6.dll`, `SysWOW64\freetype6.dll` | absent |
| `pkg-config --modversion freetype2` | `pkg-config` not installed |

There is no linkable FreeType binary, and obtaining one would require a system-level
install that is both forbidden by the dependency policy and incompatible with the
crate's pure-Rust, cross-platform contract (`README.md:5`,
`ZephyraCore/docs/CROSS_PLATFORM_STATUS.md`).

## 3. Stage A, gate A3 — atlas key / memory / eviction blast radius: HARD BLOCKER

Current design, from `src/text/atlas.rs`:

- Key is `(font_id, glyph_id, px_size)` — `atlas.rs:93-118`. `px_size` is the **SDF
  base tier** (128 by default, `src/text/sdf.rs:19,27`), not the display size
  (`src/text/mod.rs:175-182`). One mask per glyph serves every display size.
- `ATLAS_SIZE = 2048`, RGBA8 ⇒ 16 MiB — `atlas.rs:80-85`. The same comment states
  the budget explicitly: at 128px tier a CJK glyph with padding is ~144px, so
  1K² held ~49 glyphs and 2048² holds ~196. R1 raised the atlas to 2048 precisely
  to stop a settings window from forcing per-frame eviction.
- Eviction is destructive: `LruEviction` repacks the whole atlas, **all survivor
  UVs change**, `revision` advances and the host re-uploads the full texture
  (`atlas.rs:196-200`, `428-452`, `535-539`, `810-818`). The docs call steady-state
  eviction "a clear performance pitfall" and require it to be zero.

Cost of the proposed key `(font, glyph, px_size, subpixel_x, subpixel_y)`:

- 4×4 = **16× masks per glyph** ⇒ steady-state capacity falls from ~196 to
  **~12 glyphs** — below the ~49 that 1K² held *before* R1. A single settings
  popup (dozens of CJK glyphs × 16 phases) would thrash every frame: full repack,
  full 16 MiB re-upload, and globally invalidated UVs. This reintroduces exactly
  the failure R1 fixed. An X-only 4× variant gives ~49 glyphs, still below R1's
  steady state. Adding display-size rasterization removes tier sharing entirely,
  multiplying entries again by the number of distinct display sizes.
- Display-size masks break pinned test contracts:
  - `tests/unit/render/text_tests.rs:211-234`
    `one_sdf_bitmap_serves_every_display_size`: 12px and 36px must share **one**
    bitmap; quads scale linearly.
  - `tests/unit/migrated_text_roundtrip.rs:74-108`
    `glyphs_line_up_from_rasterization_through_sampling`: hardcodes
    `tier = sdf_tier(display)`, `scale = display / tier` and asserts UV-derived
    pixel size equals `dst` size. With `base_px = display` this identity fails.
  - `tests/unit/migrated_text_roundtrip.rs:223-251`
    `vertex_uv_matches_atlas_entry_verbatim`: R3's geometric stem-snap experiment
    already broke this (coverage/SDF/UV desync) and was fully reverted.

## 4. Why the architecture cannot express hinting even with an in-house rasterizer

Even setting aside gates A1–A2, a hand-written auto-hinter would not reach parity:

1. **No hint data to interpret.** R4 re-verified this directly on both local
   copies (`zephyra-gallery/fonts/MiSans-Regular.ttf` and
   `zephyra-probes/text/text-lab/fonts/MiSans-Regular.ttf`, identical results)
   by parsing the sfnt table directory, `maxp`, `loca` and every `glyf` header:
   `fpgm` **absent**, `cvt ` **absent**, `prep` present at **8 bytes**,
   `numGlyphs = 29601`, **0/29601 glyphs with instructions** (29567 non-empty,
   all simple). A bytecode interpreter is therefore useless — an **auto-hinter**
   would be required. (`gasp` is present, 16 bytes, but supplies no outlines.)
2. **No hinting in the current rasterizer.** `ab_glyph 0.2.32` source contains zero
   occurrences of `hint`, `fpgm`, `prep`, or `cvt`; its pipeline is linear scale →
   outline → rasterize. There are no hint flags to set.
3. **The decisive phase is invisible to rasterization.** Edge-style snapping
   depends on the per-occurrence fractional `baseline_x` at which the GPU places
   the quad. The atlas stores **one mask per key**; rasterization never sees that
   phase. A single snapped mask cannot make one occurrence's stem crisp and
   another's gray — that requires a distinct rasterized mask per 1/4px phase.
4. **What Skia/DirectWrite do differently** (verified in this session from the
   local reference checkout, not assumed):
   - `E:\example\skia\src\core\SkGlyph.h:44-73`:
     `SkPackedGlyphID` = 16-bit glyph id + **2-bit subpixel X + 2-bit subpixel Y**;
     `kSubpixelRound = 1/8`.
   - `E:\example\skia\src\core\SkScalerContext.h:259-274`: explicit
     `kSubpixelPositioning_Flag (0x0010)`, `kForceAutohinting_Flag (0x0020)`,
     `kHinting_Shift = 7` with two hinting bits.
   - The packed ID and flags above are R4-verified source facts; R3 additionally
     traced Skia's rasterization path to a separate mask per 1/4px phase at
     **display size**. DirectWrite uses the same class of subpixel-positioned,
     hinted glyph-bitmap selection. Both own their rasterizer and can afford
     per-phase caches; `zephyra-vector` owns neither under its dependency and
     atlas budgets.

## 5. Quantitative record (prior rounds; R4 re-measured no pixels)

- **R1** (prior-round report): fixed a real atlas-overflow crash; raised SDF tier
  and atlas to 128/2048; added embolden.
- **R2** (pinned in this repo): `tests/unit/shader_sync_tests.rs:119-149` records
  AA half-width `0.4 → 0.25`, gray-halo rate `0.0716 → 0.0664` (−0.0052 absolute,
  −7.3% relative), p95 edge gradient `127 → 130`, `TEXT_CONTRAST 0.5 → 1.0`. The
  test forbids reverting either value.
- **R3** (prior-round report): true hinting proved infeasible in the current
  architecture; normalized edge steepness `0.86` vs Edge `0.87`; the geometric
  stem-snap experiment broke `vertex_uv_matches_atlas_entry_verbatim` and was
  reverted; 464 tests green.
- **R4** (this round, actually executed): `cargo test --offline -p zephyra-vector`
  in an isolated target dir → **464 passed, 1 ignored** (403 unit + 20 + 35 + 6
  integration; 0 failed). `cargo tree` gate unchanged. `Cargo.toml` verified
  byte-identical to a pristine reference copy (SHA-256 match).

## 6. Achievable ceiling — honest statement

Crash-free rendering, halo `0.0716 → 0.0664` (−7%), and normalized steepness
`0.86` vs Edge `0.87` **are the achievable ceiling for this architecture**. There
is no configuration-only, shader-only, or embolden-only change that closes the
remaining gap.

Edge parity requires a **rasterizer + cache architecture swap**: a permitted
hinting rasterizer (auto-hinter), a subpixel phase (at least X) in the atlas key,
display-size rasterization, a substantially larger or multi-atlas cache with a
redesigned eviction policy, and rewritten quad/UV/shader contracts. Each of those
is independently blocked by §1–§3. Any claim of Edge parity without them would be
fabrication, so none is made here.

## 7. Reproduction / validation

```powershell
cd E:\zephyra-workspace\zephyra-vector
$env:CARGO_TARGET_DIR = 'E:\tmp\tc-r4-target'   # avoid cargo contention
cargo test --offline -p zephyra-vector          # 464 passed, 1 ignored
cargo tree --offline -p zephyra-vector --depth 1
```

## 8. Screenshots

No `zephyra_*` MCP tools were available in this subagent session and
`list_mcp_resources` returned no resources, so **no new BEFORE/AFTER screenshot was
captured** for rect (701,512)–(830,645), and no visual-improvement claim is made.
