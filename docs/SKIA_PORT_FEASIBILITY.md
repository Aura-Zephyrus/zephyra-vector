# Skia 文字渲染「照抄」可行性 + 纯 Rust 自实现路线

> 2026-11-27。只读分析，唯一输出为本文件。
> 硬要求（用户追加）：**抄不了的不再交给宿主、不再画 BOUNDARY 就收工 —— 全部在本 crate 内用纯 Rust 自己实现，效果必须与 Skia 一模一样（像素级）**。
> 因此本文把早先"host-injected seam / BOUNDARY 作为最终答案"的提法全部替换成自实现方案；宿主 seam 只能当**开发期的 golden 对照物**，不是交付形态。

---

## 0. 一句话结论

**抄不了的原因不是"算法看不懂"，而是 Skia 的"文字渲染"不是一个算法，而是一台由 5 类不可直译构件组成的引擎**：

1. 原生字体/整形后端（FreeType / DirectWrite / CoreText / fontconfig / HarfBuzz）—— C/C++/ObjC ABI + 原生库；
2. C++ 模板/宏/`constexpr std::array`/`unique_ptr` 语义；
3. 裸指针 + `SK_RESTRICT` + 平台 SIMD intrinsic；
4. 带互斥锁的进程级可变全局缓存；
5. SkSL → 后端 shader 编译器（以及本仓被 DXBC 字节门禁冻结的 HLSL/WGSL 出口）。

再加一条最容易被忽略但决定"像素一样"的：**Skia 的最终像素来自 A8/LCD16 覆盖率掩码 + gamma 校正 LUT，而不是 MSDF**。我们当前管线是 MSDF + 4x 近似（`FONT_SMOOTHING_FIX.md:15-23`），它再怎么调参也不是 Skia 的字节级等价物。

本仓的约束（`Cargo.toml:1-29`、`src/lib.rs:1,14-15`）：

- `#![forbid(unsafe_code)]` 全局，不开 unsafe 岛；
- 依赖门禁：`cargo tree --depth 1` 只允许 6 个**纯 Rust** 包（ab_glyph / rustybuzz / unicode-* / bytemuck），无系统库；
- "零依赖"准确含义 = **零原生/C/C++ 依赖、零新增外部 crate**。在"严格路线"里连这 6 个也由 in-tree 模块替换（见 §5）；
- shader 源 + 39/40 DXBC 字节一致门禁（`tests/unit/shader_sync_tests.rs:127-168,170-177`），改 shader 必须 fxc 重编且逐字节相等。

**可以真正 1:1 照抄的**：纯数学与常量（gamma LUT 公式、sRGB 转换、`sk_t_scale255`、12-tap FIR 系数、4x 子样本、packed-ID 位布局、`div255` 整数舍入）。这些能逐字节相等，且有现成 golden 可比。
**必须自己写、但能写出同样输出的**：sfnt 解析、轮廓→覆盖率光栅化、GSUB/GPOS 整形、BiDi、hint 决策、缓存。这些是本方案的工作包，不是外包项。
**唯一不是"渲染逻辑"的输入**：参考配置本身——同一份字体字节、同一 hinting 档、同一颜色/背景、同一混合路径。它必须由 A/B 夹具钉死；否则"和 Skia 像素一样"没有定义（详见 §4 的诚实说明）。这不是"把渲染交给宿主"，而是把参考系写进测试。

### 参考源码路径说明

任务描述写的是 `E:\example\chromium\skia`，但该目录只有 `config/ext/public/tools` 四个子目录（222 个文件），**没有 `src/core` 或 `src/text`**。完整 Skia 源码在 `E:\example\skia`（`FONT_SMOOTHING_FIX.md:7` 引用的就是这个路径），下文所有 `Sk*.cpp/h` 行号均指它。`E:\example\skia` 同样不含 `third_party/{freetype2,harfbuzz}`，所以原生后端只能靠 `DEPS` / `BUILD.gn` 证明其存在，不能逐行引用其实现——这一点也写进诚实边界。

---

## 1. 逐类：为什么不能直抄 + 纯 Rust 自实现方案

每类给出：**Skia 证据（file:line）→ 为什么在本仓不可能字面复制 → 自实现方案 → 规模/排序**。

### 1.1 原生字体后端（FreeType / DirectWrite / CoreText / fontconfig）

**证据**

- `E:\example\skia\BUILD.gn:1365-1370`：`optional("typeface_freetype") { enabled = skia_use_freetype; deps = [ "//third_party/freetype2" ]; sources = skia_ports_freetype_sources }`
- `E:\example\skia\BUILD.gn:412-418`：`fontmgr_fontconfig` 的 public header 直接 `#include <fontconfig.h>` 并用 `FcConfig*`
- `E:\example\skia\BUILD.gn:459-475`：`fontmgr_coretext` 链接 `CoreText.framework`
- `E:\example\skia\include\core\SkTypeface.h:352,440`：`internal_private_getCTFontRef()` / `onGetCTFontRef()` 返回 `void*`（实际是 `CTFontRef`）
- `E:\example\skia\DEPS:55`：`third_party/externals/harfbuzz` 固定到 Chromium 镜像 commit

**为什么不能直抄**

- 这些代码是 `extern "C"` / ObjC 消息调用与 opaque handle。在 Rust 里任何 `extern "C" { fn FT_New_Face(...) }` 声明、解引用 `*mut FT_Face`、调用 `CTFontGetGlyphsForCharacters` 都是**编译器强制的 `unsafe`**；`forbid(unsafe_code)` 下连声明带 `unsafe` 的 extern 块都不允许。
- 即便包一层 `unsafe { ... }`，链接期仍需要 `freetype2.dll` / `CoreText.framework` / `dwrite.lib`，直接违反"无系统库"。
- 它们还带原生全局状态（FT_Library、FcConfig、DWrite factory），无法在纯数据 crate 里拥有。

**自实现方案（最终交付，不是 BOUNDARY）**

在本 crate 内写 `src/text/sfnt/`：

| 模块 | 内容 | LoC |
|---|---|---|
| `directory.rs` | sfnt 头、`numTables` 目录、table checksum 校验、TTC 集合选择 | 400 |
| `cmap.rs` | format 4 / 6 / 12 / 13，U+FFFD 回退语义对齐 `AbGlyphSource::glyph_id`（`ab_glyph_source.rs:665-680`） | 500 |
| `glyf.rs` | `loca`(short/long)、简单轮廓、composite（ARGS_ARE_XY_VALUES / ROUND_XY_TO_GRID / USE_MY_METRICS / SCALED_COMPONENT_OFFSET）、二次曲线展开 | 900 |
| `metrics.rs` | `head.unitsPerEm`、`hhea`、`hmtx`、`vmtx`、`OS/2.usWeightClass`、`post` | 450 |
| `kern.rs` | kern v0/v1 + `GPOS` pair 的回退顺序 | 400 |
| `tables_color.rs` | 已有先例：`src/text/color.rs` 已自解析 COLR/CPAL，`src/text/png.rs` 已自写 DEFLATE+PNG；把这两个模块归位到 in-tree parser | 复用 |

合计 **≈2.5k–4k LoC**。现有 `src/text/msdf.rs:117-176` 的轮廓展开器、`src/text/synthetic_bold.rs` 的轮廓偏移器已经是同风格的纯 Rust 代码，可直接复用其 `Contour`/`outline_segments` 数据结构。

字体字节的**读取**仍走 `from_font_file`/`from_bytes`（`ab_glyph_source.rs:122,542`）——这是 I/O，不是渲染逻辑；自实现 parser 消费同一份字节，因此不存在"宿主决定效果"。

**排序：2（必须先于整形与光栅化）。**

---

### 1.2 HarfBuzz 整形（GSUB/GPOS/BiDi/复杂脚本）

**证据**

- `E:\example\skia\modules\skparagraph\src\OneLineShaper.cpp:5` `#include "modules/skshaper/include/SkShaper_harfbuzz.h"`；`:662` `SkShapers::HB::ShapeDontWrapOrReorder(...)`；`:717-727` 构造 `TrivialBiDiRunIterator`、`HB::ScriptRunIterator`、`TArray<SkShaper::Feature>`
- `E:\example\skia\modules\skparagraph\src\TextLine.cpp:25-27,913-931`：`ShapeDontWrapOrReorder` + `unicode::BidiRunIterator` + `HB::ScriptRunIterator`
- `E:\example\skia\modules\skparagraph\BUILD.bazel:19` → `//modules/skshaper:skshaper_harfbuzz`
- 本仓现状：`src/text/ab_glyph_source.rs:381-445` 用 `rustybuzz::Face`/`UnicodeBuffer`/`shape()`，`:416-429` 默认开 liga/clig/calt/ccmp/kern/mark/mkmk/locl

**为什么不能直抄**

- HarfBuzz 是 C 库：`hb_buffer_t*`、`hb_font_t*`、内部 `hb_shape_plan_t` 全是指针与可变状态；Rust 侧零依赖要求不能把它 fetch 进来。
- `rustybuzz` 虽然是纯 Rust，但它是**外部 crate**，不是我们的代码；依赖门禁允许它不等于"效果由我们拥有"，版本升级会改变输出，无法保证与固定 Skia/HarfBuzz commit（`DEPS:55`）一致。
- Skia 的 `TArray<SkShaper::Feature>`、`std::function` 回调同样不可直译。

**自实现方案**

新增 `src/text/shape/`（in-tree，替换 rustybuzz 与 unicode-* 的排版职责）：

1. `script.rs`：script 范围表（`Latn/Hani/Cyrl/Hebr/Arab/Common` + 数字/标点），行为对齐现有 `src/text/shape.rs::dominant_script` 与 `tests/pure_logic_gates.rs:670-686` 的断言。
2. `bidi.rs`：UAX #9 子集（L/R/AN/EN/NSM/WS/B/S，显式 LRE/RLE/LRO/RLO/PDF），产出与 `src/text/shape.rs::bidi_runs` 同形状的 run，含 `aسلام` 测试（`tests/unit/render/text_tests.rs:403-419`）。
3. `gsub.rs`：`SingleSubst` (format 1/2)、`LigatureSubst`、`ContextSubst`/`ChainContextSubst` 的简化链；`fi → ﬁ`（Calibri，`text_tests.rs:326-346`）、阿拉伯语 init/medial/final 形（`text_tests.rs:373-401`）。
4. `gpos.rs`：`PairPos` format 1/2、`MarkBasePos`、`CursivePos`；`AT` kerning 必须变窄（`text_tests.rs:348-371`）。输出 `(x_advance, x_offset, y_offset, cluster)`，y 轴按现有约定取负（`ab_glyph_source.rs:477-478`）。
5. `cluster.rs`：`BufferClusterLevel::MonotoneGraphemes` 等价实现（现有 `:444`），字素边界用自写 grapheme 分段替换 `unicode-segmentation`。
6. Golden：把现有 rustybuzz 输出（fi/AT/سلام/שלום/中文/日文）导出成字节向量，作为**开发期 oracle**；自实现通过后再把 rustybuzz 从 `Cargo.toml` 移除。

合计 **≈3.5k–5k LoC**。

**排序：3（依赖 1.1 的 cmap/glyf；决定 advance/bbox，故必须先于像素 A/B）。**

---

### 1.3 TrueType hinting bytecode

**证据**

- `E:\example\skia\include\core\SkFont.h:30,194,198`：`SkFontHinting` 枚举、`setHinting/getHinting`
- `E:\example\skia\src\core\SkScalerContext.h:276-291`：`kHinting_Mask` / `kHintingBit1_Flag`；`:491-497` hint 位被塞进 flags
- `E:\example\skia\BUILD.gn:1369`：真正执行 bytecode 的是 `//third_party/freetype2`（C 解释器）

**为什么不能直抄**

- bytecode 解释器操作原生 `FT_GlyphSlot` 的 `x_scale/y_scale`、`outline.points` 等裸结构；移植成安全 Rust 时要重写整个可变 glyph slot 状态机。
- 我们不能在 `forbid(unsafe_code)` 里保留那份 C 代码，也不能依赖它。

**自实现方案**

- **首选**：把参考配置钉死在 `SkFontHinting::kNone`，自实现"无 hint"的精确缩放/舍入路径（字形 bbox、advance、offset 全用定点整数，按 `head.unitsPerEm` 与 `hhea` 行高比例换算，对齐 `ab_glyph_source.rs:224-229` 的 `px_scale` 语义但改为自写）。这部分 **≈0.8k LoC**，并且与 Skia `kNone` 的掩码是同一网格。
- **若参考后端启用 hint**：写 TT interpreter 子集（MCVT/MPROV、SVTCA、SPVTCA、MDAP、MIAP、IUP、ALIGNRP、CUT/IUP 等常用指令），**≈5k–8k LoC**；先以拉丁 + CJK 常用字为 golden，再扩展到全指令。
- 决策依据不是"想不想做"，而是 §4 里 A/B 夹具用的 Skia 参考配置：**参考用 kNone 就不用 interpreter；参考用 GDI/DW hinting 就必须做**。

**排序：4（kNone 路径必须做；完整 interpreter 是条件性工作包）。**

---

### 1.4 轮廓 → 覆盖率掩码（像素一致性的真正核心）

**证据**

- `E:\example\skia\src\core\SkScalerContext.cpp:675-681`：`skcpu::Draw draw; draw.fBlitterChooser = SkA8Blitter_Choose; ...; draw.drawPath(*pathToUse, paint, nullptr);`
- `E:\example\skia\src\core\SkScalerContext.cpp:618-640`：`fromLCD` 时把 CTM 放大 4 倍（`constexpr int samplesPerPixel = 4`，`:625`；矩阵 `:635-639`）
- `E:\example\skia\src\core\SkBlitter_A8.cpp:105-111`：`div255(prod) = (prod + 128) * 257 >> 16`、`u8_lerp`
- `E:\example\skia\src\core\SkBlitter_A8.cpp:119-139`：`A8_row_bw` / `A8_row_aa` 的整数混合
- `E:\example\skia\src\core\SkScalerContext.cpp:328-445`：`pack4xHToMask`，FIR 系数表 `:373-381`，`fir /= 0x100`、`min(fir,255)`、最小 10 的 clamp `:410-428`
- `E:\example\skia\src\core\SkScalerContext.cpp:316-325`：`applyLUTToA8Mask` 把 LUT 逐像素写回

**为什么不能直抄 / 为什么现状不够**

- 现状 `src/text/ab_glyph_source.rs:794-832` 用 `OutlinedGlyph::draw(|x,y,alpha| ...)` 得到覆盖率；这是 ab_glyph 的扫描转换，不是 Skia 的 `SkA8Blitter_Choose` + 4x 变换 CTM。两者在边缘像素的舍入不同（`(alpha*255).round()` vs `div255` 整数路径）。
- 更根本：我们最终画的是 MSDF（`src/text/msdf.rs:341-393`、`src/text/sdf.rs:119-157`），片元里用 `smoothstep` 重建覆盖率（`shaders/hlsl/shade.hlsli:80-90`）。**任何 SDF/MSDF 重采样都不可能与 Skia 的 A8 掩码逐字节相同**——这是当前 `FONT_SMOOTHING_FIX.md:31-46` 的 8.53%/17.74% 只能是"接近 Edge"而不能是"等于 Skia"的原因。
- 另外，当前所谓 "4x" 实际是 **中心采样两次**：`msdf_coverage_4x` 用中心值初始化 `c`，再在 `k=0..2` 取 `-0.25/0/+0.25` 三点，4 项平均（`shade.hlsli:81-89`）；Skia 的 4x 是四个等距子样本。这项也必须改掉。
- `SkGlyph.h:44-70,141-145,164-193` 的 2-bit 子像素位置量化目前被我们**刻意省略**（`ab_glyph_source.rs:20-44` 明确写了理由）。要像素一致，就必须把它加回图集键（`(font_id, glyph_id, sub_x, sub_y, px)`），绘制落在整数位置——这是自实现的一部分，不再是"架构差异所以不做"。

**自实现方案**

新增 `src/text/coverage.rs`（in-tree）：

1. 从 §1.1 的轮廓用 **定点扫描线**求 A8 覆盖率：每个扫线区间按 4 个横向子样本（x + 0.125/0.375/0.625/0.875）累加，逐像素用与 `div255` 相同的 `(prod + 128) * 257 >> 16`；
2. LCD16：把 A8 的 4x 样本按 `FIR_R/G/B[12]`（`shade.hlsli:72-74` 与 `SkScalerContext.cpp:373-381` 完全一致）做 FIR，`/0x100`、`min(...,255)`、`max(...,10)`；
3. 应用 §1.5 的 gamma LUT（`applyLUTToA8Mask` 等价循环）；
4. 图集键加入 2-bit `sub_x/sub_y`（位布局抄 `SkGlyph.h:48-67`），绘制顶点落在整数像素；
5. 保留 MSDF 作为"可选显示档"，但像素 A/B 必须走新的 Skia-equivalent A8/LCD16 路径（`GlyphMask::Coverage` / `LcdRgb` / `LcdBgr`，`src/paint` 已有枚举）。

**≈1.5k–2.5k LoC**；这是达到 L1（覆盖率字节相等）的必经之路。

**排序：2（与 1.1 并行，紧随其后）。**

---

### 1.5 Gamma / 对比度 / LUT —— 唯一可真正 1:1 的部分

**证据**

- `E:\example\skia\src\core\SkMaskGamma.cpp:74-76` `apply_contrast(srca, contrast) = srca + (1-srca)*contrast*srca`
- `E:\example\skia\src\core\SkMaskGamma.cpp:82-92` `linSrc`/`linDst = toLuma(...)`，`adjustedContrast = contrast * linDst`
- `E:\example\skia\src\core\SkMaskGamma.cpp:96-126` 两张 256 项表的完整构造（含 `fabs(src-dst) < 1/256` 分支、`sk_float_round2int`）
- `E:\example\skia\src\core\SkMaskGamma.cpp:17-58` 三种 luminance：linear / gamma / sRGB（`:42-46`、`:52-56` 的魔数）
- `E:\example\skia\src\core\SkMaskGamma.h:64-83` `sk_t_scale255<N>` 及 1/2/4/8 bit 特化；`:129-134` `CanonicalColor`；`:173-176` `kNumTables=1<<kMaxLumBits`, `kTableWidth=256`；`:229-246` `preBlend` 索引；`:256-261` `sk_apply_lut_if`
- 本仓已落地的对应实现：`shaders/hlsl/shade.hlsli:23-50`、`shaders/wgsl/10_shade.wgsl.part:1-22`、`FONT_SMOOTHING_FIX.md:1-23`、`tests/unit/shader_sync_tests.rs:119-168`

**为什么能抄、怎么抄**

- 这些函数没有指针、没有原生调用、没有模板参数依赖运行时——把模板特化写成 `match N`，把 `std::array` 写成 `const [u8; ...]`，把 `constexpr` 写成 `const fn`。**可以逐字节相等**：`f32` 运算顺序照抄（`*` 与 `/` 的顺序、`fabs` 阈值、`round2int` 的 round-half-away），并用从 C++ oracle 导出的 256×8 字节 golden 表做 `assert_eq!`。
- 注意 `SkTMaskGamma<3,3,3>`（`SkScalerContext.h:52`）⇒ 8 张表 × 256 = 2048 字节，`GetGammaLUTData` 直接 `memcpy` 出来（`:186-197`）。我们的 `const fn build_lut(contrast, gamma) -> [u8; 2048]` 必须与它完全一致。
- `sk_t_scale255` 的 4 个特化结果（`0xFF/0x55/0x11/identity`）可直接写成 const 数组，零运行时开销。

**≈0.6k–1k LoC**。排序：**1（最先做，且可独立验证）**。

---

### 1.6 C++ 模板 / 宏 / constexpr 容器

**证据**

- `SkMaskGamma.h:64-83`（函数模板 + 全特化）、`:86-189`（`SkTMaskGamma<R,G,B>`）、`:200-227`（`SkTMaskPreBlend`）、`:256-261`（`sk_apply_lut_if<APPLY_LUT>`）
- `SkScalerContext.cpp:205-208` `template <typename D, typename S> sk_saturate_cast`；`:331-332` `#define SAMPLES_PER_PIXEL 4` / `#define LCD_PER_PIXEL 3`；`:373-381` `static constexpr std::array<std::array<unsigned int, 12>, 3>`；`:141-146`（blitter 侧）`WRAP_BLIT` 宏
- `SkGlyph.h:46-199` `struct SkPackedGlyphID` 的 `constexpr` 构造函数与 C 风格位运算

**为什么不能直抄**：Rust 没有 `#define`、没有类模板偏特化语法、没有 C++ `constexpr std::array`；照贴会编译失败。宏还把类型信息抹掉（`SAMPLES_PER_PIXEL`、`LCD_PER_PIXEL` 是预处理符号，不是常量表达式）。

**自实现**：逐条语义翻译，不逐字翻译——

- `sk_t_scale255<N>` → `const fn scale255(bits: u32, base: u8) -> u8` + `match`；
- `sk_apply_lut_if<true/false>` → 两个 `const fn` 或直接 `if apply`；
- `std::array` → `const FIR: [[u32; 12]; 3]`；
- `SkPackedGlyphID` → `#[derive(Copy,Clone)] struct PackedGlyphId(u32)` + `const fn`，位宽/移位常量抄 `SkGlyph.h:48-67`（**这些常量本身是 1:1 的**）。
- `sk_saturate_cast` → `f32::clamp` + `as`，但要保留 NaN/越界语义（用 `f32::is_nan()` 判断）。

**≈0.4k LoC**。排序：**1（与 1.5 同批）**。

---

### 1.7 裸指针 / `SK_RESTRICT` / SIMD intrinsic

**证据**

- `E:\example\skia\src\core\SkScalerContext.cpp:316-325`：`uint8_t* SK_RESTRICT dst = mask.image(); ... dst += rowBytes;`
- 同文件 `:388-395,444,484-528`：`SkTAddOffset<uint8_t>(dstImage, y * dstRB)` 指针步进
- `E:\example\skia\src\core\SkBlitMask_opts_ssse3.cpp`（文件存在）：SSSE3 intrinsic
- `E:\example\skia\src\core\SkGlyph.h:165-175`：被 `#if 0` 关掉的 `skvx::Vec<2,float>` SIMD 写法（注释写明 GCC 8.3 下不工作）

**为什么不能直抄**：解引用裸指针、原生 SIMD intrinsic（`_mm_*`）在 Rust 里都是 `unsafe`；`SK_RESTRICT ≈ noalias` 也无法用安全 Rust 表达。全局 `forbid(unsafe_code)` 不接受"只包一小块 unsafe"——用户要求保持全局 forbid。

**自实现**：用 `&mut [u8]` 切片 + 显式 `y * row_bytes + x` 索引；把 Skia 的整数技巧做成 `#[inline] const fn`：

```rust
#[inline] const fn div255(prod: u32) -> u8 { ((prod + 128) * 257 >> 16) as u8 } // SkBlitter_A8.cpp:105-108
```

SIMD 一律用**标量安全循环 + 常量表**替代；结果按位一致（不依赖 CPU 特性，反而更可复现）。**≈0.4k LoC**。排序：**1（与 1.4 同批）**。

---

### 1.8 可变全局缓存 / 线程模型

**证据**

- `E:\example\skia\src\core\SkScalerContext.cpp:118-131`：`static SkMutex& mask_gamma_cache_mutex() { static SkMutex& mutex = *(new SkMutex); return mutex; }`、`gDefaultMaskGamma`、`gMaskGamma`、`gContrast`、`gGamma` 裸全局指针
- 同文件 `:137-162`：`CachedMaskGamma` 在锁内 `new`/`SkSafeUnref`
- `E:\example\skia\src\core\SkStrikeCache.h:45,102,112-115`：全局 `GlobalStrikeCache()`、`mutable SkMutex fLock`、`SK_GUARDED_BY(fLock)`

**为什么不能直抄**：Rust 的 `static mut` 读写必为 `unsafe`；`new SkMutex` 泄漏式静态初始化无对应物；C++ 的 `SK_EXCLUDES/SK_GUARDED_BY` 是注释级契约，Rust 必须真实同步。

**自实现**：`std::sync::OnceLock<GammaTables>` + `RwLock<LruCache<GlyphKey, AtlasEntry>>`，且缓存**只在性能层**——键必须包含与 Skia 相同的全部维度（`font_id, glyph_id, sub_x, sub_y, px, contrast, gamma, lcd`），否则输出会随缓存命中历史变化。现有 `src/text/atlas.rs` 的 `LruEviction`/`atlas_revision` 已是可复用骨架（`src/text/mod.rs:635-666`）。**≈0.3k–0.8k LoC**。排序：**5（最后接，不影响单次渲染输出）**。

---

### 1.9 SkSL GPU shader 编译器 / 后端 shader

**证据**

- `E:\example\skia\src\gpu\SkSLToBackend.cpp:22-46`：完整 SkSL 编译器 + `toBackend` 代码生成 + `SkSL::ProgramSettings`
- `E:\example\skia\src\gpu\ganesh\Device.cpp:1418`：`AtlasTextOp::Make(...)` 走 GPU 文字绘制路径
- `E:\example\skia\src\core\SkScalerContext.cpp:176-197`：`GetGammaLUTSize/GetGammaLUTData` — GPU 路径上传的是 **mask gamma LUT 纹理**
- 本仓：`shaders/hlsl/shade.hlsli:23-50,70-90`、`shaders/wgsl/10_shade.wgsl.part:1-22,56-70`；门禁 `tests/unit/shader_sync_tests.rs:119-168`

**为什么不能直抄**：SkSL 是完整的 C++ 编译器前端 + 多后端代码生成器（含模板、`unique_ptr`、平台 shader 方言），不可能在 `forbid(unsafe_code)` + 零依赖下移植；而且本仓的 shader ABI 已被 39/40 个 DXBC 字节门禁冻结，任何源改动都要 fxc 重编并逐字节过关。

**自实现**：**不移植编译器，移植它产生的数学**。具体：

1. LUT 在 Rust 侧 `const fn` 算好（§1.5），作为顶点/纹理数据或 shader 常量传给现有 HLSL/WGSL；
2. `apply_text_contrast` / `apply_text_contrast3` / FIR 系数保留现有 shader 源（它们已经是 Skia 公式），只把 4x 采样点从"中心×2"改成严格 4 等距子样本；
3. 改 shader 后必须重编全部受影响 DXBC 并跑 `committed_dxbc_matches_hlsl_sources`（`FONT_SMOOTHING_FIX.md:22-23`）；WGSL 同步；
4. 若像素 A/B 证明 GPU 混合（逐通道 dst 系数）是最后 1% 差异的来源，才考虑改 blend 状态——但那属宿主 GPU 层，须在 A/B 数据出来后再决策，不预先当借口。

**≈0.2k LoC + 一轮 DXBC 重编**。排序：**6（随 1.4 结果决定）**。

---

## 2. 方案选项与取舍（针对本仓排序）

| 方案 | 是否满足硬要求 | 对本仓门禁的影响 | 取舍 | 结论 |
|---|---|---|---|---|
| **A. 纯算法 1:1 移植**（gamma LUT / FIR / scale255 / packed-ID / div255，const fn + 常表） | ✅ 逐字节相等 | 零新依赖、零 unsafe；shader 源可不动 | 只能覆盖数学层，覆盖不了字体/整形/光栅 | **采纳，第一阶段** |
| **B. LUT / const-fn / 表驱动**替代 Skia 引擎（预烘焙 GSUB/GPOS 结果表、LUT 纹理、4x/FIR 常量） | ✅ 输出由表决定，可 golden | 表在 in-tree，无依赖；表体积可控 | 表必须覆盖所有 fixture；动态字体需运行时解析回退 | **采纳，与 A 同批** |
| **C. 自写最小 sfnt parser + shaper + coverage**（§1.1–1.4） | ✅ 唯一能达到 L1/L2 的路 | 零新依赖、零 unsafe；替换现有 6 个依赖 | 约 8k–12k LoC；复杂脚本覆盖面需按 fixture 逐项验收 | **采纳，主工作包** |
| **D. feature-gated 可选依赖**（ttf-parser/harfbuzz_rs） | ❌ 最终形态不允许 | 破坏"零新增外部 crate"；依赖版本变化会漂移输出 | 开发期可当 golden oracle，交付前必须移除 | **仅开发期临时使用，不进交付** |
| **E. host-injected backend seam 作为最终答案** | ❌ 用户明确 supersede | 不破坏门禁，但效果不由本 crate 拥有 | 架构干净，但满足不了"效果必须一样" | **拒绝作为最终方案**（trait 保留作测试注入点） |
| **F. 孤立 `#[allow(unsafe_code)]` 模块** | ❌ | 直接违反全局 forbid；审计门禁会挂 | 能最短路径抄 SIMD/指针代码，但承诺失效 | **拒绝** |
| **G. 完整 TT hinting bytecode interpreter** | ✅（若参考启用 hint） | 零依赖可行 | 5k–8k LoC，且要逐指令对齐 FT 行为 | **条件采纳**：由 §4 参考配置决定 |

---

## 3. 像素一致：硬验收标准

### 3.1 先钉死参考系（否则"一样"没有定义）

必须在 A/B 夹具里固定并写进提交说明：

1. **同一份字体字节**：记录文件 SHA-256（例如 `MiSans-Regular.ttf`、`NotoSansSC-VF.ttf` 在 `tmp/text-compare/` 已有）；Skia 侧和本仓侧都从这同一份字节构造 typeface/face；
2. **同一 hinting 档**：`SkFontHinting::kNone`（首选，对应 §1.3 的无 interpreter 路径）；若参考是 DirectWrite/CoreText 默认 hinting，则记录具体后端并进入 G 工作包；
3. **同一显示参数**：字号、weight、variation 轴、LCD/灰度模式、`TEXT_CONTRAST=0.5`、sRGB 背景与文本色；
4. **同一合成路径**：先把比较点放在 **coverage/掩码字节**，再放到最终 RGBA；GPU 混合差异单独列账，不允许用它掩盖掩码不一致。

**诚实说明**：如果 Skia 参考用 GDI/ClearType hinting + 双源混合，而我们 GPU 只有单 pass SrcOver，那么"最终截图逐像素完全相等"在该配置下**理论上不可达**（不同 hint 网格、不同 dst 系数）。此时可测等价目标是：**相同字节字体 + kNone + 灰度/A8 配置下的 L0+L1 完全一致**，且最终截图指标在 §3.3 的紧容差内。这个目标不是免费放行：任何差异必须逐项列出根因（hint / FIR / LUT / 混合），未解释的差异视为未通过。

### 3.2 真机 A/B 方法（MCP）

1. 用 ZephyraUI MCP（`tmp/mcp_call.ps1:1-23`，端口 7879，`Content-Type: application/json`，带 `Mcp-Session-Id`）调 `screenshot(repaint = true)`，分辨率固定 **1400×800**，主题 dark/light 各一张；
2. Skia 参考：用相同字体/颜色/字号生成参考图（Skia `DM`/`skiaserve` 或现有 Chromium/Edge 截图 `tmp/text-compare/edge_*.png` 作为跨引擎旁证），同 crop 登记；
3. 用 `tmp/text-compare/compare_all.py:19-69` 的 `lin()` / `runs()` / `analyse()` 计算指标，crop 表用 `tmp/measure_text.py:27-41`（TITLE `(270,70,290,50)`、PARA `(288,136,309,20)`、app-title `(4,6,150,40)` 等）；
4. 额外做**字节级**比较（不只看统计量）：
   - LUT：`build_lut(0.5, 0.0)` 的 2048 字节 vs C++ oracle 导出文件；
   - 覆盖率：fixture 字符 × 字号（12/14/15/16/24/64px）的 A8/LCD16 掩码矩阵完全相等；
   - 整形：fixture 的 `(glyph_id, advance, x_offset, y_offset, cluster)` 序列完全相等；
   - 截图：crop 内 RGBA 完全相等（同配置）；若不同，给出每通道差值直方图。

### 3.3 必须匹配的指标（数值来自现有实测，作为"当前状态"而非目标）

| 指标 | 定义 | 当前 AFTER（本仓） | Edge 旁证 | 目标 |
|---|---|---:|---:|---|
| gray fringe % | `0.1 < cov ≤ 0.9` 占比（`compare_all.py:62`） | title 8.53% / para 17.74% | 14.19% / 26.36% | = Skia 参考值 |
| g95 梯度 | `np.percentile(grad,95)`（`compare_all.py:57-68`） | 0.675 / 0.385 | 0.608 / 0.629 | = Skia 参考值 |
| runMean | `runs(cov>0.5).mean()`（`compare_all.py:27-40,56`） | 2.917 / 3.011 | 3.345 / 3.094 | = Skia 参考值 |
| 1px runs % | `rl == 1`（`:64`） | 27.96% / 30.93% | 21.41% / 27.91% | = Skia 参考值 |
| mass / core% / solid% / p90 | `cov.mean()`、`cov>0.5`、`cov>0.9`、`percentile(rl,90)`（`:61-65`） | 见 `tmp/measure_text.py` 输出 | 同表 | = Skia 参考值 |
| glyph bbox / offset / advance | `(w,h,min.x,min.y)` 与步进（字体内单位→px） | `ab_glyph_source.rs:794-888` 当前值 | — | **字节级相等** |
| 覆盖率字节 | A8 256 级 / LCD16 R,G,B | MSDF 重建，无直接可比 | — | **矩阵完全相等** |
| LUT 字节 | 8×256 u8 | shader 实时公式 | C++ oracle | **2048 字节完全相等** |

### 3.4 验收分级（全部必须通过，L3 的容差只在 §3.1 诚实说明情形下启用）

- **L0 数学一致**：LUT 2048 字节、FIR 系数、`scale255`、packed-ID 位布局、`div255` 全部 golden 相等；
- **L1 掩码一致**：固定字体 + kNone 下，fixture 全部字号/脚本的 A8/LCD16 覆盖率矩阵逐字节相等；
- **L2 几何一致**：`glyph_id / advance / offset / bbox / cluster` 序列逐项相等（fixture：Latin `fi`/`AT`，CJK `中文`，Cyrillic `Привет`，Hebrew `שלום`，Arabic `سلام`，符号 `★✓`）；
- **L3 像素一致**：同参考配置下 MCP 截图 crop 的 RGBA 逐像素相等；若 §3.1 的诚实说明成立，则改为"L0+L1+L2 完全相等 + L3 指标 Δgray ≤ 0.1pp、|Δg95| ≤ 0.01、|ΔrunMean| ≤ 0.02、|Δ1px| ≤ 0.5pp"，并附逐项差异归因表。

---

## 4. 工作包、LoC 与顺序

| WP | 内容 | LoC | 依赖 |
|---|---|---:|---|
| WP0 | golden harness：C++ oracle 导出 LUT/掩码/整形向量（**工具链用，不进 crate**）+ MCP A/B 脚本 | 800 | — |
| WP1 | gamma/FIR/scale255/packed-ID/div255 的 `const fn` + golden（§1.5/1.6/1.7） | 1,000–1,400 | WP0 |
| WP2 | in-tree sfnt parser：cmap/glyf/loca/hmtx/kern（§1.1） | 2,500–4,000 | WP1 |
| WP3 | coverage rasterizer：4x A8 + FIR LCD16 + LUT + 子像素键（§1.4） | 1,500–2,500 | WP2 |
| WP4 | in-tree shaper：script/BiDi/GSUB/GPOS/cluster（§1.2） | 3,500–5,000 | WP2 |
| WP5 | hinting：kNone 精确缩放 0.8k；bytecode interpreter 条件 5k–8k（§1.3） | 800–8,000 | WP3 |
| WP6 | 缓存/线程：OnceLock + RwLock LRU，键对齐（§1.8） | 300–800 | WP3 |
| WP7 | shader/DXBC 同步：4x 采样点修正 + fxc 重编 + 门禁（§1.9） | 200 + 重编 | WP1/WP3 |
| WP8 | 移除 ab_glyph/rustybuzz/unicode-*，全量门禁 + MCP A/B | 500 | WP2–WP7 |

合计 **≈10.6k–19k LoC（kNone 参考配置）**；若参考启用 hinting，再加 5k–8k。

---

## 5. 推荐路径（按硬要求修订：自实现路线）

1. **保持三条底线不动**：`#![forbid(unsafe_code)]`（`src/lib.rs:1`）、依赖门禁不新增 crate（严格阶段移除现有 6 个）、39/40 DXBC 字节一致门禁不退化。任何 shader 源改动都先重编再过门禁。
2. **阶段 1 — 先赢数学**：WP0+WP1。把 `SkMaskGamma.cpp:74-128`、`SkMaskGamma.h:64-83,229-246`、`SkScalerContext.cpp:373-381`、`SkBlitter_A8.cpp:105-111` 转成 `const fn`/常表，用 C++ oracle 的字节向量钉死 L0。此时现有 MSDF 管线照常跑，DXBC 不动。
3. **阶段 2 — 自己拥有字体和像素**：WP2+WP3。写完 in-tree sfnt parser 与 Skia-equivalent A8/LCD16 覆盖率；图集键加入 2-bit 子像素；把 `GlyphSource` 的实现从 ab_glyph 换成自写解析器（**trait 本身保留，仅作测试注入点，不作为效果外包**）。L1 过之前不改 shader。
4. **阶段 3 — 自己拥有整形**：WP4，用 §3 的 fixture 逐条对齐；L2 过后把 `rustybuzz`/`unicode-*` 从 `Cargo.toml` 移除。
5. **阶段 4 — hinting 按参考配置决策**：§3.1 钉死 kNone 就只做 0.8k 的精确缩放；参考启用 hint 才启动 interpreter 工作包。
6. **阶段 5 — 逼近并锁定像素相等**：WP7（把 "4x" 从中心×2 改成严格 4 等距子样本，`shade.hlsli:80-90`）+ WP6 + WP8；跑 MCP A/B，按 L0→L3 逐级签收。
7. **交付形态**：所有渲染逻辑在 `zephyra-vector/src` 内，零原生库、零 unsafe、零新增外部 crate；开发期 oracle（C++/rustybuzz）不进 `Cargo.toml`、不进构建脚本。

### 明确清单

- **真正能 1:1 的**：gamma 校正公式与 2048 字节 LUT、`sk_t_scale255` 四档、sRGB/gamma/linear 转换魔数、`apply_contrast`、`contrast * linDst`、12-tap FIR 三行系数、4x 子样本常量、packed glyph ID 位布局、`div255`/`u8_lerp` 整数舍入 —— 以上均可逐字节相等并有 golden。
- **必须自己写、但输出可完全相同**：sfnt/cmap/glyf/hmtx/kern 解析、GSUB/GPOS/BiDi、轮廓→覆盖率光栅化、hint 决策、缓存键 —— 全部 in-tree，见 §1.1–1.4。
- **不是渲染逻辑外包、而是必须钉死的输入**：参考字体字节（SHA-256）、hinting 档、颜色/背景、GPU 混合配置。它们写进 A/B 夹具；在满足 §3.1 的诚实条件时，等价目标是 L0+L1+L2 完全相等 + L3 紧容差，且逐项归因，**不是跳过像素一致的通行证**。
