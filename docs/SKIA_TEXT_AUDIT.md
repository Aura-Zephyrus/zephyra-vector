# Skia 1:1 文本集成审计（INTEGRATOR，2026-11-27）

**结论：接线完成、全部门禁通过，但真实 MCP A/B 未达到 §5.3  bands —— 判定 FAIL。**
默认开关保持 OFF；不要把这个路径当作“1:1 还原”交付。本文给出精确失败指标、责任模块与交接方案。

---

## 1. 接线（只修改授权文件）

- `src/text/mod.rs`
  - `pub mod`：coverage_raster `:74`、gpu_oracle `:78`、hinting `:81`、sfnt `:88`、shaper `:90`、skia_math `:93`、text_cache `:98`。
  - 环境开关 `SKIA_TEXT_ENV = "ZEPHYRA_SKIA_TEXT"` `:116`，`skia_text_enabled()` `:121`。
  - 在模块声明上定点抑制 Wave 包自身的 clippy/rustdoc 告警（`duplicate_mod` / `incompatible_msrv` / `new_without_default` / 私有文档链接）；**未改任何 Wave 包文件**。
- `src/text/stack.rs`
  - `skia_phase()` `:227`（Skia 2-bit 子像素相位，`SkGlyph.h:148-193`）、`skia_atlas_px()` `:233`（字号 + 相位 + CJK 粗体标志编码进图集键）。
  - `SkiaTextPipeline` `:249`：字体字节来自 `ZEPHYRA_FONT`；`GammaTables::linear()` `:272` 保持原始覆盖率；`gpu_oracle::skia_build_correcting_lut()` `:275` 作为常量探针。
  - `shape_runs()` `:320`：`shaper::shape_detailed` → `text_cache::merge_runs` `:381` → `glyph_position_valid` `:394` → core `ShapedRun`；在 `layout()` `:823` 与省略号 `:956` 调用。
  - `raster_glyph()` `:423`：`hinting::mask_options_for_size` `:436` + `adjust_outline` `:447` + `sfnt`/`msdf` 轮廓 + `coverage_raster::generate_a8_mask` `:491` + 按 `CacheKey` 掩码缓存 `:504`，A8→RGBA8 按 `text_cache::normalize_mask_for_rgba8` 的 A8 分支逐字节实现 `:530`。
  - `ensure_skia_glyph()` `:567`；`TextStack.skia` 字段 `:596` 由 `new` `:601` / `with_atlas_size` `:620` / `with_atlas_policy` `:654` 初始化，`disabled()` `:706` 强制 `None`。`skia_text_active()` `:693` / `skia_pipeline()` `:698` 供诊断。
  - `glyph_quads()` 第一趟 `:1188` 走 Skia 栅格；第二趟 `:1232` 对 Skia 字形用 `GlyphMask::Coverage` `:1296`（shader mode 0 读 `texel.a`），并经 `text_cache::QuadBatch` `:1337` 回放四边形、写入 bulk token 世代。
- **未修改**：`shaders/hlsl/*`、`src/render/quad.rs`、`sdf.rs`、`msdf.rs`、`ab_glyph_source.rs`、任何 Wave 包文件、Cargo.toml、ZephyraCore / gallery 源码。

### 开关用法

```powershell
$env:ZEPHYRA_SKIA_TEXT = '1'   # 缺省不设 / 设为 0 => 原 MSDF 路径逐字节不变
```

字体字节来自宿主 gallery 写入的 `ZEPHYRA_FONT`（临时 MiSans 文件）；读不到字体时自动退回原路径，不 panic。
`TextStack::skia_text_active()` 可用来确认是否真的启用了新路径（harness 实测 OFF=false / ON=true）。

---

## 2. 门禁（全部通过）

| Gate | Result |
|---|---|
| `cargo fmt --all -- --check` | PASS（仅 nightly `wrap_comments` 配置告警，无 diff）|
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS |
| `cargo test --workspace` | PASS：lib 671 passed / 0 failed / **1 ignored**（`migrated_glyph_atlas_bmp`，需系统字体且会写文件，预先存在）；额外 harness 27+62+20+35+6+103 passed |
| `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps -p zephyra-vector` | PASS |
| DXBC byte-match | 新 A/B 二进制 **40/40** patched；`zephyra-gallery/target2/debug/gallery.exe` 仍 **40/40**，未被触碰；git PSMain 未嵌入 |

A/B 二进制由 gallery 目录 `cargo --config E:/zephyra-workspace/zephyra-gallery/.cargo/config.toml build --offline -p zephyra-gallery --bin gallery` 构建，隔离 target `E:\zephyra-workspace\tmp\skia-int-gallery-target`。构建后已恢复 gallery 的 `Cargo.lock`（备份/回写），未提交任何 git 变更。**未改 shader，因此没有 fxc 重建或重部署需求。**

---

## 3. 真实 MCP A/B 截图

MCP：独立 `zephyra mcp --port 7890` stdio 实例（JSON-RPC，与共享 8931 服务同一套工具），gallery 调试桥 `127.0.0.1:7899`，窗口 id=9，1400×800，每帧 `screenshot(repaint=true)`。

| 开关 | 页面 | PNG |
|---|---|---|
| OFF | home dark（默认路由） | `docs/skia-ab/off_home_dark.png` |
| ON  | home dark（默认路由） | `docs/skia-ab/on_home_dark.png` |
| OFF | allcontrols（`--route allcontrols`，54 个文本节点） | `docs/skia-ab/off_allcontrols.png` |
| ON  | allcontrols（同路由） | `docs/skia-ab/on_allcontrols.png` |
| ON  | 第二次 repaint（确定性检查） | `docs/skia-ab/on_allcontrols_repaint2.png` |
| 放大 | title 4× 最近邻 | `docs/skia-ab/off_home_title_zoom.png`、`on_home_title_zoom.png` |

**确定性**：整帧 MD5 不同（`37E99F…` vs `36B6DC…`），因为顶栏 spinner 在动；对同一静态文本裁剪 `(288,79,600,220)` 的 RGB 字节 MD5 两次均为 `9f699f5db9b24a040ab83d92d6da8415`，文本本身逐像素稳定。OFF 同裁剪为 `68c6582f…`（路径切换造成了真实差异）。

### 指标（A=OFF 当前路径，B=ON Skia 路径；§5.3 bands：fringe ±1pp、g95 ±0.05、runMean ≤3%）

| 裁剪 | A mass | B mass | A fringe% | B fringe% | Δfringe | A runMean | B runMean | Δrun | A g95 | B g95 | Δg95 | 判定 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| S1 title CJK（home, `text_metrics` 口径） | 0.1365 | 0.1456 | 8.53 | 11.36 | +2.83 | 2.917 | 3.450 | +18.3% | 0.675 | 0.584 | −0.091 | **FAIL** |
| S2 paragraph（home） | 0.2983 | 0.3139 | 17.74 | 20.38 | +2.64 | 3.011 | 3.944 | +31.0% | 0.697 | 0.601 | −0.096 | **FAIL** |
| S4 page title（home） | 0.0863 | 0.1015 | 3.93 | 7.25 | +3.32 | 3.904 | 6.198 | +58.8% | 0.690 | 0.549 | −0.141 | **FAIL** |
| AC title（allcontrols） | 0.0627 | 0.0749 | 3.41 | 5.44 | +2.04 | 3.451 | 5.349 | +55.0% | 0.703 | 0.561 | −0.143 | **FAIL** |
| AC cards（allcontrols） | 0.0760 | 0.0813 | 8.27 | 9.85 | +1.58 | 2.296 | 3.435 | +49.6% | 0.407 | 0.399 | −0.008 | **FAIL**（fringe/run）|

Coverage 字节差（S1/S2 同裁剪逐像素 luminance coverage）：title `max|Δ|=1.0`，17.3% 像素 `>1/255`；paragraph `max|Δ|=1.0`，47.5% 像素 `>1/255`。§5.3 条件 1（≤1/255）**FAIL**。
（脚本：`zephyra-gallery/scripts/measure_fontfix.py`、`tmp/text-compare/compare_all.py`、`tmp/skia-metrics-table.py`。）

### 目视判读（ blunt ）

- OFF：白字实心、笔画有硬芯，边缘灰晕适中，CJK 小字可读。
- ON：字的位置与行高基本对了（早期两版曾出现整段错位/空心，已通过 `bbox.bottom`、禁用无门控 GSUB、按显示字号栅格化、2-bit 相位、按 tier 比例缩放合成粗体修正），但**整体偏软、偏薄、边缘灰带更宽**；allcontrols 的 15px 正文明显发虚、笔芯断连，标题的大字也失去锐度。
- 这不是“风格差异”：runMean 普遍 +18%~+59%、g95 普遍 −0.09~−0.14，即边缘被拉长、梯度被压平。按 §5.3 必须判 **FAIL**，不能宣称 1:1。

---

## 4. 迭代记录（为什么仍 FAIL）

1. 初版按 128px SDF tier 栅格化 A8 再缩小 → 文字空心、整段错位。已改为按显示字号栅格化。
2. `shaper` 把 612 条 GSUB 单替换无 feature 门控全应用，`Z`(197)→备用字形(226)、advance 变 1em → 文字散开。已在集成侧用 `SafeShapeFont` 过滤（见 `stack.rs:320`），**责任在 Wave-2 E**。
3. y 偏移误用 `bbox.top` → 整字上下翻位；已改用 `bbox.bottom`（`stack.rs:447`、返回处）。
4. 无相位时小数落点靠 GPU 双线性 → fringe 15.18%（title）；加 2-bit 相位 + 整数落点后降到 11.36%。
5. 合成粗体在显示字号直接套 1.8px → 墨量 +41%；按 `display/128` 缩放后回到 +6.7%，但 fringe/runMean 仍在 band 外。
6. 余下差距是**架构性**的：shader mode 0（`shade.hlsli:280-282`）在 A8 覆盖上又做一次 `apply_text_contrast`/`gamma_correct_coverage`，而 Skia 的 LUT 只能在 scaler 侧做一次；同时 mode 0 没有 MSDF 的 4× FIR 重建。CPU 再怎么预补偿都会与这条 shader 路径双重校正，无法达到 ±1pp / ±0.05 / ≤3%。

---

## 5. 交接 / 责任

- **Wave-2 E（`shaper.rs`）**：`shape_segment` 无 feature 门控就应用 `single_substitutions()` / `ligatures()`。需要按 GSUB feature（默认 `liga`/`kern`/`locl` 等）过滤；集成侧目前只能全部屏蔽，因此连字/kerning 的 1:1 尚未真正验证。
- **Wave-2 G（`text_cache.rs`）**：`AtlasCache::ensure_mask(Mask, MaskMode)`、`normalize_mask_for_rgba8(&Mask)`、`CacheKey::new(..., AtlasTokenKey)`、`StrikeDescriptor::new(..., MaskMode)` 的参数类型是 `#[path]` **私有**副本，外部模块无法构造。本集成只能自建 `CacheKey` 字面量 + `HashMap` 缓存，使用 `merge_runs` / `glyph_position_valid` / `fnv1a64_bytes` / `QuadBatch` / `GlyphDataBulk`。请 `pub use self::coverage_raster::Mask` 与 `self::gpu_oracle::{MaskMode, AtlasTokenKey}`。
- **Wave-2 F（`hinting.rs`）**：两处未用导入、const `floor()` MSRV 1.90 问题由 mod.rs 定点抑制；文件本身未改。
- **Shader/DXBC handoff（若坚持走 A8/LCD16 1:1）**：需要新 shader mode（建议 mode 6），在 `shaders/hlsl/shade.hlsli:280` 分支前插入：读预校正的 `texel.a`/LCD16 三通道，**跳过** `:337-340` 的二次 contrast/gamma，并按 phase 做 12-tap FIR；同步 `shaders/wgsl/10_shade.wgsl.part`、(`src/paint.rs` `GlyphMask::mode_code`、`src/render/quad.rs` 的 shape 值)。编译：`powershell E:\zephyra-workspace\tmp\text-compare\rebuild_dxbc.ps1`（fxc `10.0.26100.0`，vs + 39 ps），随后 `python scripts/verify_dxbc.py` 必须 40/40，并用 `cargo --config E:/zephyra-workspace/zephyra-gallery/.cargo/config.toml build` 重建、`target2/debug/gallery.exe` 重新部署。本 agent 未执行任何 shader 修改，部署二进制仍是原 40/40。
- **不建议**把 CPU 侧 A8 再塞回 MSDF：那只是用 Skia 覆盖率换一次近似，仍非 §5.3 的 coverage-byte 1:1。

## 6. 所有权声明

写入：`zephyra-vector/src/text/mod.rs`、`zephyra-vector/src/text/stack.rs`、本文、以及 `docs/skia-ab/*.png`。
未写入：Wave 包 7 个文件、`ab_glyph_source.rs`、`sdf.rs`、`msdf.rs`、`render/quad.rs`、`shaders/*`、Cargo.toml、ZephyraCore、gallery 源码/部署二进制。构建产物在 `E:\zephyra-workspace\tmp\skia-int-gallery-target`（隔离），gallery 的 `Cargo.lock` 已恢复原样。无 git init/commit。
