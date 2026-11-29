# Skia 1:1 文本审计 —— 2026-11-28 复测基线（SUPERSEDES `SKIA_TEXT_AUDIT.md`）

> 状态：**只读诊断完成；所有门禁与 A/B 均 PENDING（内存饱和，主代理未放行构建）。**
> 本文不宣称 1:1 达成，也不沿用旧审计的失败归因。旧文 `docs/SKIA_TEXT_AUDIT.md`
> （2026-11-27 12:17）标记为 **superseded**，仅保留其指标表作为历史数据。

---

## 1. 为什么旧审计的前提失效（只读核查）

旧审计 §4 第 6 条称「fail 的根因是 shader mode 0 在 A8 覆盖上又做一次
`apply_text_contrast`/`gamma_correct_coverage`，与 CPU LUT 双重校正」。**对当前树不成立**：

| 环节 | 当前实现（file:line） |
|---|---|
| Skia 字形掩码选择器 | `GlyphMask::SkiaLcd16` → `mode_code() = 7`（`src/paint.rs:427-473`，判定在 `:450-452`，返回在 `:456-457`） |
| 顶点 shape 码 | `glyph_shape_mode`：`is_skia_lcd16()` 直接返回 7（`src/render/quad.rs:85-97`，命中在 `:86-87`） |
| HLSL 字形分支 | mode 7 整数 LCD blit：`shade.hlsli:422-453`，`:421` 已置 `skip_text_correction = true`，`:458` 的末尾二次校正被跳过 |
| WGSL 镜像 | `10_shade.wgsl.part:224-241`，`:222` 置 `skip_text_correction = true` |
| CPU 侧 LUT | FIR 字节在 5/6/5 打包**之前**查表（`src/text/stack.rs:327-334,672-673`） |

`Coverage → mode 6` 的映射（`src/render/quad.rs:89-94`）只对 `GlyphMask::Coverage`
且 `ZEPHYRA_SKIA_TEXT=1` 生效；**Skia 字形走的是 mode 7，不进 mode 6，更不进 mode 0**。
因此「新增 mode 来消掉 mode 0 二次校正」这条路是无效前提，已从计划中删除。

核查来源：`ddf681` 只读验证报告（结论与上述 file:line 一致，本代理亦逐行复核）。

---

## 2. 当前树状态（编辑后，未构建）

- **mode 6/7 已存在并接线完成**：常量 `SKIA_A8_MODE=6.0` / `SKIA_LCD16_MODE=7.0`
  （`src/render/quad.rs:57-58`）；`mode_code()` 的 7（`src/paint.rs:456-457`）；
  56 字节 `Vertex` ABI 未变（`src/render/quad.rs:99` 起）。
- **min/max + 整数 blit 已落地**：HLSL `shade.hlsli:403-408`（mode 3/4）、`:440-443`
  （mode 7）；WGSL `10_shade.wgsl.part:210-234`；权威主机判据
  `src/paint.rs::range_has_lcd_text`（`:742-750`）。
- **phase-1 device-pixel（代理 `ddf8e2`，已落盘，待其放行）**：
  `shade.hlsli:152-170,189,379,383-388`、`10_shade.wgsl.part:116-125,140,189,192-198`、
  `src/render/cpu_raster.rs:297-299,312-340`；测试
  `tests/unit/render/phase1_device_phase_tests.rs::device_phase_formula_is_mirrored_in_all_three_sources`
  断言两份着色器里 `sample_bias_px` / `off` 的**字面串**，本代理未改动这些行。
- **plan #3.1 均已在树**：`src/text/shaper.rs` GSUB feature 门控
  （`ShapeFeatures::reference` `:73-80`、`gated_single_substitutions` `:529`、
  `gated_ligatures` `:546`）；`src/text/text_cache.rs:113-114` 已
  `pub use … Mask / MaskMode / AtlasTokenKey`；`src/text/stack.rs:375-392` 已用
  `ShapeFeatures::reference()` + `AtlasCache` LRU，`SafeShapeFont` 全屏蔽已移除。
- **`ignorePreBlend`（plan #2.4）已补**：`src/paint.rs::normalize_filtered_glyphs`
  （`:782-805`）由 `DisplayList::push`（`:628-630`）调用，带非恒等滤镜的文本一律降为
  灰度/A8 并清 fake bold；三条不变量测试在 `:807-` 的 `filtered_glyph_tests`。

---

## 3. 旧审计的 FAIL 仍然成立 —— 但归因在后审计阶段

`ddf681` 指出四条**审计之后**的证据，旧审计没有覆盖：

1. `docs/skia-shader/REF_VERDICT.md`：fringe −9.41pp、runMean −14.7%、g95 +0.060。
2. `docs/skia-shader/BLIT_REPORT.md`：整数 blit 对 9.83M 组输入逐字节对齐 oracle，
   但真实 A/B 为 fringe +3.91pp、runMean +34.3%、g95 +0.018（g95 单项 PASS）。
   根因不是 blit 数学，而是 `g_dst` 清除色 `(21,28,39)` 与内容色 `(28,46,56)` 不一致。
3. `docs/skia-shader/G_DST_ROOT_CAUSE.md`：结构性 merged `DrawRun` 使目标副本无法按
   正确时机刷新。
4. 2026-11-28 12:43/12:44 的 shader / CPU phase 编辑（见 §2）**没有任何报告覆盖**。

结论：必须以**当前树**重跑 A/B，而不是沿用旧表，也不能因为「mode 0 前提错了」就宣布通过。

---

## 4. PLAN #3.0 —— 强制复测流程（命令已备，**未执行**）

### 4.1 固定条件

- 字体：MiSans，SHA-256 以 `6AA32DED…` 开头；`ZEPHYRA_FONT` 指向该文件。
- Skia 配置：kNone、gamma 0 / contrast 0.5、16px 标题 / 15px 正文。
- 开关：`ZEPHYRA_SKIA_TEXT` OFF / ON 两趟；窗口 1400×800，dark 主题。
- 判据（§5.3 bands）：fringe ±1pp、g95 ±0.05、runMean ≤3%、coverage ≤1/255。
- 权威 paragraph g95 = **0.697**（`OUR_TEXT_STATE.md:292`）；`0.385` 已作废。

### 4.2 一次构建（串行，`CARGO_BUILD_JOBS=1`；不得与 `ddf8e2` 并发）

```powershell
$env:CARGO_BUILD_JOBS='1'
cd E:\zephyra-workspace\zephyra-gallery
cargo --config E:/zephyra-workspace/zephyra-gallery/.cargo/config.toml build --locked --manifest-path E:/zephyra-workspace/zephyra-gallery/Cargo.toml -p zephyra-gallery --bin gallery
python scripts/verify_dxbc.py target2\debug\gallery.exe    # 期望 40/40
```

当前 `target2\debug\gallery.exe` 是 `DDABFD…C290B8`，只有 10/40 patched，**必须重建**。

### 4.3 DXBC 状态 / 若需重编（phase-1 + 任何 mode-8 delta 一次完成，两个入口点）

`ddf8e2` 已完成 **phase-1-only** 的 40 个 DXBC 重建（`zephyra.hlsl` +
`zephyra_nv12.hlsl`，1 VS + 39 PS）。**若不再加 mode-8，无需再重编**；若加，
必须一次覆盖 phase-1 + mode-8（见 §5.3），并与 `ddf8e2` 协调。

```powershell
powershell E:\zephyra-workspace\tmp\text-compare\rebuild_dxbc.ps1
# 脚本对 zephyra.hlsl 与 zephyra_nv12.hlsl 各编译 1 VS + 39 PS = 40 个 .bin
python scripts/verify_dxbc.py target2\debug\gallery.exe    # 40/40 + local PSMain True
```

**不得**只重建 `PSMain`：25 RGBA + 15 NV12 都 include `ShadeSource`。

### 4.4 MCP 截图（照旧审计 `:50-74` 的流程）

- 独立实例：`zephyra mcp --port 7890`（stdio JSON-RPC），gallery 调试桥 `127.0.0.1:7899`，
  window id=9，每帧 `screenshot(repaint=true)`。
- 页面：OFF/ON `home dark`、OFF/ON `allcontrols`（`--route allcontrols`）、ON 第二次
  repaint（确定性）、title 4× 最近邻放大。输出到
  `zephyra-vector/docs/skia-ab/`（本代理所有权范围）。
- 确定性判据：同一静态文本裁剪的 RGB MD5 两次一致（旧值 `9f699f5db9b24a040ab83d92d6da8415`），
  整帧 MD5 可因 spinner 不同。

### 4.5 指标脚本

```powershell
python E:\zephyra-workspace\zephyra-gallery\scripts\measure_fontfix.py
python E:\zephyra-workspace\tmp\skia-metrics-table.py
python E:\zephyra-workspace\tmp\text-compare\parity_table.py
python E:\zephyra-workspace\tmp\text-compare\compare_all.py
```

覆盖旧审计 **5 个**裁剪（S1 title CJK、S2 paragraph、S4 page title、AC title、AC cards）
+ `REF_VERDICT` 裁剪；另查 `g_dst` 清除色/内容色一致性与 mode 2/3/4 的
`sample_bias_px` CPU↔GPU parity。

### 4.6 分支

- **bands 全过** → 只做文档闭环：把本文标为满足，旧审计正式归档；**不实现 mode 8**。
- **仍 FAIL** → 进入条件项 #3.2（先拿 `ddf8e2` 的 phase-1 go/no-go），否则归档并把
  `ZEPHYRA_SKIA_TEXT` 永久默认 OFF、标记 deprecated。

---

## 5. PLAN #3.2 —— 条件项，**未实现**；附 phase-1 NO-GO 后的评估

### 5.1 评估输入：`ddf8e2` 的独立参考 ±1/255 门禁 = **NO-GO**

对 Skia 源公式（`SkScan_AAAPath.cpp` 解析面积 + 4× A8）在匹配条件下的实测：
**最坏误差 35.195/255，出现在 phase 3；每个 phase 都超过 ±1/255**。
关键归因：**不是** device-pixel phase 基（相位源改动内部自洽），而是**先于 phase-1
存在的 `AA_BAND=0.75` + `0.25*fwidth`** —— 过渡带宽 1.5px，而 Skia 是 1px box；
这两个常量由 phase 0 钉死，明确不在 phase-1 范围内。

### 5.2 这对 mode-8 意味着什么

- 在 mode 0..5 的 SDF/MSDF 重建框架内，±1/255 **不可达**：不改变 phase-0 常量就换不掉
  smoothstep/fwidth 重建核；而 phase-0 常量禁止改。这使「单一 SDF 掩码无法重建覆盖到
  ±1/255」从推测变成**有实测证据**。
- Skia 式 **CPU 生成 A8/LCD16 掩码**恰好绕过这条带：字节来自
  `src/text/coverage_raster.rs::generate_a8_mask`（4× A8）+ 12-tap FIR + correcting LUT，
  是真实面积覆盖；mode 6 只做一次 LUT，mode 7 做整数 blit，**两者都不读
  `AA_BAND`/`fwidth`**。因此这类路径原则上能满足 ±1/255。
- **优先复用而非新增**：当前 Skia 字形已经走 mode 6/7 并置 `skip_text_correction`
  （§1）。所以#3.2 的第一选择是**扩展/复用 6/7**（例如把带滤镜的灰度段从 mode 0 改走
  mode 6），**不新增 shader mode、不触发再次 DXBC 重编**。
- **只有**当真实 A/B 证明「mode 6 的那一次 LUT 仍违反 bands」且需要严格
  `ignorePreBlend`（A8 上零 LUT）语义时，才新增 **mode 8**。该决定必须由 **#3.0 真实
  复测**驱动，不能因为 NO-GO 就默认实施。

### 5.3 若最终新增 mode 8（仍未实现）的接线与约束

读 CPU 校正后的 A8/LCD16，跳过 mode 0 的 contrast/gamma，按 phase 做 2-bit 12-tap FIR。
四处同时改：

1. `src/paint.rs::GlyphMask::mode_code`
2. `src/render/quad.rs::Vertex::from_glyph_*`（`glyph_shape_mode`）
3. `shaders/hlsl/shade.hlsli` 字形分支
4. `shaders/wgsl/10_shade.wgsl.part` 字形分支 + `src/render/cpu_raster.rs` CPU 参考

约束/冲突（已遵守，未改这些行）：

- phase-1 编辑在 `shade.hlsli:162-170,189,379,383-388`、`10_shade.wgsl.part:116-125,140,189,192-198`、
  `cpu_raster.rs:297-299,312-340`；只可围绕、不可整文件覆盖或重排。
- `tests/unit/render/phase1_device_phase_tests.rs` 断言 `sample_bias_px` / `off`
  字面串；若 mode-8 插入触发重排会打破该门禁 —— 报告冲突，**不代改该测试**，
  需 `ddf8e2` 放行。
- **40 DXBC 已由 phase-1-only 重建完成（两个入口点，1 VS + 39 PS）**。若再加 mode-8，
  必须 **one more rebuild 同时包含 phase-1 + mode-8**，与 `ddf8e2` 协调；否则
  `committed_{,nv12_}dxbc_matches_hlsl_sources` 失败，A/B 会嵌入混合 shader 集。
- mode 0..7 语义、56B Vertex、`GlyphMask` 契约保持不变；构建串行
  `CARGO_BUILD_JOBS=1`。

---

## 6. 跨代理交接（本代理未越界）

| 项 | 文件:line | 状态 / 交接 |
|---|---|---|
| `SafeShapeFont` 全屏蔽移除 | `src/text/stack.rs:375-392` | 已由 `ddf66d` 完成；本代理只写补丁说明，未编辑 |
| mask / mode 类型公开 | `src/text/text_cache.rs:113-114` | 已公开；`de02bb` 曾声明在 A/B 中，本代理**未编辑**，仅确认现状 |
| `hinting.rs` 未用导入 / MSRV | `src/text/hinting.rs:66-71` | 逐个符号复核后**全部有引用**，无需改；`mod.rs:79-81` 的 `#[allow(unused_imports)]` 已陈旧 → `ddf66d` 删除；`:95-97` 的 `incompatible_msrv` 属于 `skia_math`，不是 hinting |
| 过期「固定取 max」措辞 | `src/text/mod.rs:53-56,516-523` | 归 `ddf66d`；本代理仅在自有文档中标注为 stale，未代改 |
| mode-8 / phase-1 门控 | `tests/unit/render/phase1_device_phase_tests.rs` | 归 `ddf8e2`；需 go/no-go |

---

## 7. 所有权与门禁

本代理只写入：`src/paint.rs`、`docs/OUR_TEXT_STATE.md`、`SKIA_PARITY_CHECKLIST.md`、
本文、`shaders/**`（**未改**，仅诊断）。未触碰 `stack.rs`、`text/mod.rs`、
`text_cache.rs`、`fontset.rs`、`props.rs`、`style.rs`、`main.rs`、`renderer.rs`、
`anim.rs`、`node.rs`、Cargo manifests、WP-A 测试、gallery `.zstyle`。

门禁实际结果见 §8（本文初稿时全部 PENDING，随后主代理放行并执行）。
无 git init/commit；无 mutation testing；未引入新依赖；`forbid(unsafe_code)` 保持。

---

## 8. 真实 A/B 结果（2026-11-28，当前树，已执行）

### 8.1 二进制与条件

| 项 | 值 |
|---|---|
| 命令 | gallery cwd + `cargo --config E:/zephyra-workspace/zephyra-gallery/.cargo/config.toml build --locked --manifest-path .../Cargo.toml -p zephyra-gallery --bin gallery` |
| 环境 | `CARGO_TARGET_DIR=.../target2`（E 盘隔离）、`CARGO_BUILD_JOBS=1`、`CARGO_PROFILE_DEV_DEBUG=0`；锁重试封装在 `tmp/plan3_build_gallery.ps1` |
| 二进制 | `zephyra-gallery/target2/debug/gallery.exe`，72,444,928 B，SHA-256 `1E313F6D72BA63457DE06050343F088BE472F34C59E49B509A6A0DADED411474`（旧 `DDABFD…` 已被替换） |
| DXBC | `python scripts/verify_dxbc.py <exe>` → **40/40 patched**，local PSMain `5aae7e34…` True，git PSMain `567b6a7c…` False |
| 字体 | `tmp/text-compare/MiSans-Regular.ttf`，SHA-256 `6AA32DED55E110A95BE10080E0C322F2382681CD581C5CBB24F4FD4CE96FBB08` ✓ |
| 条件 | kNone、gamma 0 / contrast 0.5、16px 导航标题 / 15px CJK；`ZEPHYRA_SKIA_TEXT` OFF/ON；1400×800 dark |
| 截图 | `zephyra-gallery/docs/skia-ab/{off,on}_home_dark.png`、`{off,on}_allcontrols.png`、`on_allcontrols_repaint2.png`、`{off,on}_home_title_zoom.png`（E 盘，已读回目视） |
| 端口 | 8310 / 8330 / 8350 / 8370 / 8390（全新）；仅停各自 PID，无全局 taskkill |
| 采坑 | OFF allcontrols 首次误取 760×380 inspector（id=12），已用 1400×800 主窗口（id=9）重抓；其余四张均 id=9 / 1400×800 |

### 8.2 §5.3 bands —— 旧审计五个裁剪（A=OFF，B=ON；判据 fringe ±1pp / g95 ±0.05 / runMean ≤3%）

| 裁剪 | A fringe% | B fringe% | Δfr | A run | B run | Δrun | A g95 | B g95 | Δg95 | 判定 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| S1 title CJK | 11.16 | 15.89 | +4.73 | 3.163 | 4.011 | +26.8% | 0.648 | 0.558 | −0.090 | **FAIL** |
| S2 paragraph（旧提示框已过期，仅 5px 高） | 8.65 | 18.54 | +9.89 | 0 | 0 | 0.0% | 0.283 | 0.227 | −0.056 | **FAIL** |
| S4 page title | 4.03 | 6.16 | +2.13 | 4.171 | 5.851 | +40.3% | 0.660 | 0.532 | −0.128 | **FAIL** |
| AC title | 4.46 | 7.13 | +2.67 | 3.771 | 4.774 | +26.6% | 0.681 | 0.538 | −0.143 | **FAIL** |
| AC cards | 8.96 | 12.26 | +3.30 | 2.462 | 3.609 | +46.6% | 0.388 | 0.330 | −0.058 | **FAIL** |

（使用 `tmp/plan3_metrics.py` = `tmp/text-compare/parity_table.py` 的 std-only 度量端口；
S1 用 header 背景 `(21,28,39)`，其余用页面背景 `(28,46,56)`。`tmp/skia-metrics-table.py`
对 S1 误用页面背景，且在 S2 的 runMean=0 上 `ZeroDivisionError`，故以本表为准；
`measure_fontfix.py` 与 `parity_table.py` 直跑结果与本表逐项一致。）

### 8.3 §5.3 bands —— REF_VERDICT 真实 MCP 裁剪

| 裁剪 | A fringe% | B fringe% | Δfr | A run | B run | Δrun | A g95 | B g95 | Δg95 | 判定 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| top CJK title | 11.16 | 15.89 | +4.73 | 3.163 | 4.011 | +26.8% | 0.648 | 0.558 | −0.090 | FAIL |
| Home heading | 16.86 | 25.46 | +8.59 | 3.558 | 5.188 | +45.8% | 0.682 | 0.532 | −0.150 | FAIL |
| WinUI Gallery title | 18.61 | 29.89 | +11.28 | 3.560 | 4.595 | +29.1% | 0.674 | 0.533 | −0.141 | FAIL |
| card title | 12.16 | 17.76 | +5.60 | 2.788 | 3.619 | +29.8% | 0.601 | 0.510 | −0.091 | FAIL |
| card body | 14.75 | 23.34 | +8.59 | 0 | 0 | 0.0% | 0.220 | 0.197 | −0.023 | FAIL |
| AC title (ref) | 16.85 | 28.24 | +11.39 | 3.506 | 4.285 | +22.2% | 0.689 | 0.537 | −0.152 | FAIL |
| AC subtitle (ref) | 17.48 | 31.77 | +14.29 | 3.590 | 4.024 | +12.1% | 0.656 | 0.547 | −0.109 | FAIL |
| AC card title (ref) | 7.88 | 10.23 | +2.35 | 2.359 | 3.445 | +46.1% | 0.600 | 0.517 | −0.084 | FAIL |
| AC card body (ref) | 15.37 | 21.90 | +6.53 | 1.000 | 1.333 | +33.3% | 0.203 | 0.191 | −0.012 | FAIL |

补充：S2 旧 crop 已随布局变化过期（紧框仅 `178×5`、无 core 像素）。改用当前 subtitle 正确位置
`(288,176,309,18)`（即 “WinUI Gallery” 标题行）复测：fringe 18.77→29.04（+10.27pp）、
runMean 3.447→4.356（+26.4%）、g95 0.647→0.531（−0.116）——仍 FAIL。

### 8.4 coverage 字节与确定性

- OFF vs ON 逐像素 luminance coverage：S1 `max|Δ| = 255/255`、`20.85%` 字节 >1/255；
  S2 `max|Δ| = 108.83/255`、`3.93%` >1/255。§5.3 条件「≤1/255」**FAIL**
  （这是 OFF/ON 代理指标；未与 Skia 源公式逐字节比对，不作 byte-1:1 声明）。
- repaint2：整帧 MD5 不同（`98fc6ee8…` vs `f166e2ed…`，顶栏 spinner 在动），但两个静态文本裁剪
  `(270,70,300,50)` 与 `(288,250,620,120)` 的 RGB 字节 MD5 两次完全相同
  （`ea64c9de…` / `6e42ddf4…`）→ 文本确定性 PASS。

### 8.5 目视判读（blunt）

4× 最近邻与整帧读回一致：OFF 白字实心、边缘灰晕适中；ON **可见橙/黄色 LCD 彩边**、
笔画更软更宽、小字发虚。不是风格差异：14 个裁剪全部 fringe 大幅超 +1pp、runMean +12%~+46%、
g95 −0.01~−0.15。按 §5.3 判定 **FAIL**，不能宣称 1:1。

### 8.6 mode-8 决策（基于真实数字）

**NO-GO，不实现 mode 8。** 理由：
1. 当前 Skia 字形**已经**走 mode 7，CPU LUT 在 565 之前、整数 blit 且已 `skip_text_correction`；
   mode 8 的「跳过 mode 0 contrast/gamma」语义与 mode 7 **重复**，不可能解释上述差距。
2. phase-1 独立参考门禁 NO-GO 的根因是 phase-0 钉死的 `AA_BAND=0.75`+`0.25*fwidth`；
   mode 6/7 本就不读这条带，新增 mode 8 同样绕不过「CPU 掩码/LUT 本身」的残差。
3. 旧审计的「mode 0 双重校正」前提已被证伪（§1）。

处置：按计划归档，**`ZEPHYRA_SKIA_TEXT` 永久默认 OFF 并标记 deprecated**；残差归属
CPU mask/LUT + 掩码过滤（§7.4），不属于 shader mode。不要调常量。

### 8.7 门禁（本次实际执行）

- gallery build：PASS，SHA/DXBC 见 §8.1。
- `cargo fmt --all -- --check`（vector）：**PASS**（仅 nightly `wrap_comments` 配置告警）。
- `cargo clippy --workspace --all-targets -- -D warnings`（vector）：**PASS**（exit 0）。
- `cargo test --workspace`（vector）：**PASS** — 1316 passed / 0 failed / 1 ignored、
  exit 0（`tmp/plan3-vector-gates.log`）。
- `cargo doc --no-deps -p zephyra-vector`（`RUSTDOCFLAGS=-D warnings`）：**PASS**（exit 0）。
- DXBC 40/40：**PASS**。MCP A/B：已执行，判定 **FAIL**（§8.2/§8.3）。
- CPU↔GPU `sample_bias_px` parity：phase-1 agent 的 NO-GO 报告已覆盖（±1/255 不达标）。
- 下游 `cargo test --workspace`（ZephyraCore，jobs=1 / 隔离 E 盘 target / debug=0）：
  **PASS** — 2024 passed / 0 failed，exit 0（`tmp/plan3-core-test.log`）。
