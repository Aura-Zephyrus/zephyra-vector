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

## 2026-12-09 排查记录（AA 制度回归）

症状：gallery 全 UI 字观在 12-05 与 12-08 两张截图间集体变化。定位手段按顺序：

1. `app_atlas_probe` —— 确认应用序列下图集位图是对的（'按' 加粗条目粗壮完好）；
2. MCP `ZEPHYRA_VERTEX_DUMP` 顶点转储 —— 确认 CPU 下发的 `w` / `embolden` /
   `shape` 与设计一致；
3. `shader_replica_probe` —— 确认位图 + 参数喂进着色器数学的结果与 GPU 不一致时，
   病因在上传 / UV 侧，不在 vector。

结论与修复见提交 `51aa0f4` 与其后的 AA 制度恢复系列，`stack.rs` /
`ab_glyph_source.rs` 的注释里有完整的"为什么恢复/为什么不恢复"。