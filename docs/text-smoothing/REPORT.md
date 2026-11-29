# Text-edge smoothing subagent — handoff report (2026-11-28)

## Status

**Staged shader change + DXBC rebuild only. NO deployment, NO AFTER A/B, NO improvement claim.**
A later priority directive reassigned shader ownership and forbade further source edits,
DXBC rebuilds and gallery deployment; all build/deploy work was stopped before producing a
new binary. The staged change must be treated as UNVERIFIED by the new owner.

## Exact edits made (left in place, not reverted)

| File | Lines | Change |
|---|---|---|
| `shaders/hlsl/shade.hlsli` | 148–168 (signature at 158, offset at 163) | `msdf_coverage_4x`: removed the initial centre `smoothstep(median)` sample; loop 3→4; `off = (k-1)*0.25` → `off = (k-1.5)*0.25`; kernel changed from effectively `{−0.25,0,0,+0.25}` (centre twice) to Skia-equidistant `{−3/8,−1/8,+1/8,+3/8}` uniform box; `return c*0.25f` unchanged. Doc comment rewritten. |
| `shaders/wgsl/10_shade.wgsl.part` | 111–124 (signature at 116, offset at 119) | Exact HLSL mirror: `var c=0.0`, 4-iteration loop, `(f32(k)-1.5)*0.25`. |
| `shaders/dxbc/*.bin` | all 40 | Rebuilt with `E:\zephyra-workspace\tmp\text-compare\rebuild_dxbc.ps1` at 09:55:35 (1 VS + 39 PS). New `zephyra.PSMain.ps.bin` = 45,024 B, md5 `2f4d2352d2baf8273dd7c243a7e74400` (was 44,068 B, md5 `949eb407d805250ff5a139911d979bb2`). |

No edits to `src/paint.rs` or `src/render/quad.rs`. No `text/**` edits. No git init/commit.
No mutation testing.

## Gate status (isolated E: target, `CARGO_TARGET_DIR=E:\zephyra-workspace\tmp\text-smoothing\vector-target`, jobs=1)

| Gate | Result |
|---|---|
| `cargo clippy --all-targets -- -D warnings` | **PASS** (exit 0) |
| `cargo test` | **PASS** — 1287 passed, 0 failed, 1 ignored. Includes `committed_dxbc_matches_hlsl_sources`, `committed_nv12_dxbc_matches_hlsl_sources`, `text_sharpness_tuning_is_pinned` → DXBC byte-match green with the rebuilt binaries. |
| `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps` | **PASS** (exit 0) |
| `cargo fmt -- --check` | **FAIL** — only `src/text/text_cache.rs:2568,2650` (formatting of another agent's untracked file, outside my ownership). Not caused by my changes; my shader files are untouched by rustfmt. |

## Diagnosis (real MCP BEFORE capture)

- Real `screenshot(repaint=true)` of deployed `target2\debug\gallery.exe`, window_id 9,
  1400×800, gallery pid 25280, bridge 7929, HTTP MCP 8957:
  `docs/text-smoothing/before-home-dark.png`.
- Zoom crops read back: `before-title-zoom.png`, `before-para-zoom.png`,
  `before-page-title-zoom.png`; Edge/ClearType reference `edge-wght700-zoom.png`.

| crop | gray fringe | 1px runs | runMean | g95 | intermediate % | mean jump | jumps >0.5 | hard-jump count |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| BEFORE title CJK | 8.53% | 27.96% | 2.917 | 0.675 | 16.71% | 0.2493 | 21.38% | 462 |
| BEFORE paragraph | 17.74% | 30.93% | 3.011 | 0.697 | 21.06% | 0.3736 | 34.01% | 1070 |
| BEFORE page title | 3.93% | 12.52% | 3.904 | 0.690 | 5.77% | 0.2922 | 24.68% | 590 |
| Edge wght700 | 26.36% | 27.91% | 3.094 | 0.629 | 31.78% | 0.3522 | 31.77% | 1250 |

Gap: our paragraph has 8.6 pp less intermediate coverage, more 1px runs, higher g95 and
slightly harder adjacent jumps than Edge. Root cause of the residual hardness: the old
"4x" kernel sampled the centre twice (`{−0.25,0,0,+0.25}`), only 0.5 px support, whereas
Skia's 4 samples cover the full pixel width. Analytic 1-D sim (`tmp/text-smoothing/kernel_sim.py`)
predicts max adjacent jump 0.735→0.675 and intermediate pixels 1→2 — a hypothesis only, not
measured proof.

## AFTER / A/B — honest FAIL

- No AFTER screenshot and no metric table: no binary with the new DXBC was ever deployed or
  produced. `target2\debug\gallery.exe` still has SHA-256 `DDABFD…C290B8` and embeds only
  **10/40** of the new local DXBC (old shader set).
- Gallery builds repeatedly blocked on Cargo package-cache/build-directory locks held by
  other agents; the pinned `--locked` command also failed because another agent's gallery
  `Cargo.toml` edits left `Cargo.lock` stale. Workaround attempts were stopped under the new
  directive; no deployment happened.
- **Blunt verdict: the smoothing change is principled and all offline gates are green, but
  there is no real-machine before/after proof. Do not claim any visual improvement.**

## Handoff notes / side effects

- `zephyra-gallery\Cargo.lock` was rewritten by my `--offline` build; the sole content change
  vs my pre-build backup is the `zephyra-vector` source line (git branch pin → local path,
  expected from the pinned `--config` patch). Backup:
  `E:\zephyra-workspace\tmp\text-smoothing\Cargo.lock.before-build`. I did not restore it
  (non-mutating directive). No gallery source file was edited.
- Still running (not killed globally): gallery pid 25280 (baseline binary, ports 7920/7929)
  and HTTP MCP pid 26180 (port 8957). They may be reused or stopped by PID by the new owner.
- All artifacts/logs/targets are on E: — `E:\zephyra-workspace\tmp\text-smoothing\` and
  `E:\zephyra-workspace\zephyra-vector\docs\text-smoothing\`. No C-drive file was created by
  me; the harness itself auto-created shell capture files under
  `C:\Users\GBZ\.local\share\opencode\shell\3b85262f8a9572a68b516c08b4a15f2468f844ff\`
  (harness-managed, not mine).
