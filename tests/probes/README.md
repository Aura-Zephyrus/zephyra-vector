# tests/probes —— 真机排障探针

复刻**生产链路**的测量工具。改 AA / embolden / 字重 / 字体之后先用它们确认 CPU 链
有没有变，再上 MCP 看像素；每根探针的头部注释写明它复刻了哪几处判据。

子目录 cargo 不自动发现，`Cargo.toml` 里有显式 `[[test]]` 登记。全部跑：

```pwsh
cargo test --offline --test thin_stem_probe   -- --nocapture
cargo test --offline --test hero_bold_probe   -- --nocapture
cargo test --offline --test glyph_ink_probe    -- --nocapture
cargo test --offline --test app_atlas_probe   -- --nocapture
cargo test --offline --test shader_replica_probe -- --nocapture
cargo test --offline --test zou_probe          -- --nocapture   # ZOU_AA=0.15 可扫 AA 带宽
cargo test --offline --test config_audit_probe -- --nocapture   # 旋钮配置审计（回归卫兵）
cargo test --offline --test glyph_forensics_probe -- --nocapture # 字形全链路取证（含 A/B 与 What-if）
```

依赖 Windows 字体（`C:\Windows\Fonts\`），非 Windows 环境下相应读字体会失败，
属于预期——这些探针本来就是给本机真机排障用的。

| 探针 | 量什么 | 什么时候用 |
|---|---|---|
| `thin_stem_probe` | 走 `AbGlyphSource::rasterize`（含合成粗体 + `msdf::generate`）再套 shader 等价 median/smoothstep，复刻 `embolden_for` / `effective_embolden` / `text_aa_band_px`，量最终覆盖率 | 小字发虚/发糊的整体链路 |
| `hero_bold_probe` | 单独量 48px/600 加粗 vs 不加粗的位图覆盖率差 | 大字不够粗 / 过粗 |
| `glyph_ink_probe` | 逐字对比某字号的 plain / 加粗位图墨量，打中行剖面 | 某个具体字形异常（碎、缺笔画） |
| `app_atlas_probe` | 复刻应用**完全相同**的调用序列（`from_system_font_set → shape → glyph_quads`）后直接读回图集条目、打位图 ASCII | "改了源码但画面没变"、图集内容核对 |
| `shader_replica_probe` | 逐显示像素复刻 GPU 着色器数学（双线性 4 tap + median + smoothstep + 平均），与位图原值并排输出 | 位图对但屏幕不对——分辨病因在采样数学还是在上传/UV |
| `zou_probe` | 走字专项：图集位图 / quad / 原始栅格化三方对账 + shader 逐字节复刻（`ZOU_AA` 扫 AA 半宽） | 细笔画被摊薄的根因定位（结论：瓶颈是 1px 笔画遇上 ±0.375px 子采样跨度，不是 AA 宽度） |
| `config_audit_probe` | **回归卫兵**：把 `set_synthetic_bold` 三档量 / `effective_embolden` 的 CJK 0.25 / `bold_atlas_px` 键 / AA 带与 Dec-5 契约逐项并排 + 行为实测（栅格化墨量、app 同序 mask），另存「退役配方」历史列 | 每次动小字补墨旋钮后必跑；任何一条不等即回归 |
| `glyph_forensics_probe` | 一个文件跑完取证链：app 同序读 quad/图集 → 8×8 子采样**真值覆盖率**（理想栅格化合格线）→ shader 逐字节复刻 → ≤24px 键隔离检查（同档 500 字重位图应相等）→ `emb=0` What-if。环境变量 `FG_ONLY` / `FG_AA` / `FG_EMB` / `FG_SUB` / `FG_STEP` | 「这个字为什么发虚」的起点探针：真值 vs 复刻的差就是采样数学的账 |

## 2026-12-09 排查记录（AA 制度回归）

症状：gallery 全 UI 字观在 12-05 与 12-08 两张截图间集体变化。定位手段按顺序：

1. `app_atlas_probe` —— 确认应用序列下图集位图是对的（'按' 加粗条目粗壮完好）；
2. MCP `ZEPHYRA_VERTEX_DUMP` 顶点转储 —— 确认 CPU 下发的 `w` / `embolden` /
   `shape` 与设计一致；
3. `shader_replica_probe` —— 确认位图 + 参数喂进着色器数学的结果与 GPU 不一致时，
   病因在上传 / UV 侧，不在 vector。

结论与修复见提交 `51aa0f4` 与其后的 AA 制度恢复系列，`stack.rs` /
`ab_glyph_source.rs` 的注释里有完整的"为什么恢复/为什么不恢复"。

## 2026-12-10 排查记录（hero「ep」上方观感，用户 06:59 追报）

症状：回退到 Dec-5 配置后，用户仍报 hero "ZephyraUI Gallery" 48px/600 的
"ep" **上方**看起来有问题（截图只取顶部 22 行：Z 对角线尾 + 一排散乱淡纹 +
弧顶硬条 + 'p' 茎/碗顶行断点）。

取证顺序与结论（全部实测）：

1. **确认截图就是当前 app**：用户裁剪 45×22 与 MCP 截图同区域逐行比对，
   图案一致（`###+++++++++++++#####-` 同一行）；折算墨量 666 vs 701（同一量级）。
2. **排除「设置」**：侧栏「设置」是 14px/**500** 字重，走 `weight>400` 路径，
   退役配方与 Dec-5 配方行为相同 —— 前后截图 **1196/1196 px 逐像素一致**，
   它本就不在回归范围内。
3. **DPI 混淆（关键）**：同一段 hero 文字在用户 12-05 目标图里宽 **419px**、
   当前 app 里宽 **323px** ⇒ 目标图摄于 **≈1.30x 显示缩放**。等宽的 AA 带
   （0.75 显示px）在 1.30x 下是 0.98 设备px，字顶过渡因此更连续——目标图
   「弧顶 5 行渐变」vs 当前「3 行陡升」很大程度是这个差异，不是回归。
4. **排除 AA 带宽**：`FG_AA=0.125/0.1625/0.08` 三档，行墨量剖面几乎不动
   （行 2 淡纹 0.17→0.15→0.14），瓶颈不是 smoothstep 宽度。
5. **排除 MSDF padding 泄漏假设的反面**：`hero_padding_leak_check` 量到
   图集 padding 区（轮廓外 8 纹素）median 全 **0.00** —— 没有淡纹泄漏源。
6. **真正的缺陷（`hero_dilation_ablation`）**：同一 emb、只换外扩量，
   - d=2.56（当前 >24px 档）：位图墨量 2099，padding 区 **全 0.00**（无距离梯度）
   - d=0（Dec-5 行为）：位图墨量 1758，padding 区是正确梯度 **0.00→0.36**
   即 `ab_glyph_source::rasterize` 用**未外扩轮廓**的 `px_bounds` 定 w/h，
   却把**外扩后**的 contours 栅格化进同一缓冲区 —— 外扩被裁、edge segments
   与 coverage 不一致，轮廓外的距离场退化成平坦 0。这是几何缺陷，与字重/
   字号无关，任何 `synthetic_bold_px > 0` 的字形都中招。

待用户拍板的三个方向：
(a) 修裁剪缺陷：位图按**外扩后**的 bounds 分配（外扩真正生效、距离场恢复）——
    会改变字形 bbox 与图集布局，需评估 -3.36px 字距下的碰撞；
(b) 按 Dec-5 代码精确恢复：>24px 一律 d=0（拉丁永不外扩），一行改动；
(c) 先请用户把显示缩放调到 130% 复拍一张，排除 DPI 差后再动代码。

## 2026-12-09 晚 排查记录（小字补墨退役回归，用户 20:06 三图打回）

症状：侧栏「设置」14px/400、hero "ZephyraUI" 48px/600 的 "ep"、index-desc
「走」14px/400 笔画发虚/断裂；用户给的最终目标是 12-05 截图观感。

定位手段按顺序（全部实测，不用推断）：

1. `git diff HEAD` —— 发现未提交改动把 ≤24px 的小字补墨**整体退役**：
   `set_synthetic_bold` weight≤400→0、`effective_embolden` 只剩显式/重量差、
   `bold_atlas_px` 只按字重。二进制构建时间（17:55）晚于源码改动（17:04），
   确认运行中的 gallery 就是这份代码；
2. `config_audit_probe` 行为实测 —— 同一字形 400 vs 500 字重栅格化墨量：
   走 4497 vs 6205（**少 27.5%**）、设 4548 vs 5939（少 23.4%）；
   且 400 字重走 plain 图集键（Dec-5 是加粗键），hero 外扩量 2.944 vs 2.560；
3. `glyph_forensics_probe` 渲染层 —— shader 逐字节复刻 + 8×8 真值覆盖率对账：
   渲染数学无罪（复刻 ≈ 真值），差的是**位图内容**：渲染实心率
   设置 33→54、走 43→62、渲 20→91（solid 像素数，回退 Dec-5 后）；
4. 用户截图与本机截图逐像素比对 —— 确认用户图就是当前 app（hero "ep"
   墨盒 22×26 = 48px 字形 ink 盒；当前截图与用户图同一行图案完全一致）。

结论：病因是**配置回退**（小字补墨退役），不是栅格化 / 图集 / 着色器 bug。
修复 = 回退到 `0d099c4`（Dec-5 配置）+ 保留两个新探针做回归卫兵。
历史坏状态的完整数字见 `config_audit_probe` 的「退役配方」存档列。

## 2026-12-09 排查记录（AA 制度回归）

症状：gallery 全 UI 字观在 12-05 与 12-08 两张截图间集体变化。定位手段按顺序：

1. `app_atlas_probe` —— 确认应用序列下图集位图是对的（'按' 加粗条目粗壮完好）；
2. MCP `ZEPHYRA_VERTEX_DUMP` 顶点转储 —— 确认 CPU 下发的 `w` / `embolden` /
   `shape` 与设计一致；
3. `shader_replica_probe` —— 确认位图 + 参数喂进着色器数学的结果与 GPU 不一致时，
   病因在上传 / UV 侧，不在 vector。

结论与修复见提交 `51aa0f4` 与其后的 AA 制度恢复系列，`stack.rs` /
`ab_glyph_source.rs` 的注释里有完整的"为什么恢复/为什么不恢复"。