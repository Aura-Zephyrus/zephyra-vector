# `g_dst` root cause — the deferred-copy fix cannot work; exact handoff for a viable fix

Date: 2026-11-27. Real MCP A/B, isolated ports, `jobs=1`, per-PID process stops,
no global `taskkill`, no mutation testing, no `git init`/commit.

---

## 0. Blunt verdict

**The deferred-copy fix failed for a structural reason, not a timing reason.**
`g_dst` is never, at any point in the GPU command stream, the painted background
of the glyphs. Two independent facts force this:

1. The background `Command::Quad` and the glyph `Command::Text` of a node are
   emitted as **consecutive commands with the same blend mode**, and the vector
   expander **merges them into one `DrawRun`** (same class `Solid`, no texture,
   same blend). The "first run" is therefore a background+glyph draw, not a
   background-only draw.
2. `plan_segments` emits **one `Plain(0..len)` range** for a filter-free frame,
   so the backend takes **one destination copy for the entire frame**. A single
   snapshot cannot be the background of several text nodes with different
   backgrounds (nav pane `(28,39,53)`, page `(28,46,56)`, accent `(46,178,193)`,
   header/clear `(21,28,39)`).

Moving the copy by one run cannot fix either fact. The shader is byte-exact
(`BLIT_REPORT.md` §1: 9,830,400 exhaustive cases, 0 mismatches) — no shader edit
is relevant. **No 1:1 PASS is claimed.**

---

## 1. Exact draw construction, both sides

### 1.1 Core: background and glyph commands come out as one adjacent pair

`E:\zephyra-workspace\ZephyraCore\zephyra-core\src\paint.rs`:

| line | what |
|---|---|
| `:580` | `let blend = node.blend_mode(ctx)` — the same `blend` is handed to every command of this node |
| `:615-633` | `out.push(SortKey{ layer, z, order: next_order(order) }, Command::Quad{ rect, fill, blend, .. })` — node background |
| `:742-767` | `text_command(...)` then `out.push(SortKey{ layer, z, order: next_order(order) }, cmd)` with `*b = blend` — node glyphs |
| `:827-829` | children are painted only *after* both |

So for `nav-app-title` (`shell.zypui:699`, `shell.zstyle:713-716`, 16 px,
`text-color: @content = (231,240,244)`) and for `btn-label.accent` ("点我";
`ZephyraUI/ZephyraUI/styles/controls-button.zstyle:124-138`,
`text-color: @on_accent_fill` = `accent_dark ≈ (1,2,4)`,
`theme.rs:194,209`) the two commands are adjacent, same `layer`, same `z`,
consecutive `order`, same `SrcOver`.

### 1.2 Vector: those two commands collapse into a single `DrawRun`

`E:\zephyra-workspace\zephyra-vector\src\render\quad.rs`:

| line | what |
|---|---|
| `:1573-1708` | `Command::Quad` → `out.solid` 4 vertices, `push_run(tally, RunClass::Solid, ..., texture=None, blend=SrcOver)` |
| `:1773-1908` | `Command::Text` → one `GLYPH` vertex per glyph (`:1882-1884` `Vertex::from_glyph_rect`), then `push_run(tally, RunClass::Solid, ..., texture=None, blend=SrcOver)` |
| `:1032-1064` | `push_run` merges **adjacent + same class + same blend + same texture**: `last.run.vertex_count += count; last.commands += 1` |

Controlled experiment (below, test 1) constructs exactly this two-command
pattern and calls the production `expand_range_translated_into`: it yields
**one `DrawRun` with `commands == 2`**.

### 1.3 Range splitting does not save us

`zephyra-vector/src/render/offscreen.rs:100-127` (`plan_segments`):
with no filter/Custom commands the result is exactly `vec![Plain(0..len)]`
(`:127`). The real frame reports `offscreen=0` (MCP `get_stats`:
`quads=328 ... passes=off:0/blur:0/lens:0/refract:0`). So the D3D12 backend calls
`draw_range` **once** for the whole 328-quad frame.

### 1.4 Backend: where `g_dst` comes from

D3D12 `E:\zephyra-workspace\ZephyraCore\zephyra-base\zephyra-winit-d3d12\src\renderer.rs`:

| line | what |
|---|---|
| `:3499-3513` | `has_lcd16_command` — detects mode 7 |
| `:3566-3574` | `lcd_dst` pre-copy skipped when mode 7 present; `defer_dst = true` |
| `:3576-3593` | `replay(..., lcd_dst, defer_dst, ...)` |
| `:3732-3733` | `dst_now = lcd_dst` (None), `first_run = true` |
| `:3747-3787` | per-run PS/blend selection; `dst_slot = dst_now` for fixed-blend runs, else a fresh copy for PS-composite blends |
| `:3838-3840` | `t1_slot = dst_slot.unwrap_or(atlas_srv_slot)`; `SetGraphicsRootDescriptorTable(1, ...)`; `DrawIndexedInstanced` |
| `:3842-3849` | **the defer fix**: after the first run's draw, `dst_now = refresh_dst_copy(...)` — one copy per range |
| `:1855-2040` | `refresh_dst_copy`: `ResolveSubresourceRegion` from the MSAA RT into a single-sample texture; SRV bound at `DST_SRV_SLOT` (t1) |

D3D11 `.../zephyra-winit/src/renderer.rs` mirrors it exactly:
`:1436` (`has_lcd16_command`), `:1598-1603` (`defer_dst`/`lcd_dst`),
`:1615-1616` (`dst_now`/`first_run`), `:1643` (`dst_srv` for fixed-blend runs),
`:1716` (draw), `:1718-1723` (deferred copy).

Shader side `zephyra-vector`:
`shaders/hlsl/common.hlsli:14` `Texture2D<float4> g_dst : register(t1)`;
`:116-118` `DstUv` (NDC → screen uv);
`shaders/hlsl/shade.hlsli:405-436` mode 7:
`:410` `src_a8 = skia_unorm8_to_byte(i.color.a)`,
`:411` `scales = skia_lcd16_scales(texel.rgb, src_a8)`,
`:418` `src8 = i.color.rgb / i.color.a`,
`:421` `dst = floor(g_dst.Load(int3(int2(i.clip.xy),0)) * 255 + 0.5)`,
`:427-429` per-channel `skia_blend_32(src8, dst, scale)`,
`:436` returns the final RGB with alpha 1.

**Answer to the ownership question:** `g_dst` is the t1 SRV of the
single-sample `DstCopy` resource created in `refresh_dst_copy` and resolved
from the frame's MSAA render target. It is not an atlas, not a readback into
CPU memory, and it is refreshed at most once per display-list range.

---

## 2. Why the deferred copy yields clear colour / text ink

Options (a)–(d) from the brief, adjudicated:

- **(a) background after glyphs in the same batch** — **partly**, but the
  stronger form is *background and glyphs are in the same draw*, so there is no
  "after the background, before the glyphs" point inside the batch.
- **(b) dst readback before a Resolve/transition** — **no**. `refresh_dst_copy`
  correctly issues `RENDER_TARGET → RESOLVE_SOURCE`, resolves, and returns the
  SRV slot (`renderer.rs:2015-2021`). The problem is *when* it is called, not
  *how* it copies.
- **(c) glyph region where no background command was submitted** — **no** for
  the title (nav pane background exists) and **no** for "点我" (accent button
  background exists).
- **(d) something else** — **yes**: **(d1) the merge described in §1.2**, and
  **(d2) one snapshot per frame for many different backgrounds**. This is the
  real blocker.

Concretely, for the first LCD16 run:
- before the run: t1 = atlas fallback (because `dst_now = None`);
- the run draws background **and** glyphs;
- after the run, the deferred copy samples the target that now contains
  background + text ink. Since it is the *first* run of the frame, and the
  first solid quads belong to the titlebar/window clear area, the captured
  value is the header/clear colour `(21,28,39)`. Every later LCD16 glyph in the
  frame samples that same `(21,28,39)` regardless of its real backdrop.

The observed pixels prove it: with src `(231,240,244)` and a zero red/green LCD
scale, Skia's integer blit writes **exactly the destination byte**. A title
fringe `(21,28,61)` has R=21, G=28 — those are the clear colour bytes, not the
nav pane background `(28,39,53)` and not the page background `(28,46,56)`.
Test 2 in §3 inverts the formula over all 256 destination bytes and shows the
solution is unique.

---

## 3. Controlled experiments (all read-back, no inferred conclusions)

Isolated target `zephyra-vector/target-skia-dst`, `CARGO_BUILD_JOBS=1`,
`cargo test --offline -p zephyra-vector --test skia_reference_harness dst_contract`.
New helper: `src/text/skia_ref/dst_contract.rs` (+ one-line declaration in
`src/text/skia_ref/mod.rs`). **3 passed / 0 failed**:

| test | result | what it proves |
|---|---|---|
| `background_and_lcd16_glyphs_collapse_into_one_draw_run` | ok | production `expand_range_translated_into` yields **1 `DrawRun`, `commands=2`** for Quad+LCD16-Text — the defer-by-one-run premise is false |
| `title_fringe_pixel_identifies_the_clear_colour_as_g_dst` | ok | with scales `(0,0,s)` the emitted R/G equal `g_dst` R/G; inverse over 0..255 gives the unique dst `(21,28,39)` (clear), never `(28,39,53)` (nav bg) |
| `cpu_known_background_reproduces_skia_integer_blit` | ok | `opaque_lcd16_rgb` (the CPU-side fix primitive) matches Skia's integer blit for 6 representative 5/6/5 words — fix option (iii) is mathematically viable |

### Real MCP A/B (1400×800, D3D12+MSAA, same binary `target2/debug/gallery.exe`)

Ports 8510 bridge / 8511 MCP-HTTP, window 9, `screenshot(repaint=true)`.
Processes stopped by PID only.

| capture | PNG | `ZEPHYRA_SKIA_TEXT` |
|---|---|---|
| ON (deferred fix present) | `docs/skia-shader/gdst_root_cause_on.png` (84,304 B) | 1 |
| OFF (control) | `docs/skia-shader/gdst_root_cause_off.png` (73,265 B) | 0 |

Pixel dumps (`PIL`, exact counts in the named crops):

| crop | OFF | ON (deferred fix) |
|---|---|---|
| nav title `(96,56,202,82)` | `(28,39,53)`×2167, `(231,240,244)`×154, no clear-colour fringe | `(28,39,53)`×1717, `(231,240,244)`×36, **`(21,28,61)`×33, `(21,28,76)`×22**, `(50,28,39)`×18, `(66,28,39)`×16 |
| "点我" accent button `(428,168,484,210)` | cyan `(46,178,193)`×1445, clear×68 | cyan×1302, **clear `(21,28,39)`×407** — the label is a dark blob |

`ab_metrics.py` (pinned `text_metrics`, bands fringe ±1 pp / runMean ≤3% / g95 ±0.05):

| crop | OFF fringe% | ON fringe% | Δ | OFF runMean | ON runMean | Δ | OFF g95 | ON g95 | verdict |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| top CJK title | 8.53 | 15.84 | +7.31 | 2.917 | 4.011 | +37.5% | 0.675 | 0.560 | FAIL |
| Home heading | 13.20 | 40.11 | +26.91 | 3.698 | 5.094 | +37.7% | 0.707 | 0.522 | FAIL |

The task's g_dst-agent numbers (title fringe **+3.06 pp**, runMean **+49%**, 72
clear-colour pixels) and this independent capture agree in sign and kind. The
defer fix did not move any band toward PASS.

**Controlled "separate background" substitution (CPU, no GPU mutation):**
feeding the accent button's painted cyan `(46,178,193)` into the same Skia
blit instead of `(21,28,39)` turns the blob into dark ink on cyan — i.e. the
destination value alone explains the entire defect. This is the decisive
experiment: the shader is already correct; only `g_dst` is wrong.

---

## 4. Fix evaluation and choice

| option | byte-exact Skia? | performance | ownership | verdict |
|---|---|---|---|---|
| **(i)** force background into a separate draw, then copy dst before each LCD16 glyph segment | **Yes** — uses the real composited framebuffer, works for gradients/images/overlaps | one **region-limited** `ResolveSubresourceRegion` per LCD16 segment (a 100×20 text bbox, µs), not one per glyph | `zephyra-vector/src/render/quad.rs` + **forbidden** D3D12/D3D11 `renderer.rs` | **CHOSEN** |
| **(ii)** CPU passes known background colour as a per-glyph vertex constant | only for opaque solid-colour backdrops; wrong over images/gradients/overlaps | best (no readback) | `text/stack.rs`, quad layout, shader — all forbidden; shader is declared byte-exact and must not change | rejected |
| **(iii)** CPU computes final Skia blend from a snapshotted background and emits opaque RGB | same limitation as (ii); primitive proven above | best | needs new vertex field/mode + shader change (forbidden); viable only as a future redesign | rejected for now |

**Option (i) is chosen because it is the only one that is byte-exact for every
backdrop the gallery can produce, and it touches only the backend replay
scheduling — the shader and the CPU mask pipeline stay byte-identical.**

Critically, the fix must be **per LCD16 segment, not per range and not just the
first run**. A single copy after "the first run" is precisely the failed fix.

### 4.1 Exact handoff patch — D3D12 (owner of the forbidden file)

File: `E:\zephyra-workspace\ZephyraCore\zephyra-base\zephyra-winit-d3d12\src\renderer.rs`

1. `:3567` delete `let defer_dst = Self::has_lcd16_command(display_list, range);`
   and pass `false` for the `defer_dst` argument at `:3591`. Keep the
   `lcd_dst` pre-copy at `:3568-3574` for non-mode-7 LCD glyphs.
2. `:3679-3710` add a parameter `vertices: &[Vertex]` to `replay`
   (call sites `:3576` → `&scratch.vertices`; `:4003` → the offscreen scratch's
   vertices). Delete `:3732-3733` (`dst_now`/`first_run`) and `:3842-3849`
   (the deferred copy).
3. `:3838-3841` replace the single draw with a per-segment loop:
   - Split `[run.first_vertex, run.first_vertex + run.vertex_count)` into
     contiguous segments where
     `is_lcd16(v) = (v.kind - kind::GLYPH).abs() < 0.01 && v.shape >= 6.5`.
     Transition boundaries start a new segment (this handles both
     `bg+glyphs` merged into one run and multiple bg/text pairs in one run).
   - For each segment with `is_lcd16`:
     ```rust
     let region = glyph_region_px(first, count, vertices, env.size);
     let slot = self.refresh_dst_copy(targets, device, list, env.rt, env.size,
                                      false, Some(region)).or(dst_now);
     let t1_slot = slot.unwrap_or(self.atlas_srv_slot);
     list.SetGraphicsRootDescriptorTable(1, self.srv_heap.gpu(t1_slot)?);
     ```
     then `DrawIndexedInstanced` over that segment's index range
     (`(first/4)*6`, `(count/4)*6` for the solid class; the existing
     `path_first` rule at `:3823-3830` for paths).
   - `glyph_region_px`: min/max of `vertex.position` mapped by
     `shaders/hlsl/common.hlsli:116-118`:
     `x = (ndc.x*0.5+0.5)*size.0`, `y = (0.5 - ndc.y*0.5)*size.1`, clamped.
   - Gate the whole per-segment copy on `!into_fresh_rt` (offscreen content
     passes draw into a cleared RT with `Src`; they never read `g_dst`).
4. Keep the existing per-run PS/blend/`t1` rebinding at `:3739-3787`; the
   segment loop only *overrides* t1 for LCD16 segments immediately before their
   draw.

D3D11 mirror, same file family
`E:\zephyra-workspace\ZephyraCore\zephyra-base\zephyra-winit\src\renderer.rs`:
`:1598` (drop `defer_dst`), `:1615-1616` (drop `dst_now`/`first_run`),
`:1643` (keep `dst_srv` for fixed-blend runs), `:1716` (replace the single
`DrawIndexed` with the segment loop and `PSSetShaderResources(1, ...)` per LCD16
segment), `:1718-1723` (delete the deferred copy).
`refresh_dst_copy` there has no `region` parameter (`:2264`); either add the
same rect parameter or accept a full-frame copy on D3D11 first and optimise
after correctness is proven.

### 4.2 Acceptance gate for the owner

Re-run the exact capture of §3, then:
- title glyph pixels must equal blends against `(28,39,53)` (nav) / `(28,46,56)`
  (page) / `(46,178,193)` (accent), with **zero** `(21,28,39)`/`(21,28,61)`
  pixels inside text crops;
- `ab_metrics.py` must be inside all §5.3 bands for every crop;
- the CPU oracle (`tests/skia_reference_harness.rs`, 66/66) and the DXBC
  byte-match gates must remain green — this fix changes no shader byte.

Until that A/B passes, **do not claim 1:1**.

---

## 5. Ownership / files written

Written (new files only, no forbidden file touched):
- `zephyra-vector/src/text/skia_ref/dst_contract.rs` — CPU oracle primitive,
  dst inverse solver, controlled run-collapse experiment, 3 tests.
- `zephyra-vector/src/text/skia_ref/mod.rs` — **one line** `pub mod dst_contract;`
  (inside the owned `skia_ref` directory; needed to compile the new file).
- `zephyra-vector/docs/skia-shader/G_DST_ROOT_CAUSE.md` — this report.
- `zephyra-vector/docs/skia-shader/gdst_root_cause_{on,off,accent_zoom,title_zoom}.png`
  — real MCP repro captures.

Read-only: ZephyraCore `paint.rs`, both `renderer.rs`, all shaders, `stack.rs`,
quad expansion, gallery styles. Not written: `renderer.rs`, `host.rs`, any
shader/DXBC, `text/stack.rs`, Wave modules, other repos. No global taskkill;
each gallery process was stopped by its own PID.
