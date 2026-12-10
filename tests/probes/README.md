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

三项全部落地（用户 12-10 拍板「全做」）后的结论：

### B. >24px 精确恢复 Dec-5（已改）
`set_synthetic_bold` 的 >24px 分支回到 `0.0`（`45c8b07~1` 原样），
`bold_atlas_px` 的 want_bold 只剩 `display_px <= 24`（否则 >24px 加粗键只是
白存一份与 plain 相同的位图）。>24px 的粗感只由 `effective_embolden` 的逐
字形重量差（阈值偏移）承担。
**真机复验**：hero 'e' 顶从「硬条」变回「软弧」——修复前 `.+####*` 一行实心，
修复后 `*#########*` → `############+` → `##############+` 三行渐变，与 12-05
目标图（`-+##########+*` → `+##############+-` → `##################*`）同构；
'e' 横棒 22px/3 行 vs 目标 28px/5 行。

### C. DPI 混淆已用实测排除
同一段 hero 文字：目标图宽 **419px**、当前 app **323px** ⇒ 目标图摄于
**≈1.30x 显示缩放**。笔画宽度比 28/22 = **1.27 ≈ 1.30**、横棒高度比
5/(3×1.30) = **1.28** —— 两个维度都恰好被 DPI 比解释，**同 DPI 下笔画等重，
渲染已无回归**。等宽 AA 带在 1.30x 下是 0.98 设备px，字顶过渡因此更连续
（目标图弧顶 5 行渐变 vs 当前 3 行陡升，很大程度是这个差异）。

### A. 裁剪缺陷修复（已改，两个叠加缺陷）
实测发现两个**叠加**缺陷，单独修任何一个都还不够：

1. **bounds 不随外扩放大**：`rasterize` 用未外扩轮廓的 `px_bounds` 定 w/h，
   却把 `offset_contours` 之后的轮廓栅格化进同一缓冲区 —— 外扩被整份裁掉
   （d=2.56 与 d=0 两档 core 尺寸完全相同）。已改为 bounds 四边各外扩
   `synthetic_bold_px`、origin 同步左上移、`offset` 用新 origin 补偿。
2. **线段与 coverage 错位一整档**：`outline_contours` 内部的 min-shift 会把
   轮廓归一化到 (0,0)、**抵消 origin 参数**，所以外扩线段相对放大后的盒还差
   一个 `inflate` 偏移。已在外扩后整体 +inflate 平移。
3. **`assign_colors` 的法线探测落空**：外扩线段贴在盒边界甚至探出盒外，
   `inside()` 的越界分支一律返回 false ⇒ 法线不翻转 ⇒ 线段归到反向通道 ⇒
   每通道只能取到"对侧边缘"的距离（≥spread，被 encode 钳成 1.0/0.0），
   **RGB 距离场退化成二值、轮廓外没有任何 AA 斜坡**。实测 hero 'e' 顶部：
   RGB `1.00×6 → 0.00×8`（硬跳变），而 A 通道是平滑梯度 0.87→0.00 ——
   shader 读的是 RGB，所以屏幕上就是一条硬边。已把探测点夹回 coverage 盒内。

修复后实测（探针 `hero_dilation_ablation`）：左 padding 由平坦 0.00 变为
梯度 0.03→0.47，core 长大 56×68→61×73，ink 2163→2264；跨档位图比从恒等
3.0 变为 2.898（外扩生效的证据，`text_tests` 已按同档内线性重钉）。

### D. 14px CJK「碎裂」——median 把 AA 斜坡吃掉了（已修，2026-12-10 下午）

用户 12-10 12:02/12:05 又贴两张 26×20 / 23×22 的碎裂截图，先定位：
**图1 = 侧栏底 `nav:settings` 的「设置」（14px/400），图2 = 首页 index-desc
「按钮、复选框、开关、媒体四族」里的「开关」（14px/400）**。live app 复现
逐像素吻合（顶横第二行 `-****.   *****` 断口位置一致）。

症状：14px CJK 的横画在屏幕上是一条 1 显示 px 的**硬切亮线**，旁边紧跟一行
纯黑，笔画没有任何 AA fringe（参照图是 ~2px 实心 + 2 行软过渡）。

取证链（探针 `glyph_forensics_probe` 的 app 同序 + 新增 `[chan]` 分通道剖面）：

1. 位图 median 连续、`[tru]`/`[rep]` 结构完整 —— 排除位图整体碎裂；
2. 1x native 截图的原始灰度抓到顶横第二行 x=9-12 = 0（全黑），而复刻图预测
   这些像素 0.9 实心 —— 分叉在 GPU 侧；
3. **分通道剖面抓到根因**：14px「开」顶横中列（tier 128、9.14 纹素/显示 px）
   R=`0`(外)/`255`(内) 二值，G/B 里只有**持顶边的那一路**有 8 纹素斜坡
   （B: 8→120→135→255），另两路的最近同色边在 11 / 55 纹素外（≥spread=8），
   被 `generate` 的**全局正负号**一撸到底成 0 —— `median(0.44, 0, 0) = 0`，
   AA 斜坡整段消失。

代码根因：`msdf::generate` 的通道回退判据是 `best.is_finite()`（整条通道
**完全没有边**才回退真实 SDF），而设计意图（模块文档原话）是「没有同色边
的通道回退真实 SDF，平滑边缘三通道一致」。**spread 内**找不到同色边时，
这一路本来就会被 `encode` 钳成 0/1（饱和），不带任何信息 —— 必须回退。

修法（一个判据）：`best.is_finite() && best < SDF_SPREAD` 才用通道自己的
距离（拐角/中轴靠它保尖角），否则回退真实 SDF `g`。修复后顶横中列三通道
变成 `0,16,…,112 | 255×3 | 239,…,32` 的同一斜坡，median 全程贴合真实 SDF。

为什么以前没炸：48px hero 的横画 ~8 显示 px（73 纹素），1 纹素宽的硬边只占
0.11 显示 px、被 4-tap 平均掉；14px 横画只有 ~1.09 显示 px（10 纹素），
8 纹素斜坡被吃掉后整条笔画就是硬边。**同一条码，笔画越细越显形。**

真机复验（c0a03ba 之后重建 gallery）：
- 「开关」顶横从 1px 硬线变成 2px 实心 + `*`/`-` 软 fringe，竖画 2px 带 fringe；
- 「设置」全部笔画恢复软 AA；nav「首页」(14px/500)、index-head 24px 同步干净；
- hero 'ep' 48px **结构不变**（顶弧 `*#########*`→`*############+-`→
  `*##############+.` 三行梯度同前），只在边缘多约 1 行软 fringe，没有发花；
- 位图统计：同一「开」solid(>0.65) 5312→3926、ink 不变（极端饱和值变中间值）。

新增测试 `saturated_channels_fall_back_so_smooth_edges_keep_their_ramp`：
平滑边缘外侧 0.5/1.5/2.5/3.5/5.5 纹素处断言 median ≈ 真实 SDF 且不饱和
（旧逻辑下 median 被吃到 -8，测试转红验证过）。

### E. 密字形被阈值补墨糊死——内缝护栏（已修，2026-12-10 晚）

用户 17:34 追贴控件页「主要」按钮标签（accent：近白底 + 黑字，get_props 实测
**15px/400**）上的「要」，说"应该是这样的"并给参照图：覀 四格的竖画是 1px
细线、横带等距实心。当前渲染把四格糊成 5px 黑团。

取证（探针 `[gap]`/扫参）：
- bitmap（外扩 d=1.8 后的位图）本身是对的：`[emb0]` What-if（emb=0）的
  cov=83.9 ≈ 真值 83.8，结构分离；
- 糊掉结构全在 shader 的 `emb=0.25`：每侧外推 `0.25*2*8 = 4` 纹素，而「要」
  覀 四格的内缝只有 **3 纹素**（半宽 1.5）——两侧各推 4，缝整条穿底；
- FG_EMB 扫参（0 / 0.08 / 0.16）显示这一档密字形在 emb ≤ ~0.16 时结构仍
  可辨（缝的 AA 凹陷还在、与参照图同构），0.25 才糊。

修法（内缝护栏，三处）：
1. `atlas.rs`：图集**插入时**扫一次 padded 位图核心区的 A 通道，找最窄的
   "两侧都是墨"的内缝（行扫+列扫，≤2 纹素的毛刺忽略），半宽存进
   `AtlasGlyph::min_gap_half_px`（缓存命中原样带出，每帧不重扫）；
2. `stack.rs::effective_embolden`：小字号 CJK 的阈值补墨帽到
   `1.5 * half / (2 * spread)` —— 「要」3 纹素缝 → cap 0.1406；「开」12 纹素
   缝（半宽 6）→ cap 0.375 不咬，保持 0.25 不变（用户已接受的观感不回退）；
3. 系数 1.5 是**实测分离区间中点**（非推导值）：探针扫参 + 真机对账参照图。

顺带修正探针 case 与真机对齐（get_props 实测）：「主要」标签 15px/400、
nav-footer「设置」14px/**500**（weight>400 走 emb=0 分支，粗细全由图位外扩
决定 —— 护栏不动它，与真机逐像素不变的实测吻合）、index-desc 14px/400。

真机复验：
- 「要」：三条横带全部实心（0.094 时第 17 行的断口在 0.14 消失）、四格重新
  可辨、竖画带 AA fringe —— 与用户参照图同构；
- 「开关」：「开」逐像素不变（cap 不咬）；「关」略淡（0.25→0.14，横带 ~60%
  覆盖），与其参照图的字重同构；
- nav「首页」14px/500、开关控件标签、demo 面板均正常；hero 不受影响
  （>24px 不走过补墨档）。

新增测试：`atlas_tests::min_gap_half_px_rides_into_the_atlas_entry`（3 纹素
缝 → 1.5、12 纹素缝 → 6.0、缓存命中带出、实心块 → +inf）、
`stack_tests::stem_darkening_is_capped_by_the_narrowest_counter`（帽值/每侧
生长/宽缝不咬/拉丁无关/显式优先）。探针新增 `[gap]` 行与窄缝清单。

### F. 外扩把**孔**撑大、啃出横画上的洞（已修，2026-12-10 深夜）

用户 22:00 放大「要」的上部（覀，原话"上面的西"）：当前渲染框顶横中间一个
28 纹素的洞 + 全宽糊带；参照图是「一 → 细竖 → 框顶整宽实心 → 四根细竖 →
框底实心」。

取证（探针 `[rast]` 栅格化器对账 + `[wind]` 轮廓缠绕审计）：
- `[rast]`：同一字形、同 tier，d=0 走 ab_glyph 原生栅格 → 框顶横**整宽实心**；
  d=1.8 走 `offset_contours` + `rasterize_contours` → 框顶横中间
  `++++++++++*******++++++++++`（**挖洞**）。位图侧的问题，不是 shader；
- `[wind]`：要 的轮廓是 2 条 CW 外框 + 5 条 CCW 计数器（TrueType 按嵌套深度
  交替缠绕的约定）；`offset_contour` 对**所有**轮廓一律沿"远离自身内部"外扩
  —— 外框长胖 ✓，但**孔也反向长大** ✗。覀 的三个 compartment 计数器宽
  22 纹素（2.4 显示 px），外扩 1.8/侧后上缘伸到 y=28.2，把 4 纹素高的框顶横
  从下方啃穿；
- 真值图同步糊（y=9 全宽 40~60% 糊带同源），所以 94f4eaf 的回退修复会把
  这个坏 coverage 经 A 通道带进 median —— 两个缺陷叠加才特别显眼。

修法（`synthetic_bold.rs`）：**外框向外扩、孔朝孔内缩** —— 两条轮廓都走
"让墨迹长胖"的方向。孔判定用**嵌套奇偶**（被奇数层其他轮廓包住 = 孔，
`is_counter` 射线法），不用缠绕符号 —— 对任何 winding 约定都成立（TrueType
按深度交替，但 CFF / 字体怪胎不保证）。单条公开入口（`offset_closed_contour`，
无嵌套上下文）退化用面积符号判孔。

修复后实测：
- 探针 `[rast]` d=1.8：框顶横恢复整宽实心、四根竖画 `+#+` 保留且更粗；
  位图统计同一「要」ink(>0.5) 7505→9042、solid 5096→6605（孔缩 = 墨长胖）；
- 真机：「要」覀 变成「一实心 → 细竖 → 框顶整宽实心 → 四根分离竖画 →
  框底实心」，与用户参照图同构，洞消失；
- 「开」结构逐行不变（用户已接受的观感保住）；「设置」结构保持、置 内部略
  满（孔缩的预期）；hero 48px 走 d=0 路径、位图与渲染逐行同前。

新增测试：`a_counter_shrinks_while_the_ring_thickens`（环宽 5→9：外扩 2 +
孔缩 2）、`nesting_parity_decides_which_contours_are_counters`（字内字第三层
是墨、必须外扩）。探针新增 `[rast]`（双栅格化器 ASCII 对账）与 `[wind]`
（轮廓缠绕/孔计数审计）两节。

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