# SVG 图标边缘平滑 — 最终报告

## 1. 诊断：SVG 图标栅格化路径（file:line）

- `zephyra-vector/src/icon/svg.rs:32` `parse_svg` → `Icon { view_box, paint, segments }`。
- `zephyra-vector/src/icon/registry.rs:189/200` `cached_mesh/cache_mesh`：按（图标地址、矩形位模式）缓存三角网。
- `ZephyraCore/zephyra-core/src/paint.rs:1114` `icon_command`：viewBox 映射（:1169）→ `geom::flatten`（:1177）
  → `geom::triangulate`（:1195）→ `Command::Path`（:1201）。并行版 `frame/parallel_pipeline.rs:450-511`。
- `zephyra-vector/src/render/quad.rs:1910-1995`：`Command::Path` 顶点 → NDC，`kind=PATH` 三角形汤。
- `ZephyraCore/zephyra-base/zephyra-winit-d3d12/src/renderer.rs:3386` `apply_path_coverage`，调用点 :3589 / :4041。

**结论**：本仓 SVG 图标**不是宿主纹理**，而是与 `path_coverage.rs` 相同的三角形汤路径；
`WuiSvgImageIcon`（`ZephyraUI/.../wui_svgimageicon.rs`）仅是状态模型，远端 SVG 纹理是另一条边界。
MCP `get_props` 读回：`0.1.0.1.0.1` 的 `Icon.Name = home`、`rect 31,103 22x22 (absolute)`。

## 2. 本轮代码（所有权：仅 `ZephyraCore/zephyra-core/src/paint/path_coverage.rs`）

1. `analytic_aa_enabled()`：`ZEPHYRA_PATH_AA=0|off|false` 时 `coverage_spans` 返回 `None`，
   后端保留原 MSAA 三角形作对照；默认行为不变。`OnceLock` 只读一次。
2. `spans_from_coverage()`：把 32 档量化 + 行/纵向条合并抽成共用函数，三角形入口与 SVG 轮廓入口
   共用同一份实现（不复制 AA 档数）。
3. `pub mod svg_aa`（`path_coverage.rs:303` 起）：`SvgFillRule`、`transform_point([a,b,c,d,e,f], p)`、
   `icon_coverage_spans(contours, rule, transform)`。非零环绕用有符号面积（自动挖洞 / 同向重叠钳 1），
   奇偶用扫描线交点配对精确积分；纯 std，无 Skia/FreeType。

并行 agent 的 `line_coverage/mod.rs:31-32` 已直接消费 `svg_aa::transform_point` / `CoverageSpan`。

### 测试（path_coverage 14/14）

`diagonal_contour_has_intermediate_levels_and_no_hard_jump`（≥7 个中间像素、≥7 档、相邻台阶 ≤0.6）、
`nonzero_hole_requires_opposite_winding_and_evenodd_does_not`、`affine_transform_preserves_coverage_and_fill_rule`、
`triangle_soup_and_contour_entry_agree_on_a_triangle`；原 10 项三角形覆盖率 + 2 项 rrect/icon 回归未变。
日志：`gate-core-test.log`。

## 3. 真实 MCP A/B（同一二进制，唯一差异是 env 门）

- 二进制：`E:\zephyra-workspace\tmp\icon-aa-gallery-target3\debug\gallery.exe`，
  SHA256 `6A4F3B23439DC57987120942BF1E85E76F714443D9D7748401A04615882F087E`。
- 桥：新端口 `ZEPHYRA_DEBUG_PORT=7980` / MCP HTTP `8993`；窗口 id 9；视口 1400×800；默认首页路由；
  `screenshot(repaint=true)`。两次均 `get_props` 确认同一 SVG 图标 `Icon.Name=home`、`31,103 22x22`。
- A/B 仅 `ZEPHYRA_PATH_AA` 不同：`0` → 关解析覆盖率（MSAA 三角形），`1` → 开解析覆盖率。
- 截图（均已读回）：`ab-off_svg-home.png`、`ab-on_svg-home.png`；8× 近邻放大 `zoom-off-home.png` /
  `zoom-on-home.png`；原始覆盖网格 `ab-off-metrics.txt` / `ab-on-metrics.txt`。

| 指标（22×22 Home 图标 crop：31,103） | OFF `ZEPHYRA_PATH_AA=0` | ON `=1` | 方向 |
|---|---:|---:|---|
| 中间覆盖率像素数 | 52 | 68 | ↑ 更好 |
| 不同覆盖率档数（1/32） | 3（14,21,27） | 16（3,5,7,8,10,11,12,14,15,19,22,23,24,26,28,30） | ↑ 显著更好 |
| 屋檐斜边覆盖率序列（y=110 行） | 0.43, 0.43, 1.00 | 0.08, 0.21, 0.35, 0.46, 0.61, 0.71, 0.82, 0.86, 0.92, 0.96 | 连续梯度 |
| 相邻像素最大覆盖率跳变 | 1.00 | 0.9232 | ↓ 更好 |
| 全 crop 硬跳（含竖直/内孔边） | 70 | 72 | ↑（略差，见下） |
| 中间像素之间的硬跳 | 0 | 16 | ↑（中间像素变多所致） |

仓内同口径 `corner_profile`（y=113）：OFF `0.00,0.00,0.49,0.49,1.00...`，
ON `0.00,0.00,0.43,0.52,0.93,1.00...` —— 同一斜边多了一级过渡。

**blunt verdict**：**有限通过（qualified PASS）**。解析覆盖率确实把图标斜边的覆盖率档数从 3 涨到 16、
把硬跳上限从 1.00 降到 0.923，屋檐从「两级跳」变成连续梯度，8× 放大图上可见更多灰阶。
但按「全 crop 硬跳计数」口径指标并未改善（70→72），且 22px 图标的视觉差异是**细微**而非戏剧性；
不声称大幅变平滑。中间像素之间的硬跳从 0→16 是中间像素增多后新出现的相邻对，不能当作退化。

A/B 构建说明：实机 workspace 的 `zephyra-vector/src/text/fontset.rs` 正被另一个 agent 做 ttf-parser API 迁移
（`face.os2()` / `Names::any()` 暂不存在），导致直接构建失败；本 A/B 用 E 盘**副本**把该函数临时 shim 成
`false`（仅影响字体斜体识别，不影响图标栅格化），两份截图使用同一份二进制，故对照有效；
活源码未被触碰。

## 4. 门禁

- `rustfmt --check path_coverage.rs`：通过；ZephyraCore workspace `cargo fmt --check`：通过。
- ZephyraCore（副本工作区，shim 版 vector）：`cargo test -p zephyra-core path_coverage --lib` **14/14**；
  `cargo clippy -p zephyra-core --lib --tests -- -D warnings` 通过；`cargo doc -p zephyra-core --no-deps`
  唯一失败来自并行 agent 的 `line_coverage/mod.rs:3,22,23` 未解析 intra-doc 链接（非本任务文件）。
- zephyra-vector（副本）：`cargo doc --no-deps` 通过；`cargo test --lib` / `clippy -D warnings` 失败于
  其他 agent 未完成的代码（E0046 trait 未实现、E0597 借用、`hinting.rs` 未用 import）；`cargo fmt --check`
  仍有 `src/text/mod.rs` 的差异（同样非本任务文件）。
- DXBC：本任务**未编辑任何 shader / DXBC**。对 `docs/skia-shader/dxbc_hashes.txt` 的 40 项基线当前
  **10/40 匹配、30/40 不匹配**，来自并行 smoothing agent 的 shader 改动；不擅自修改其文件或基线，
  交还其处理，故**无法声称 40/40 通过**。

## 5. 清理 / 所有权 / C 盘

- 已在 `E:\zephyra-workspace\tmp\<repo-name>` 创建并随后**删除全部 29 个 junction**（只用 `rmdir` 删链接，
  `Test-Path` 验证 29 个目标全部完好，剩余 junction 数 0）。副本 `tmp\zephyra-vector` 是真实目录，
  不是链接，保留为 A/B 构建输入。
- 本任务源改动只有 `ZephyraCore/zephyra-core/src/paint/path_coverage.rs`；未碰 `paint.rs`/`quad.rs`/
  shaders/`text_cache.rs`/`shape_cache.rs`/`renderer.rs`/任何 Cargo.toml。
- 所有产物在 E 盘：`E:\zephyra-workspace\zephyra-vector\docs\icon-aa\` 与
  `E:\zephyra-workspace\tmp\icon-aa-*`。未主动创建 C 盘文件；仅 harness 自动生成
  `C:\Users\GBZ\.local\share\opencode\shell\...\sh_*.out`（非本人创建）。
- A/B 用 MCP PID 27344 与临时 gallery 进程均已停止；未 kill 任何其他 agent 的进程。
