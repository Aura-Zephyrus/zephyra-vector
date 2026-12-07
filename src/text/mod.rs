//! 文本层：测量、排版、字形图集 —— 全部在这里，与宿主无关。
//!
//! # 分层
//!
//! 文本拆成两半，切分线是**字体文件从哪来**：
//!
//! ```text
//! core（零依赖，本层）                base（宿主）
//! ───────────────────                ─────────────────
//! GlyphSource  trait（唯一要宿主实现的）  该 trait 的实现
//! TextStack    排版 + 断行 + 图集 + 降级   └ ab_glyph 解析字体字节
//! GlyphAtlas   字形位图打包（shelf）     D3D11 纹理上传
//! ```
//!
//! core 侧**不**知道字体格式、不知道图集是 GPU 纹理、不知道纹理句柄长什么样。
//! 它只知道"给我一个能把字符变成位图的来源"。于是换一个字体栈（ab_glyph →
//! cosmic-text → CoreText）只需实现 [`GlyphSource`]，本文件一行不改。
//!
//! 宿主那一侧因此只剩两件事：把字体字节解析成 [`GlyphSource`]，以及把
//! [`GlyphAtlas::pixels`] 上传成纹理。
//!
//! # 为什么图集在 core 而不是 base
//!
//! 字形图集常被误认为"GPU 资源所以该在 base"。但它**不是** —— 它是一块 CPU 侧的
//! `Vec<u8>` 加一张"哪个字形在哪个位置"的表；GPU 只在最后一步 upload 一次。
//!
//! 把它放 base 的代价是：打包逻辑（shelf packer、边界检查、uv 计算）只能在 base
//! 里测试，而 base 的测试需要 GPU 或字体文件。放 core 则这些都能在纯 CPU 上断言 ——
//! 本文件末尾的断言正是这么写的。
//!
//! # 为什么 `Command::Text` 在 core 里产出
//!
//! [`crate::paint::Command::Text`] 要求 `Vec<GlyphQuad>`（带 uv）与图集句柄。
//! 宿主只能**消费** `DisplayList`，不能往里注入命令 —— 所以这个转换必须在 core
//! 降级时发生。core 有图集，于是能给出 uv；core 不碰纹理句柄，于是只用那个不透明
//! 的 [`crate::paint::TextureRef`]。
//!
//! # 整形能力
//!
//! 真实字体来源（`AbGlyphSource`）通过 `rustybuzz` 实现 GSUB/GPOS：连字、字距对、
//! mark 定位以及阿拉伯语/天城文等复杂脚本的上下文字形。BiDi 由 `unicode-bidi`
//! 处理，断行用 UAX #14 并对齐到字素簇边界；`TextStyle::direction` 可显式覆盖
//! 段落基准方向。
//!
//! # 已知限制
//!
//! - **可变字体轴**：`TextStyle::variations` 通过 `ab_glyph::VariableFont` 设置 fvar 轴，
//!   ttf-parser 在提取 `glyf` 轮廓时自动应用 gvar；但轴的变化只影响轮廓/步进，
//!   不做逐帧插值的动画（样式变化时重新栅格化该字形）。
//! - **彩色字形**：COLR v0/v1 与 CBDT/CBLC 都已接入。COLR paint graph 的渐变
//!   （含 p2 透视方向）、transform、clip（含 PaintGlyph 的轮廓 bbox）与 composite
//!   在栅格化阶段精确合成为 RGBA 位图。CBDT 仍缺真实字体样本验证 y 偏移。`TextStyle::lcd` 默认关闭。
//! - **LCD 子像素混合**：shader 用 Skia 12-tap FIR 生成 R/G/B 各自覆盖率，并做
//!   亮度感知的 sRGB 覆盖校正；alpha 的 min/max 规则已按真实 dst alpha 落地
//!   （`shaders/hlsl/shade.hlsli:403-408`），mode 7 是完整的 Skia 整数 LCD blit
//!   （同文件 `:427-453`）。剩余仅下面 4 项：双源逐通道 dst 系数、mask filter
//!   一致性守卫、48 px 上限的打包 strike 描述符 / 相位图集、`g_dst` 新鲜度。
//! - `GlyphSource::advance` 仍是单字符接口（用于光标定位等场景）；完整排版请走
//!   [`GlyphSource::shape`] 与 [`crate::text::TextEngine::shape`]。

use crate::core::{Color, Point, Rect, Size, UvRect};
use crate::paint::{GlyphMask, GlyphQuad, TextureRef};

pub mod ab_glyph_source;
pub mod atlas;
pub mod color;
pub mod color_raster;
// Wave-1 C 的测试里有三处 clippy 风格告警；该文件归所有者，仅在此抑制。
#[allow(
    clippy::precedence,
    clippy::needless_range_loop,
    clippy::cloned_ref_to_slice_refs,
    rustdoc::broken_intra_doc_links
)]
pub mod coverage_raster;
pub mod fontset;
// Wave-1 D 的 `AtlasGeneration::new` 缺少 Default；所有者文件不可改，在此抑制。
#[allow(clippy::new_without_default)]
pub mod gpu_oracle;
pub mod hinting;
pub mod msdf;
pub mod png;
pub mod sdf;
// `skia_edges.rs` 的 `generate_a8_mask_skia` 有 8 个 Skia 对照参数；该文件归轮廓所有者，
// 仅在此定点抑制 clippy，使新模块接入后工作区门禁仍为 -D warnings 干净。
#[allow(clippy::too_many_arguments)]
pub mod skia_edges;
// `shaper` / `text_cache` 各自用 `#[path]` 引入同一份 sfnt，顶层模块也公开一份；
// clippy 的 duplicate_mod 对这种刻意复用误报，故在此抑制（不改 Wave 包文件）。
#[allow(clippy::duplicate_mod)]
pub mod sfnt;
pub mod shape;
pub mod shaper;
// Wave-1 A 的 const `floor()` 需要 1.90 MSRV；该文件归所有者，此处抑制告警。
#[allow(clippy::incompatible_msrv)]
pub mod skia_math;
pub mod stack;
pub mod synthetic_bold;
/// `text-stroke` 的 SDF 环生成（G09）。纯 f32/字节运算，不碰 shader。
pub mod text_stroke;
// Wave-2 G 的文档引用私有 `#[path]` 重导出类型；该文件归所有者，此处抑制 rustdoc 告警。
#[allow(rustdoc::private_intra_doc_links)]
pub mod text_cache;

pub use crate::paint::LcdOrder;
pub use ab_glyph_source::{from_font_file, from_system_font, AbGlyphSource, FONT_OVERRIDE_ENV};
pub use fontset::{from_font_file_set, from_system_font_set, FontMeta, FontSet};
pub use sdf::{sdf_tier, SDF_BASE_PX, SDF_PADDING, SDF_SPREAD, SDF_TIERS};
pub use shape::{
    bidi_runs, hyphenation_opportunities, line_break_opportunities, ShapedGlyph, ShapedRun,
};

/// Skia 1:1 纯 Rust 文本路径的环境开关名。
///
/// 默认**关闭**：现有 MSDF + GPU FIR 路径原样保留，便于同机 A/B。
/// 设为 `1` / `true` / `on`（大小写不敏感）时，`TextStack` 在排版与栅格化阶段
/// 改走 [`shaper`] → [`hinting`] → [`coverage_raster`] → [`text_cache`] 流水线，
/// 并以 [`sfnt`] / [`skia_math`] / [`gpu_oracle`] 提供的字形、常量与 oracle 为准。
/// 字体字节取 `ZEPHYRA_FONT`（宿主 gallery 会写入临时字体路径）；读不到字体时
/// 自动退回原路径，不会 panic。
pub const SKIA_TEXT_ENV: &str = "ZEPHYRA_SKIA_TEXT";

/// 本次进程是否启用 Skia 1:1 路径（每次读取环境，便于同机对照）。
pub fn skia_text_enabled() -> bool {
    matches!(
        std::env::var(SKIA_TEXT_ENV).ok().as_deref(),
        Some("1" | "true" | "TRUE" | "True" | "on" | "ON" | "On")
    )
}

/// `GlyphAtlas` 的**坐标契约**测试。
///
/// 单独成文件而不是塞进 `atlas.rs` 的 `mod tests`，是因为这些测试用的是
/// `GlyphSource` 的**假实现** —— 它们验的是「core 与字形来源之间的约定」，
/// 而不是图集自己的内部实现。放在 core 里意味着**任何**实现了 `GlyphSource`
/// 的后端都受这组测试约束，不必各自重写一遍。
///
/// 这个契约被违反过一次，且症状极端（图集全空 → 文字完全不出现），详见文件头。
#[cfg(test)]
#[path = "../../tests/unit/text/atlas_contract_tests.rs"]
mod atlas_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/bitmap_tests.rs"]
mod bitmap_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/color_tests.rs"]
mod color_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/decoration_tests.rs"]
mod decoration_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/ellipsis_tests.rs"]
mod ellipsis_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/features_tests.rs"]
mod features_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/fontset_stack_tests.rs"]
mod fontset_stack_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/hyphenation_tests.rs"]
mod hyphenation_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/italic_tests.rs"]
mod italic_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/metrics_tests.rs"]
mod metrics_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/optical_tests.rs"]
mod optical_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/path_tests.rs"]
mod path_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/shadow_tests.rs"]
mod shadow_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/stroke_tests.rs"]
mod stroke_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/transform_tests.rs"]
mod transform_tests;
#[cfg(test)]
#[path = "../../tests/unit/text/variation_tests.rs"]
mod variation_tests;

pub use atlas::{
    AtlasGlyph, AtlasRaster, AtlasStats, EntryInfo, EvictPlan, EvictionPolicy, GlyphAtlas,
    GlyphKey, LruEviction,
};
pub use color::ColorLayer;
pub use stack::TextStack;

/// 字形来源：把字符变成位图与步进。
///
/// **这是宿主唯一需要为文本实现的东西。** 其余全部（断行、图集打包、uv 计算、
/// `Command::Text` 产出）都由 [`TextStack`] 在 core 里完成。
///
/// 实现由宿主提供（`ab_glyph` / `cosmic-text` / `swash` …）。全部方法按
/// **新字形**调用而非按帧调用 —— 已缓存的字形不再走 `rasterize`，所以性能约束
/// 宽松得多。
pub trait GlyphSource {
    /// 字符 → 字形 id。字体缺该字符时返回一个**可渲染的**替代 id（通常是 U+FFFD
    /// 的豆腐框）；实在没有就返回 0。
    ///
    /// 不要返回"失败"——缺字是个常态（emoji、CJK 扩展、符号），让调用方据此决定
    /// 画不画，会导致同一段文本在有无字体的机器上排版不同。
    fn glyph_id(&mut self, ch: char) -> u32;

    /// 字符 → `(它所属的字体 id, 字形 id)`。
    ///
    /// 多字体来源（回退链）覆盖它，按覆盖范围与 `style` 的 family/weight 选字体。
    /// 单字体来源用默认实现即可 —— 这与 [`Self::glyph_id`] 完全等价。
    fn glyph_in(&mut self, ch: char, _style: &TextStyle) -> (u32, u32) {
        (self.font_id(), self.glyph_id(ch))
    }

    /// 单个字形的步进宽度（DIP）。
    fn advance(&mut self, glyph_id: u32, px_size: f32) -> f32;

    /// 指定字体下的步进宽度。默认忽略 `font_id`，供单字体来源使用。
    fn advance_in(&mut self, font_id: u32, glyph_id: u32, px_size: f32) -> f32 {
        let _ = font_id;
        self.advance(glyph_id, px_size)
    }

    /// 指定字体下的栅格化。默认忽略 `font_id`，供单字体来源使用。
    fn rasterize_in(&mut self, font_id: u32, glyph_id: u32, px_size: u32) -> Option<AtlasRaster> {
        let _ = font_id;
        self.rasterize(glyph_id, px_size)
    }

    /// 栅格化一个字形为 8 位**有符号距离场**（SDF）。
    ///
    /// `px_size` 是**栅格化基准字号**，不是显示字号：SDF 与字号无关，所有显示
    /// 字号共用一套位图。[`SDF_BASE_PX`] 是推荐值，调用方每次都传它。
    /// 保留这个参数是为了让图集键仍能标明"这份位图是按什么基准生成的"。
    ///
    /// 返回值里 `sdf` 的第 `(0,0)` 像素是留白区左上角，墨迹从
    /// `(SDF_PADDING, SDF_PADDING)` 开始；`width`/`height` 是**墨迹**尺寸。
    /// `None` = 空白字形（空格、零宽字符）—— 它们没有位图，但**有**步进。
    fn rasterize(&mut self, glyph_id: u32, px_size: u32) -> Option<AtlasRaster>;

    /// 设置小字号 CJK 的**轮廓级**合成粗体量（基准档像素）。
    ///
    /// 与 `TextStyle::embolden`（SDF 阈值偏移）正交：这里真的推宽轮廓，
    /// 用来给没有 `wght` 可变轴的静态中文字体补一份更粗实例。
    /// 默认无操作；只有 `AbGlyphSource` 实现它，且只对 CJK 字形生效。
    /// `weight` 是这一帧请求的字重（CSS `font-weight`，400 = Regular）。
    ///
    /// 实现方**必须**按 `weight` 门控：`weight <= 400` 时不做外扩，否则 400 的字
    /// 会被无端撑粗、笔画并拢成"糊在一起"（见 `ab_glyph_source::set_synthetic_bold`
    /// 里的真机实测数据）。
    fn set_synthetic_bold(&mut self, _display_px: f32, _weight: u16) {}

    /// 字体来源里是否已有斜体 / 倾斜 face。
    ///
    /// `TextStyle::font_style` 请求斜体时，`TextStack` 先问这个断言：已有 face
    /// 就走 face 选择（真实斜体字形），否则才用 `synthetic_bold::shear_sdf`
    /// 做合成剪切。默认 `false` —— 单字体来源拿不到 face 元数据，宁可合成，
    /// 也不要对 `font-style: italic` 完全无响应。
    fn has_italic_face(&self) -> bool {
        false
    }

    /// 字形是否属于合成粗体作用范围内的 CJK 区段。
    ///
    /// 图集键用它区分"同一字形的常规/加粗两份位图"（见 `stack.rs` 的 `BOLD_FLAG`）。
    /// 默认 `false`：替身与不实现合成粗体的来源不需要第二份位图。
    fn is_cjk(&self, _font_id: u32, _glyph_id: u32) -> bool {
        false
    }

    /// 该来源包含的全部字体：`(font_id, 字体字节)`。
    ///
    /// 供需要自行解析 SFNT 的消费者（如 Skia 1:1 覆盖率栅格器）拿到与宿主
    /// 完全一致的那份字节，按 `font_id` 对齐图集键。默认空：替身没有真实字体。
    fn font_data(&self) -> Vec<(u32, &[u8])> {
        Vec::new()
    }

    /// 选择 COLR v1 的 CPAL 调色板。默认无操作（非彩色字形来源）。
    fn set_palette(&mut self, _palette: u16) {}

    /// 应用可变字体轴。默认无操作（不可变字体/替身）。
    ///
    /// `TextStack` 在排版与绘制前调用；实现须保证同参数重复调用幂等。
    fn set_variations(&mut self, _variations: &[([u8; 4], f32)]) {}

    /// 彩色字形（COLR v0/v1）的分层；普通字形返回 `None`。
    ///
    /// 返回借用切片，避免每帧克隆；字体来源应在构造时解析并缓存这张表。
    fn color_layers(&self, _glyph_id: u32) -> Option<Vec<crate::text::ColorLayer>> {
        None
    }

    /// 指定字体下的彩色分层。默认忽略 `font_id`。
    fn color_layers_in(&self, font_id: u32, glyph_id: u32) -> Option<Vec<crate::text::ColorLayer>> {
        let _ = font_id;
        self.color_layers(glyph_id)
    }

    /// 字体在给定字号下的度量（DIP）。
    ///
    /// 对应 Skia 的 `SkFontMetrics`。排版端用它算真实行高、基线，以及装饰线的
    /// 默认粗细/位置 —— 而不是拿"字号 × 1.2"和"字号 × 6%"去猜。
    ///
    /// 默认 `None`：替身（定宽字体、空实现）没有真实字体表，排版端会回退到
    /// 经验值。真实字体来源应覆盖它。
    fn metrics(&self, _px_size: f32) -> Option<FontMetrics> {
        None
    }

    /// 把一段文本整形为**视觉顺序**的字形 run。
    ///
    /// 默认实现退化为逐字符（没有 GSUB/GPOS、没有 BiDi），供替身与降级路径使用；
    /// 真实字体来源应覆盖它，用 `rustybuzz` 做连字、字距对、复杂脚本与 BiDi。
    fn shape(&mut self, text: &str, style: &TextStyle) -> Vec<ShapedRun> {
        shape::naive_shape(self, text, style)
    }

    /// 该来源在图集里的字体 id。同一份字节的多次加载必须返回**相同**的 id ——
    /// 否则同一个字形会在图集里存多份，白白吃掉容量。
    fn font_id(&self) -> u32;
}

/// 字形来源与度量。
pub trait TextEngine {
    /// 一段**已整形**文本的排版结果。
    fn shape(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>) -> ShapedText;

    /// 单个字符的步进宽度（用于光标定位等不需要完整整形的场景）。
    fn advance(&mut self, ch: char, style: &TextStyle) -> f32;

    /// 行高（两行基线之间的距离）。
    fn line_height(&mut self, style: &TextStyle) -> f32;
}

/// 文本水平对齐方式。
///
/// 对应 CSS `text-align`。`Left` 是默认，`Center`/`Right` 需在 `shape_impl` 中
/// 按 `max_width` 计算每行 x 偏移；`Justify`（两端对齐）属长期项，先不实现。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
    /// 两端对齐：在断行点（空白）处分配额外间距，末行左对齐。
    Justify,
}

/// 文字装饰线（可叠加）。对应 Skia 的 `SkDecorationStyle` 的 TextDecoration 位标志，
/// 这里用三个布尔避免引入 bitflags 依赖。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextDecoration {
    pub underline: bool,
    pub strikethrough: bool,
    pub overline: bool,
}

impl TextDecoration {
    pub fn any(self) -> bool {
        self.underline || self.strikethrough || self.overline
    }
}

/// 装饰线样式，对应 Skia `SkParagraph` 的 `TextDecorationStyle`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextDecorationStyle {
    #[default]
    Solid,
    /// 双线（在基准位置上下各偏一个线宽）。
    Double,
    /// 点线。
    Dotted,
    /// 虚线。
    Dashed,
    /// 波浪线（用一串重叠小矩形近似正弦）。
    Wavy,
}

/// 装饰线遇到字形墨迹时的行为，对应 Skia `TextDecorationMode`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextDecorationMode {
    /// 直线穿过字形（默认，与 CSS `text-decoration-skip-ink: none` 一致）。
    #[default]
    Through,
    /// 在穿过线的字形处留缺口（Skia `kGaps`，CSS `skip-ink`）。
    Gaps,
}

/// 段落基准方向。`Auto` 由 Unicode BiDi 算法根据首个强方向字符推断。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextDirection {
    #[default]
    Auto,
    Ltr,
    Rtl,
}

/// 字体度量，对应 Skia 的 `SkFontMetrics`。
///
/// 全部是**已经按 `px_size` 缩放好的 DIP 值**，不是字体单位：排版端拿到就能直接用。
/// 基线是 y=0；`ascent` 向上为正、`descent` 向下为负。装饰线的 position 是
/// "在基线下方多少 DIP"（正值），与 `stack.rs` 里 y 向下的坐标系一致。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FontMetrics {
    /// 基线之上的升部（正值）。
    pub ascent: f32,
    /// 基线之下的降部（负值）。
    pub descent: f32,
    /// 行间距（hhea lineGap，正值）。
    pub leading: f32,
    /// x 高度（小写字母 x 的顶到基线）。字体没有该表时为 0。
    pub x_height: f32,
    /// 大写高度（cap height）。字体没有该表时为 0。
    pub cap_height: f32,
    /// 下划线建议粗细。
    pub underline_thickness: f32,
    /// 下划线中心距基线的距离（向下为正）。
    pub underline_position: f32,
    /// 删除线建议粗细。
    pub strikethrough_thickness: f32,
    /// 删除线中心距基线的距离（y 向下有符号值；删除线在基线上方 ⇒ 通常为负）。
    pub strikethrough_position: f32,
}

impl FontMetrics {
    /// 字号对应的自然行高：`ascent - descent + leading`。
    ///
    /// 字体没提供度量时（全 0）返回 0，调用方据此回退到经验值。
    pub fn line_height(self) -> f32 {
        self.ascent - self.descent + self.leading
    }
}

/// 强制行框（strut），对应 Skia 的 `SkStrutStyle`。
///
/// 用来在多字号/多字体混排时把每一行的基线钉在同一套度量上：`force=true` 时
/// 未指定的字段取"半个经验行高"，而不是落回字体自身的度量 —— 这正是 Skia
/// `forceStrutHeight` 的语义。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StrutStyle {
    /// 覆盖升部（DIP，正值）。
    pub ascent: Option<f32>,
    /// 覆盖降部（DIP，正值表示"基线下方"的大小）。
    pub descent: Option<f32>,
    /// 覆盖行间距（DIP）。
    pub leading: Option<f32>,
    /// 强制使用 strut：未指定字段不再回退到字体度量。
    pub force: bool,
}

/// 文字路径，对应 Skia `SkTextBlob` 的 `TextPath` 效果（这里取圆弧子集）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextPath {
    /// 沿圆弧排布；`radius` 为正时向上凸、为负时向下凹。
    Arc { radius: f32 },
}

/// 文字阴影，对应 Skia `TextShadow`（`fColor` / `fOffset` / `fBlurSigma`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextShadow {
    /// 阴影色。
    pub color: Color,
    /// 阴影相对正文的偏移（DIP）。
    pub offset: Point,
    /// 模糊半径（DIP）；靠加宽 SDF 的 smoothstep 过渡带实现，无额外纹理。
    pub blur_sigma: f32,
}

impl Default for TextShadow {
    fn default() -> Self {
        Self {
            color: Color::rgba(0.0, 0.0, 0.0, 0.5),
            offset: Point::new(1.0, 1.0),
            blur_sigma: 0.0,
        }
    }
}

/// `font-style`：字形来源选择斜体 face，没有 face 时由排版端做轮廓/覆盖剪切。
///
/// 这是 `zstyle` 的 `font-style: normal|italic|oblique` 与 `TextStyle` 之间的
/// 规范类型；编译器侧的 `text_extra::FontStyle` 只是它的再导出，保证
/// `PropertyValue::custom` 的 `TypeId` 与这里一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
    Oblique,
}

/// `text-transform`：在 BiDi / 断行之前对文本做的大小写变换。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextTransform {
    #[default]
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

/// `font-optical-sizing`：可变字体 `opsz` 轴是否跟随显示字号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpticalSizing {
    /// 跟随字号（CSS 默认）。
    #[default]
    Auto,
    /// 显式开启，等同 `Auto`。
    On,
    /// 关闭，不写 `opsz` 轴。
    Off,
}

/// `text-stroke` 的颜色一半：字面颜色或主题令牌。
///
/// 与 `TextShadowToken` 一样，令牌在 `Node::text_style` 里按当前主题解析；
/// 这里只负责把 `@token` 原样带到解析阶段，不静默回退成黑色。
#[derive(Debug, Clone, PartialEq)]
pub enum TextStrokeColor {
    Color(Color),
    Token(String),
}

impl TextStrokeColor {
    /// `none` 写法使用的全透明颜色。
    pub fn transparent() -> Self {
        TextStrokeColor::Color(Color::rgba(0.0, 0.0, 0.0, 0.0))
    }
}

/// `text-stroke: <width> <color>` 的**自定义值载荷**（编译器 → 核心）。
#[derive(Debug, Clone, PartialEq)]
pub struct TextStroke {
    pub width: f32,
    pub color: TextStrokeColor,
}

/// 解析后的描边：颜色已由主题令牌解析成真实颜色，可直接送进 quad。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStrokePaint {
    pub width: f32,
    pub color: Color,
}

/// 文本样式。
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    /// 字号（DIP）。
    pub size: f32,
    /// 字重（400 = Regular，600 = Semibold）。
    pub weight: u16,
    /// 字体族名；`None` 用宿主默认。
    pub family: Option<String>,
    /// 行高倍数；`None` 用字体自带值。
    pub line_height: Option<f32>,
    /// 强制行框。`Some` 时优先于字体自带度量（Skia `SkStrutStyle`）。
    pub strut: Option<StrutStyle>,
    /// 字间距（DIP，每个字形步进后追加的额外间距，可为负）。
    ///
    /// 对应 CSS `letter-spacing`。`0.0` 表示不加间距。
    pub letter_spacing: f32,
    /// 词间距（DIP，每个空白字素簇追加的额外间距，可为负）。
    ///
    /// 对应 CSS `word-spacing`，与 [`Self::letter_spacing`] 叠加。
    pub word_spacing: f32,
    /// 每个字形绕自身中心旋转（弧度）；与 `path` 互斥，`path` 优先。
    pub rotation: Option<f32>,
    /// 沿路径排布（当前支持圆弧）。
    pub path: Option<TextPath>,
    /// 断行时允许在单词内按音节加连字符（Skia 的 hyphenation，规则回退版）。
    pub hyphens: bool,
    /// CPAL 调色板索引（COLR v1 彩色字形用）；默认 0。
    pub palette: u16,
    /// 可变字体轴设置：`([四字节 tag], 值)`，如 `(*b"wght", 700.0)`。
    ///
    /// 对应 Skia `SkFontArguments::VariationPosition`。轴不存在时安全忽略。
    pub variations: Vec<([u8; 4], f32)>,
    /// 最大行数；超出时截断末行并加省略号（SkParagraph `max_lines`）。
    pub max_lines: Option<usize>,
    /// 截断用的省略号；`None` 用 `"…"`。
    pub ellipsis: Option<String>,
    /// OpenType 特性开关：`(四字节 tag, 值)`，如 `('t'<<24|'n'<<16|'u'<<8|'m', 1)` 开表格数字。
    ///
    /// 对应 Skia `SkShaper::Feature`。字体默认开启的特性（liga/kern/mark 等）
    /// 会被用户同 tag 的项覆盖，值 0 即关闭。
    pub font_features: Vec<(u32, u32)>,
    /// 水平对齐方式。
    pub text_align: TextAlign,
    /// 段间距（DIP，行与行之间的额外间隙，可为负）。
    ///
    /// 对应 CSS `margin-bottom` 类似的段间距概念。`0.0` 表示无额外间距。
    pub paragraph_spacing: f32,
    /// 字号缩放系数（Windows 的「文本大小」设置会改它）。
    pub scale: f32,
    /// 段落基准方向；默认由 BiDi 自动推断。
    pub direction: TextDirection,
    /// 装饰线；位置相对基线，宽度取该行字形的实际跨度。
    pub decoration: TextDecoration,
    /// 装饰线的视觉样式。
    pub decoration_style: TextDecorationStyle,
    /// 装饰线与字形墨迹相交时的处理（穿过 / 留缺口）。
    pub decoration_mode: TextDecorationMode,
    /// 装饰线粗细（DIP）；`None` 取字体建议值或显示字号的 6%。
    pub decoration_thickness: Option<f32>,
    /// 装饰线粗细的倍率（Skia `fThicknessMultiplier`）。
    pub decoration_thickness_multiplier: f32,
    /// 下划线在基线**下方**的偏移（DIP）；`None` 取显示字号的 12%。
    pub decoration_offset: Option<f32>,
    /// 伪粗体阈值覆盖（SDF 值域）；`None` 用回退链按字重算出的值。
    pub embolden: Option<f32>,
    /// 文字阴影；`None` 不画（默认）。
    pub shadow: Option<TextShadow>,
    /// 字形来源的斜体/倾斜选择；没有对应 face 时由排版端合成剪切。
    ///
    /// 对应 CSS `font-style: normal|italic|oblique`（G03）。
    pub font_style: FontStyle,
    /// 在 BiDi、断行与整形**之前**施加的大小写变换（G06）。
    ///
    /// 变换按字素簇进行，CJK 字符不受影响。
    pub text_transform: TextTransform,
    /// `font-optical-sizing`（G13）：`Auto`/`On` 时把显示字号写进 `variations`
    /// 的 `opsz` 轴，可变字体自动选择匹配的光学尺寸实例。
    pub optical_sizing: OpticalSizing,
    /// `font-size-adjust`（G13）：用 x-height 比调整实际绘制字号。
    ///
    /// `None` 不调整；测量与栅格化都用调整后的字号（`ShapedText::px_size`）。
    pub font_size_adjust: Option<f32>,
    /// 描边（G09）：在字形 quad **之前**发射一圈 SDF 环，再画正文。
    ///
    /// `None` 不描边；颜色已解析（不在这里处理 `@token`）。
    pub text_stroke: Option<TextStrokePaint>,
    /// LCD 子像素排列；`None` 用普通灰度 MSDF。
    ///
    /// # 逐通道覆盖率（已在 shader 落地）
    ///
    /// shader 沿水平方向取三次 MSDF 样本，得到 R/G/B 三个子像素各自的覆盖率，
    /// 分别乘进源颜色的三个通道；alpha 按 Skia 规则对**真实 dst alpha** 取
    /// min/max（`shaders/hlsl/shade.hlsli:403-408`），mode 7 是 Skia 整数 LCD
    /// blit（同文件 `:427-453`，含 `skia_blend_32` 与 mask alpha）。旧的
    /// "固定取 max、拿不到 dst alpha" 说法已过时。
    ///
    /// # 剩余 4 项（不是本字段的缺陷，见 `docs/OUR_TEXT_STATE.md` §7.4）
    ///
    /// 1. 双源 / 逐通道 dst 系数（覆盖率先乘进源 RGB，alpha 仍只取一个 min/max）。
    /// 2. `SkMaskFilter` 的 filtered/unfiltered 重建一致性守卫。
    /// 3. 48 px LCD 上限 + 像素几何 / `Edging`：本层在 quad 发射处按显示字号
    ///    强制灰度（`render::stack`），但尚无打包 strike 描述符 / 相位图集。
    /// 4. `g_dst` 新鲜度：min/max 与 mode 7 依赖真实目标副本。
    pub lcd: Option<crate::paint::LcdOrder>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            size: 14.0,
            weight: 400,
            family: None,
            line_height: None,
            strut: None,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            rotation: None,
            path: None,
            hyphens: false,
            palette: 0,
            variations: Vec::new(),
            max_lines: None,
            ellipsis: None,
            font_features: Vec::new(),
            text_align: TextAlign::Left,
            paragraph_spacing: 0.0,
            scale: 1.0,
            direction: TextDirection::Auto,
            decoration: TextDecoration::default(),
            decoration_style: TextDecorationStyle::default(),
            decoration_mode: TextDecorationMode::default(),
            decoration_thickness: None,
            decoration_thickness_multiplier: 1.0,
            decoration_offset: None,
            embolden: None,
            shadow: None,
            font_style: FontStyle::Normal,
            text_transform: TextTransform::None,
            optical_sizing: OpticalSizing::Auto,
            font_size_adjust: None,
            text_stroke: None,
            lcd: None,
        }
    }
}

impl TextStyle {
    /// 有效字号（应用缩放后的 DIP）。
    pub fn effective_size(&self) -> f32 {
        self.size * self.scale
    }
}

/// 一次排版的结果。
///
/// 只含**度量与位置**，不含字形轮廓 —— 轮廓由宿主在绘制时从自己的字形图集取。
/// 这样 core 不必知道字体的存储格式（`swash` 的 outline 与 `ab_glyph` 的位图
/// 轮廓形状完全不同）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShapedText {
    /// 整体尺寸。
    pub size: Size,
    /// 排出的行。
    pub lines: Vec<Line>,
    /// **本次排版用的字号（像素）**。
    ///
    /// # 为什么必须显式带上，而不能由 `lines` 反推
    ///
    /// 图集按 `(font_id, glyph_id, px_size)` 缓存，所以绘制时必须知道**同一个**字号 ——
    /// 拿错字号会取到另一套位图。
    ///
    /// 它曾经是**反推**的（`stack.rs` 里的 `infer_px_size`：基线 ÷ 1.2，或最大步进
    /// ÷ 0.5）。那个启发式假设「最宽的字形是拉丁窄字符，步进 ≈ 0.5em」，于是
    ///
    /// - 含 **CJK** 的文本：全角步进 ≈ 1em → 反推出 **两倍**字号。16px 的中文被按
    ///   32px 栅格化，而步进仍按 16px 算 —— **字形互相叠压**，一行字挤成一团。
    /// - 只有 `line_height` 自定义（不是默认 1.2）时同样错。
    ///
    /// 那是个**纯拉丁**启发式，而 demo 的文本全是中文 —— 也就是说这条路径一直在产出
    /// 错误结果，且症状（字挤在一起）与「字体不含 CJK」「GPU 没画」都长得像。
    ///
    /// 排版时字号就在手上（`style.effective_size()`），直接存下来即可，没有任何理由
    /// 去猜。
    pub px_size: f32,
}

/// 一行。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Line {
    /// 该行基线位置（相对文本块左上角）。
    pub baseline: Point,
    /// 该行宽度。
    pub width: f32,
    /// 该行的字形位置（相对基线）。
    pub glyphs: Vec<PlacedGlyph>,
    /// 是否是因换行而断开的最后一行（用于省略号处理）。
    pub is_last: bool,
}

/// 一个已定位的字形。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedGlyph {
    /// 字形 id。
    pub glyph_id: u32,
    /// 字形所属字体 id（用于图集查表，支持多字体/回退）。
    pub font_id: u32,
    /// 相对基线的位置。
    pub offset: Point,
    /// 步进宽度。
    pub advance: f32,
    /// 是否来自彩色字体（emoji）——决定绘制时是否忽略主题文本色。
    pub color_glyph: bool,
    /// 伪粗体阈值偏移（SDF 值域），由回退字体在字重不匹配时合成。
    pub embolden: f32,
    /// 该字形绕自身中心的旋转（弧度）；0 = 不旋转。
    pub rotation: f32,
}

/// 截断：把超宽文本裁到 `max_width` 并加省略号。
///
/// 这是 UI 里最常被重写的一段逻辑（表格单元格、按钮标签、文件名列都要），所以
/// 放在核心而不是让每个控件各写一遍。
pub fn ellipsize(
    engine: &mut dyn TextEngine,
    text: &str,
    style: &TextStyle,
    max_width: f32,
) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    if engine.advance_width(text, style) <= max_width {
        return text.to_string();
    }
    // 逐字退，直到加上省略号后能放下。
    let dot = engine.advance_width("…", style);
    let mut kept: String = text.chars().collect();
    while !kept.is_empty() && engine.advance_width(&kept, style) + dot > max_width {
        kept.pop();
    }
    kept.push('…');
    kept
}

/// [`TextEngine`] 的便利扩展。
pub trait TextEngineExt: TextEngine {
    /// 整段文本的步进宽度（不换行）。
    fn advance_width(&mut self, text: &str, style: &TextStyle) -> f32 {
        self.shape(text, style, None).size.width
    }

    /// 测量一段文本在给定宽度下的排版结果。
    fn measure_block(&mut self, text: &str, style: &TextStyle, max_width: f32) -> ShapedText {
        self.shape(text, style, Some(max_width))
    }
}

impl<T: TextEngine + ?Sized> TextEngineExt for T {}

/// 能把排版结果降级成绘制命令的引擎。
///
/// 与 [`TextEngine`] 分开有两个理由：
///
/// 1. **它可以有默认实现** —— [`NullEngine`] 那样没有字体的实现只需什么都不返回，
///    不必为"如何画字形"写一个空方法体。
/// 2. **两个能力可以被分别要求** —— 例如只做布局预计算的宿主只需要 [`TextEngine`]，
///    不该被迫实现绘制。
pub trait TextRender: TextEngine {
    /// 图集内容的修订号。图集**内容**一变就加一。
    ///
    /// # 它是给缓存用的，不是给渲染用的
    ///
    /// 绘制趟缓存了字形四边形，其中含 uv。uv 指向图集里的具体位置，而图集满了
    /// 会 LRU 淘汰并**整体重排** —— 于是「已缓存字形数不变」**推不出**
    /// 「uv 仍然有效」。修订号是唯一可靠的判据。
    ///
    /// 宿主那边早就靠它发现图集变化并强制重绘（`host.rs` 的
    /// `atlas_revision_uploaded`），所以这不是新概念，只是把它补进 trait ——
    /// 绘制趟拿到的是 `&dyn TextRender`，拿不到具体类型。
    ///
    /// # 默认 0
    ///
    /// 替身（无真实图集）永远返回 0：它们的 uv 恒为 `UvRect::FULL`，不存在
    /// 「重排导致 uv 失效」这回事。给个恒定值比逼每个替身编一个计数器好。
    fn atlas_revision(&self) -> u64 {
        0
    }

    /// 把排版结果转成绘制命令所需的字形四边形与图集句柄。
    ///
    /// 返回 `None` = 画不出来（无图集、图集已满、无字体）。**不得**用空 `Vec` 表示
    /// "这段没有字形" —— 那与"整段不可见"是两种不同的故障，调用方需要能区分以便
    /// 给出降级提示。
    fn glyph_quads(
        &mut self,
        shaped: &ShapedText,
        origin: Point,
        style: &TextStyle,
    ) -> Option<(TextureRef, Vec<GlyphQuad>)>;
}

/// 一个空实现，用于测试与「本节点无文本」的情形。
///
/// **定宽**（不是零宽）：核心的测试用它让布局结果可预测，于是能断言"某段文本占多
/// 宽"。零宽版本（找不到字体时的降级）在 [`TextStack::disabled`]。
#[derive(Debug, Default)]
pub struct NullEngine {
    /// 固定每字符宽度；让测量结果可预测，便于断言。
    pub char_width: f32,
}

impl TextEngine for NullEngine {
    fn shape(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>) -> ShapedText {
        let cw = self.char_width * style.effective_size();
        let count = text.chars().count();
        let line_height = style.line_height.unwrap_or(1.2) * style.effective_size();

        // 无界时每行就是整段文本，不该走 `count.max(1)` 那条路 —— 那会把空文本
        // 变成"一行零宽"，而空文本必须能表示成零行。
        let per_line = match max_width {
            Some(max) if cw > 0.0 && max > 0.0 => ((max / cw).floor() as usize).max(1),
            _ => count,
        };
        let line_count = if per_line == 0 {
            0
        } else {
            count.div_ceil(per_line)
        };

        let chars: Vec<char> = text.chars().collect();
        let mut lines = Vec::with_capacity(line_count);
        for i in 0..line_count {
            let chunk: Vec<char> = chars
                .iter()
                .skip(i * per_line)
                .take(per_line)
                .copied()
                .collect();
            let mut x = 0.0f32;
            let glyphs: Vec<PlacedGlyph> = chunk
                .iter()
                .map(|c| {
                    let g = PlacedGlyph {
                        glyph_id: *c as u32,
                        font_id: 0,
                        offset: Point::new(x, 0.0),
                        advance: cw,
                        color_glyph: false,
                        embolden: 0.0,
                        rotation: 0.0,
                    };
                    x += cw;
                    g
                })
                .collect();
            lines.push(Line {
                baseline: Point::new(0.0, (i as f32 + 1.0) * line_height),
                width: chunk.len() as f32 * cw,
                glyphs,
                is_last: i + 1 == line_count,
            });
        }
        ShapedText {
            // 宽度取**最长的一行**，不是"每行容量"。多行文本块的实际宽度由最宽的
            // 那行决定 —— 若用 `per_line * cw`，一个 100 字符的段落被断成 10 行时
            // 会报告 10 字符宽，容器随之算出错误的尺寸。
            size: Size::new(
                lines.iter().map(|l| l.width).fold(0.0f32, f32::max),
                line_count as f32 * line_height,
            ),
            lines,
            // 替身没有图集，但字号照样要带 —— 契约上 `px_size` 必须等于排版时用的
            // 那个值，不能因为「反正用不上」就填 0。
            px_size: style.effective_size(),
        }
    }

    fn advance(&mut self, _ch: char, style: &TextStyle) -> f32 {
        self.char_width * style.effective_size()
    }

    fn line_height(&mut self, style: &TextStyle) -> f32 {
        style.line_height.unwrap_or(1.2) * style.effective_size()
    }
}

/// 由排版结果推导文本块的绘制矩形。
pub fn text_rect(shaped: &ShapedText, origin: Point) -> Rect {
    Rect::new(origin.x, origin.y, shaped.size.width, shaped.size.height)
}

impl TextRender for NullEngine {
    /// 用**单位方块**为每个字形产出占位四边形。
    ///
    /// # 为什么 `NullEngine` 要产出可绘制的四边形
    ///
    /// 它没有真实图集，所以画出来是"每个字一个像素"。但这些四边形有**正确的锚点
    /// 与基线关系** —— 而那恰好是最容易算错的部分（y 翻转方向、基线相对文本块的
    /// 位置、跨行推进）。
    ///
    /// 于是核心里那条契约（"文本节点会产出 `Command::Text`，且字形落在正确位置"）
    /// 能在纯 CPU 上断言，不必等 GPU。若 `NullEngine` 返回 `None` 或零四边形，那些
    /// 断言就只能改用 `TextStack` + 测试字形来源 —— 而**核心保证**
    /// （属性 → 命令 → 坐标）就变成间接验证，间接验证最常见的失效形式就是
    /// "测的是替身，不是真身"。
    ///
    /// # 单位方块而不是真实尺寸
    ///
    /// 用 `char_width × size` 当宽度会让相邻四边形互相重叠（`'m'` 的步进远宽于它的
    /// 墨迹），而用行高当高度会让多行文本的矩形互相压住。单位方块让"位置对不对"
    /// 与"尺寸准不准"解耦：前者由替身断言，后者由有真实图集的实现断言。
    ///
    /// `uv` 指向 (0,0) 那个像素是有意的 —— 它是"我是替身，没有真实图集"的显式
    /// 标记。真实实现给各自的 uv。
    fn glyph_quads(
        &mut self,
        shaped: &ShapedText,
        origin: Point,
        _style: &TextStyle,
    ) -> Option<(TextureRef, Vec<GlyphQuad>)> {
        let cw = self.char_width;
        let quads = quads_from_shaped(shaped, origin, |_, _, _| {
            Some((UvRect::FULL, Point::new(0.0, 0.0), Size::new(cw, 1.0)))
        });
        Some((TextureRef::new(NULL_ATLAS), quads))
    }
}

/// 图集句柄名。`TextStack` 用它产出 [`crate::paint::Command::Text`]，宿主按这个名字
/// 绑定纹理。
///
/// 单一图集、全进程共享 —— 换字体栈意味着换纹理，所以这不是"每个 TextStack 一张"。
pub const ATLAS_NAME: &str = "glyph-atlas";

/// `NullEngine` 的图集句柄。恒定值而非每次新建：宿主侧的栅格化缓存以图集数据的
/// **地址**为键，每帧换一句柄会让缓存每次都落空。
const NULL_ATLAS: &str = "null-atlas";

impl NullEngine {
    /// 供测试断言用：图集句柄名。
    pub const ATLAS: &'static str = NULL_ATLAS;
}

/// 把 `ShapedText` 降级成 `Command::Text` 所需的字形四边形。
///
/// 独立成自由函数（而不是 [`TextStack`] 的方法）是为了让**没有字体的实现**也能产出
/// 命令 —— `NullEngine` 需要断言"文本节点会产出 `Command::Text`"这条契约，而它没有
/// 图集可用；此时 `uv_of` 可以恒返回 `None`（于是产出零四边形但仍有命令），或像
/// 测试那样用固定 uv。
///
/// `uv_of` 的第二个参数是 `(行号, 列号)` —— 同一字形在不同位置可能是不同 uv 吗？
/// 不是（同一字形的位图只有一块）。这个参数存在的唯一理由是让调用方能用它做
/// 稳定排序或调试输出。
pub fn quads_from_shaped(
    shaped: &ShapedText,
    origin: Point,
    uv_of: impl Fn(u32, usize, usize) -> Option<(UvRect, Point, Size)>,
) -> Vec<GlyphQuad> {
    let mut quads = Vec::new();
    for (row, line) in shaped.lines.iter().enumerate() {
        for (col, g) in line.glyphs.iter().enumerate() {
            let Some((uv, offset, size)) = uv_of(g.glyph_id, row, col) else {
                continue;
            };
            // 尺寸全由 `size` 决定 —— **不**从步进推导。
            //
            // 早期版本在没有图集条目时用「步进宽 × 行高」凑一个矩形。那是错的：
            // 步进是**字形之间的间距**，不是字形的宽度。`'m'` 的步进远大于它的墨迹
            // 宽度，于是占位矩形互相重叠；而空白字形（步进非零、墨迹为零）会得到一
            // 个非零矩形，在屏幕上表现为"空格也在画东西"。
            //
            // 所以 `size` 为零就跳过 —— 那是"这个字形没有可见像素"的唯一诚实表达。
            if size.width <= 0.0 || size.height <= 0.0 {
                continue;
            }
            let baseline_x = origin.x + g.offset.x;
            let baseline_y = origin.y + line.baseline.y;
            quads.push(GlyphQuad {
                uv,
                dst: Rect::new(
                    baseline_x + offset.x,
                    // 字体的 y 向上为正，核心的 y 向下为正 → 减。
                    baseline_y - offset.y - size.height,
                    size.width,
                    size.height,
                ),
                color_glyph: g.color_glyph,
                // 替身没有图集，走旧的覆盖率路径（uv 指向 (0,0) 那个像素）。
                mask: GlyphMask::Coverage,
                rotation: 0.0,
                color: None,
                transform: None,
                clip: None,
                kind: crate::render::quad::kind::GLYPH,
            });
        }
    }
    quads
}
