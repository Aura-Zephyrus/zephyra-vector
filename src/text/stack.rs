//! [`TextStack`]：排版 + 断行 + 图集 + 降级 —— 全在 core。
//!
//! 这是文本层的**默认实现**。宿主只提供 [`GlyphSource`]（怎么把字符变成位图），
//! 其余全部由本类型完成：断行、打包、算 uv、产出 [`crate::paint::Command::Text`]。
//!
//! # 为什么不是一个 trait 实现而是具体类型
//!
//! 因为它**没有可替换的地方** —— 它就是"文本层"本身。换掉它意味着换掉整个文本
//! 层，而不是换一个策略。真正需要替换的是它依赖的 [`GlyphSource`]。
//!
//! # 与宿主的关系
//!
//! ```text
//! core                              base
//! ────                              ────
//! TextStack<S: GlyphSource>   ──►   S 的实现（如 ab_glyph）
//!   └ GlyphAtlas（CPU 位图）    ──►   upload_atlas(pixels) 一次
//! ```

use std::borrow::Cow;

use unicode_segmentation::UnicodeSegmentation;

use crate::core::{Color, Point, Rect, Size, UvRect};
use crate::paint::{GlyphMask, GlyphQuad, LcdOrder, TextureRef};

use super::{
    atlas::AtlasRaster,
    hyphenation_opportunities, line_break_opportunities,
    sdf::{from_coverage, sdf_tier, SDF_PADDING, SDF_SPREAD},
    FontMetrics, FontStyle, GlyphAtlas, GlyphSource, Line, OpticalSizing, PlacedGlyph, ShapedText,
    TextAlign, TextDecorationMode, TextDecorationStyle, TextRender, TextStyle, TextTransform,
};

/// 默认行高倍数。字体自带值缺失时用它。
pub const DEFAULT_LINE_HEIGHT: f32 = 1.2;

/// 小字默认"墨量补偿"（SDF 值域，不是屏幕像素）。
///
/// 无 hinting 的轮廓栅格化下，CJK 笔画常只有 1~2 个屏幕像素宽；
/// SDF 的平滑过渡会把这么细的笔画整段冲淡成灰， Core 侧看不到实心笔芯 ——
/// 这正是"发虚、灰晕"的观感来源。DirectWrite/ClearType 会做等价的
/// stem darkening：把覆盖率略往实心方向偏，让细笔画在屏幕上仍有硬核心。
///
/// 只在调用方**没有**显式给 embolden（且字形本身也不是合成粗体）时补这一档；
/// 大字号本身笔芯足够厚，不需要也不该加粗。
///
/// ⚠ 这一档**只用于 17~24px**。13~16px 的 AA 半宽 `w≈0.43..0.46`（见
/// `quad::AA_BAND` 与 `sdf_tier`）， shader 里 `smoothstep(0.5-w-emb, 0.5+w-emb)`
/// 的下界一旦加上 0.25 就变成负数 —— 字形外 `sd≈0` 的像素也拿到两位数百分比
/// 的覆盖率，整行小字糊成一团（真机 gallery 截图确认）。那个字号段的补墨
/// 由 `AbGlyphSource` 的轮廓外扩（`synthetic_bold.rs`）在几何层完成。
/// 文字 AA 过渡带的目标宽度（**显示像素**）。
///
/// shader 里 `coverage = smoothstep(0.5-w-emb, 0.5+w-emb, s)`，`w` 是 SDF 值域上的
/// 半宽，乘回 `2·spread·scale` 就是显示像素。真机对照 Chrome/DirectWrite 渲染同一段
/// 48px 拉丁：竖笔是「4px 实心 + 两侧各约 2px 斜坡」；而沿用四边形的
/// `AA_BAND`(0.75) 只能给到 0.75px 斜坡（大字号上图集档位不随字号增长，`scale`
/// 变大、`w` 被压小）。取 1.0：软沿约 1 显示像素。**不能给到 2.0** —— 实测
/// （真机 hero 48px）两条相邻竖笔的间距只有 3 显示像素，2px 的过渡带（每侧 1px）
/// 会把这段缝隙整段填成 51%~58% 灰（剖面 `230 149 131 237`），笔画之间出现一条
/// 灰线，放大看就是"奇怪阴影"。1.0 时缝隙中间留出约 2px 纯背景。
/// 阈值中点仍是 SDF 的 0.5，
/// 字形轮廓不变，只是把硬边换成灰阶斜坡。
pub const TEXT_AA_BAND_PX: f32 = 1.0;

/// 文字 AA 过渡带的目标宽度（**显示像素**），按**显示字号**收缩。
///
/// # 为什么必须随字号收缩（2026-12-05 真机实测）
///
/// 固定 1.0 显示像素的半宽，对大字号是"4px 实心 + 两侧各 1px 斜坡"（Chrome 口径），
/// 但对小字是**灾祸**：14px CJK 的横笔只有约 1 个屏幕像素高，两侧各 0.875px 的斜坡
/// 直接把整条笔芯吃掉 —— 实测同一条横笔只有 25~30% 亮度，而同字号的竖笔因为合成
/// 粗体被外扩到 5~6px，仍有完整笔芯、98% 亮度。观感就是"横笔发灰、竖笔惨白"，
/// 三张真机截图（设置 / ephyra / 走）全是这一个病征。
///
/// 取字号的 2% 并夹在 `[0.25, 1.0]`：
///
/// - 14px → 0.28px（斜坡收窄到笔芯内沿之外，横笔恢复实心）
/// - 24px → 0.48px
/// - 48px → 0.96px（hero 与 Chrome 标定值一致，观感不变）
///
/// 阈值中点仍是 SDF 的 0.5，字形轮廓不变，只是斜坡宽度换了。
pub fn text_aa_band_px(display_px: f32) -> f32 {
    // 16px 及以下收到 0.15px（细笔画保护），48px 及以上保持标定的 1.0px，
    // 中间线性过渡。曲线而不是"字号 × 2%"：后者在 48px 只有 0.58px，会把 hero
    // 的 Chrome 标定值一起改掉。
    const SMALL_PX: f32 = 16.0;
    const BIG_PX: f32 = 48.0;
    const SMALL_BAND: f32 = 0.15;
    if display_px <= SMALL_PX {
        SMALL_BAND
    } else if display_px >= BIG_PX {
        TEXT_AA_BAND_PX
    } else {
        SMALL_BAND + (display_px - SMALL_PX) / (BIG_PX - SMALL_PX) * (TEXT_AA_BAND_PX - SMALL_BAND)
    }
}

/// 小字默认"墨量补偿"（SDF 值域，不是屏幕像素）：≤
/// [`SDF_EMBOLDEN_MIN_PX`] 的字号在 SDF 阈值上补这一档。
///
/// 之所以只到 16px：那个字号段 `w` 已经 ≥0.375，再叠 0.25 的阈值偏移会把
/// shader 的 smoothstep 下界推到 0 以下，小字整行糊成灰块；补墨主力因此移到
/// 几何层的轮廓外扩（`ab_glyph_source::set_synthetic_bold`）。
///
/// ⚠ **单位是「显示像素」，不是 MSDF 归一化单位。** 每侧期望向外扩张的量。
///
/// 名字里没有 `_PX` 后缀是这个仓库踩过最大的坑：2026-12-05 之前它被当成
/// 归一化 SDF 单位直接塞进 `GlyphMask::embolden`，而 1 个归一化单位 =
/// `2 * SDF_SPREAD` = **16 个图集像素**，于是 24px 字号下每侧糊出近 1 个
/// 显示像素，整行 CJK 焊成实心块。任何使用都必须先过内部的
/// `stem_darken_units`（SDF 值域 ↔ 显示像素换算），不允许直接把本常量传给
/// `GlyphMask`。
pub const SMALL_TEXT_EMBOLDEN: f32 = 0.16;

/// SDF 阈值补偿的可用下限（DIP）。等于或低于这个字号时 `w` 已经 ≥0.375，
/// 再叠加阈值偏移会把 smoothstep 下界推到 0 以下，小字整行糊成灰块；
/// 补墨交给几何层的轮廓外扩。注意这里说的 AA 带是按**显示像素**给的
/// （`text_aa_band_px`），不再是固定的 0.375。
pub const SDF_EMBOLDEN_MIN_PX: f32 = 16.0;

/// 需要补墨的显示字号上限（DIP）。超过这个字号，笔画天然够粗。
pub const STEM_DARKEN_MAX_PX: f32 = 24.0;

/// 图集键里的"CJK 轮廓加粗"标志位。
///
/// 图集是按 `(font, glyph, px)` 缓存的，而 15px 与 20px 共用 128 基准档；
/// 若不加这一位，先栅格化的大字（无合成粗体）会被小字命中，得到错误的细笔画。
/// 合法档位只有 128/256/512，最高位永远空闲。`rasterize` 前会把它掩掉。
const BOLD_FLAG: u32 = 1 << 31;

/// 合成粗体的**档位**位：`ab_glyph_source::set_synthetic_bold` 在 ≤16px 用
/// d=1.8、17~24px 用 d=1.0。只靠 `BOLD_FLAG` 会让 13px 与 24px 的 CJK
/// 共用一份位图（先栅格化的那档被另一档命中），笔画权重随 LRU 淘汰翻转。
const BOLD_AMOUNT_MASK: u32 = 3 << 27;

/// 图集键里的"合成斜体"标志位（G03）。
///
/// 没有 italic face 时字形走横向剪切，必须和正体分开缓存，否则先栅格化的
/// 正体会被斜体请求命中，画面上完全没有倾斜。
const ITALIC_FLAG: u32 = 1 << 30;

/// 图集键里的"描边环"标志位（G09）。
///
/// 环 SDF 与正文 SDF 来自同一轮廓但编码不同，共用键会让正文被环替换。
const STROKE_FLAG: u32 = 1 << 29;

/// 送给 `rasterize_in` 之前必须掩掉的全部图集标志位。
const ATLAS_FLAG_MASK: u32 = BOLD_FLAG | ITALIC_FLAG | STROKE_FLAG | BOLD_AMOUNT_MASK;

/// Skia `SK_MAX_SIZE_FOR_LCDTEXT`：超过这个显示字号 LCD 子像素收益为负，
/// 强制回退灰度（#2.2）。`LcdOrder` 是显示属性，这里只按显示字号判定。
pub const LCD_MAX_PX: f32 = 48.0;

/// 请求 LCD 但在大字号下强制灰度后的实际顺序。
///
/// 48px **可以**用 LCD，49px 起关闭（Skia 的阈值语义 `size > 48`）。
pub fn effective_lcd(display_px: f32, requested: Option<LcdOrder>) -> Option<LcdOrder> {
    if display_px <= LCD_MAX_PX {
        requested
    } else {
        None
    }
}

/// 排版与绘制共用的可变轴集合（C3 路径）。
///
/// `Auto`/`On` 时把 `opsz` 设成**实际绘制字号**；测量与绘制必须拿到同一份，
/// 否则字宽按一个实例算、字形按另一个实例画，出现整体错位。调用方显式给过
/// `opsz` 时尊重调用方。
pub fn effective_variations(style: &TextStyle, px_size: f32) -> Vec<([u8; 4], f32)> {
    let mut variations = style.variations.clone();
    if matches!(
        style.optical_sizing,
        OpticalSizing::Auto | OpticalSizing::On
    ) && !variations.iter().any(|(tag, _)| tag == b"opsz")
    {
        variations.push((*b"opsz", px_size));
    }
    variations
}

/// 合成斜体的剪切系数（正值 = 上半部向右倾斜，约 12°）。
fn italic_shear(style: FontStyle) -> f32 {
    match style {
        FontStyle::Normal => 0.0,
        FontStyle::Italic => 0.21,
        FontStyle::Oblique => 0.27,
    }
}

/// **逐字形**的合成剪切量（FIX 4）。
///
/// 回退链里选出的 face 决定要不要剪切：真斜体 face 的字形已经自带倾角，再剪切
/// 就是双重倾斜；正体 face（例如回退链里的 CJK 字体）没有斜体字形，必须合成。
/// 早先用「整个来源有没有斜体 face」做全局决定，混排时二者必错其一。
///
/// 未登记 face 元数据的来源（单字体替身）继续走旧路径：全斜体 / 全正体段落
/// 的输出逐字节不变。
fn shear_for_glyph(source_has_italic: bool, font_id: u32, style: &TextStyle) -> f32 {
    if source_has_italic && crate::text::fontset::face_is_italic(font_id).unwrap_or(true) {
        0.0
    } else {
        italic_shear(style.font_style)
    }
}

/// 按字素簇施加 CSS `text-transform`（G06）。
///
/// 返回 `Cow`：`none` 时零分配；`uppercase`/`lowercase` 用 `char` 的大小写映射
/// （可展开，如 `ß → SS`，所以结果按字素重建而不是等长替换）；`capitalize`
/// 只把每个词的首个字母大写。CJK / 无大小写字符原样保留。
pub fn transform_text(text: &str, transform: TextTransform) -> Cow<'_, str> {
    match transform {
        TextTransform::None => Cow::Borrowed(text),
        TextTransform::Uppercase | TextTransform::Lowercase => {
            let upper = matches!(transform, TextTransform::Uppercase);
            let mut out = String::with_capacity(text.len());
            for grapheme in text.graphemes(true) {
                for ch in grapheme.chars() {
                    if upper {
                        out.extend(ch.to_uppercase());
                    } else {
                        out.extend(ch.to_lowercase());
                    }
                }
            }
            Cow::Owned(out)
        }
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut start_of_word = true;
            for grapheme in text.graphemes(true) {
                let mut first = true;
                for ch in grapheme.chars() {
                    if start_of_word && first && ch.is_alphabetic() {
                        out.extend(ch.to_uppercase());
                        start_of_word = false;
                    } else {
                        out.push(ch);
                        if !ch.is_alphanumeric() {
                            start_of_word = true;
                        }
                    }
                    first = false;
                }
            }
            Cow::Owned(out)
        }
    }
}

/// 这个字形在当前显示字号下是否需要独立的一份加粗位图。
fn bold_atlas_px(tier: u32, bold: bool) -> u32 {
    if bold {
        // 合成粗体走轮廓外扩，位图与 Regular 分开缓存。
        // 只按是否加粗分档：外扩量是 `0.02 × 档位`，档位已在 `tier` 里。
        // `bold` 由调用方按 `weight > 400 || 小字号 stem darkening` 判定
        // （见 `AbGlyphSource::set_synthetic_bold`），两边必须同一条判据，
        // 否则键与位图不一致。
        tier | BOLD_FLAG | (1u32 << 27)
    } else {
        tier
    }
}

/// 计算这一帧、这个字形的有效 embolden。
fn effective_embolden(
    style: &TextStyle,
    glyph_embolden: f32,
    display_px: f32,
    _is_cjk: bool,
) -> f32 {
    if let Some(v) = style.embolden {
        return v;
    }
    if glyph_embolden != 0.0 || display_px > STEM_DARKEN_MAX_PX {
        return glyph_embolden;
    }
    // 小字补墨（stem darkening）：把 SDF 阈值往实心方向偏 `SMALL_TEXT_EMBOLDEN`，
    // 等效于每侧把轮廓推出去约 0.16 显示像素（14px 实测）。没有它，14px Latin /
    // 13px CJK 的 1px 笔画会被 AA 斜坡劈成两半 —— 真机实测 card-desc（14px Regular）
    // 只有 147 个实心像素却背着 1912 个灰像素，"整行发虚"。
    //
    // 安全性（曾经踩过）：`smoothstep(0.5-aa-emb, 0.5+aa-emb, sd)` 的下界是
    // `0.5-aa-emb`，一旦为负，字形**外侧**的像素也会拿到两位数百分比的覆盖率，
    // 整行糊成灰块。`aa` 由图集档决定：`display_px <= 24` 必然落在 128 档 ⇒
    // `aa = 0.02·tier / (2·spread) = 0.16`，于是 `0.5 - 0.16 - 0.25 = 0.09 > 0`。
    // **这个门禁必须与 `STEM_DARKEN_MAX_PX` 一起看**：再往上（256 档 `aa=0.32`）
    // 下界转负，所以 24px 以上一律不补。
    if display_px <= STEM_DARKEN_MAX_PX {
        stem_darken_units(display_px)
    } else {
        0.0
    }
}

/// 把「每侧向外推多少**显示像素**」换算成 MSDF 归一化单位。
///
/// # 为什么原来的常数是错的（2026-12-05 实测）
///
/// `GlyphMask` 的 `embolden` 不是像素，是**归一化 SDF 单位**：sdf.rs 的编码是
/// `v = 0.5 + distance / (2 * SDF_SPREAD)`，所以 1 个归一化单位 = `2 * SDF_SPREAD`
/// = **16 个图集像素**。而图集是按 `SDF_BASE_PX / display_px` 放大的（24px → 128 档，
/// 约 5.3x），1 个归一化单位在不同字号下对应的显示像素数完全不同。
///
/// 旧代码直接把 `SMALL_TEXT_EMBOLDEN = 0.35` 当常数发下去：
///
/// ```text
/// 24px：0.35 单位 = 5.6 图集 px = 0.95 显示 px / 侧
///   ⇒ smoothstep 区间 [0.0292, 0.2708]，上界离真实边缘 0.5 有 0.23 单位
///   ⇒ 真实边缘外 3.7 个图集 px 就已拿到 100% 覆盖率
///   ⇒ 每侧糊出近 1 个显示像素，24px CJK 的 2px 笔画涨到 4px 并相互焊死
///   ⇒ 整行实心块（用户在 607x367 下截图的现象）
/// ```
///
/// 注释里写的「每侧约 0.16 显示像素」从来没人换算过——现在按量纲算清楚，
/// 并且让区间始终**跨在有效边缘两侧**（`0.5 - aa - emb` 明显大于 0）。
fn stem_darken_units(display_px: f32) -> f32 {
    let px = display_px.max(1.0);
    // 图集光栅缩放：这一档下一次显示像素等于多少个图集像素。
    let raster_scale = sdf_tier(px) as f32 / px;
    (SMALL_TEXT_EMBOLDEN * raster_scale) / (2.0 * SDF_SPREAD)
}

/// 对小字号的 A8 覆盖率做 stem darkening：`a -> 1 - (1-a)^3`。
///
/// # 为什么 A8 路径必须在字节层面补这一道
///
/// 没有它时（`text-probes` 实测的字形区实心率）：
///
/// ```text
///                 mean_a   solid(>=200)
///   14px CJK       62.3       9.3%     <- 细、断、读不出
///   16px CJK       81.2      17.4%
///   24px CJK       80.8      24.5%
/// ```
///
/// 加上 `1-(1-a)^3` 后：
///
/// ```text
///   14px CJK       97.5      28.8%     <- 与 MSDF 路径同量级
///   16px CJK      113.6      39.0%
///   24px CJK       98.6      34.1%
/// ```
///
/// MSDF 路径不需要它，因为那里的实心度来自 `GlyphMask::Msdf { embolden }`
/// 让 shader `smoothstep(0.5-aa-emb, ...)` 平移阈值。Skia A8 路径发的是
/// `GlyphMask::Coverage`（`w = 0, embolden = 0`），shader mode 6 只走
/// `skia_correcting_lut`，没有任何阈值可平移 —— 所以只能在图集字节上补。
///
/// # 为什么是这个形状的曲线
///
/// 先用过 `smoothstep(0, 1, a + 0.32)`（整体平移后再 smoothstep），实测把
/// **接近 0 的边缘像素也抬到 0.30**（alpha=2 变成 77），文字外围糊出一层
/// 灰雾 —— `a + 0.32` 连纯背景都不放过。
///
/// `1 - (1-a)^3` 是胶片曲线：`a=0` 与 `a=1` 都是**精确不动点**，只有中间
/// 被推向上方。展开 `1 - (1-x)^3 = 3x - 3x^2 + x^3 = x(3 - x(3 - x))`：
///
/// ```text
///   a=0.004 (alpha 1)    -> 0.012  低端仅 3 倍增益，不起雾
///   a=0.10               -> 0.271
///   a=0.45               -> 0.833  14px 的 1px 笔画主体，从灰变实
///   a=0.85 (24px 粗笔画) -> 0.997  大字号几乎不动，不会过肥
///   a=1.00               -> 1.000
/// ```
///
/// 低端近似 `3a`（泰勒展开），抗锯齿外缘只有 3 倍而不是 40 倍增益 ——
/// 这正是它与「整体平移」方案的分界。
///
/// # 为什么不做几何外扩
///
/// 试过把 `AbGlyphSource::set_synthetic_bold` 的 `0.02em` 轮廓外扩接到
/// Skia 的 conic 上，实测反而更差（14px mean_a 97.5 -> 82.0）。原因有二：
/// `offset_contour` 的 miter 上限是 `3d`，在 14px 的小字形上会把控制点推得
/// 失真；且 `stack.rs` 里本就写明「本路径按显示字号栅格化原始轮廓，再加粗只会
/// 比 Edge/ClearType 更重」—— 那条设计判断是对的，这里只在**灰度**上补，
/// 不动几何。
fn darken_a8_coverage(mask: &mut [u8], display_px: f32) {
    debug_assert!(
        display_px <= STEM_DARKEN_MAX_PX,
        "darken_a8_coverage 只用于小字号；{display_px} 超过 {STEM_DARKEN_MAX_PX}"
    );
    for a in mask.iter_mut() {
        if *a == 0 || *a == 255 {
            continue; // 不动点，省掉幂运算
        }
        let x = (*a as f32) / 255.0;
        // 1 - (1-x)^3，手写展开避免 powf
        let y = x * (3.0 - x * (3.0 - x));
        *a = (y * 255.0 + 0.5) as u8;
    }
}

/// 再往下就是 `SkFontMetrics` 的 `fAscent - fDescent + fLeading`。
pub fn resolved_line_height(style: &TextStyle, px_size: f32, metrics: Option<FontMetrics>) -> f32 {
    if let Some(mul) = style.line_height {
        return mul * px_size;
    }
    if let Some(strut) = style.strut {
        let m = metrics.unwrap_or_default();
        let half = DEFAULT_LINE_HEIGHT * px_size * 0.5;
        let ascent = strut.ascent.unwrap_or(if strut.force {
            half
        } else if m.ascent > 0.0 {
            m.ascent
        } else {
            half
        });
        let descent = strut.descent.unwrap_or(if strut.force {
            half
        } else if m.descent < 0.0 {
            -m.descent
        } else {
            half
        });
        let leading = strut
            .leading
            .unwrap_or(if strut.force { 0.0 } else { m.leading });
        return ascent + descent + leading;
    }
    match metrics {
        Some(m) if m.line_height() > 0.0 => m.line_height(),
        _ => DEFAULT_LINE_HEIGHT * px_size,
    }
}

/// 往 `quads` 追加一段装饰线，按样式拆成若干 RECT 四边形。
///
/// 顶点布局没有旋转字段，所以 Wavy 用一串**重叠的轴对齐小矩形**沿正弦阶梯排列
/// 来近似；Solid/Double 是最常见路径，Dotted/Dashed 按线宽取节奏。
fn push_decoration(
    quads: &mut Vec<GlyphQuad>,
    x0: f32,
    x1: f32,
    y: f32,
    thickness: f32,
    style: TextDecorationStyle,
) {
    let mut push = |a: f32, b: f32, yy: f32| {
        if b <= a {
            return;
        }
        quads.push(GlyphQuad {
            uv: UvRect::FULL,
            dst: Rect::new(a, yy - thickness * 0.5, b - a, thickness),
            color_glyph: false,
            // RECT 分支不读 mask，填一个合法值即可。
            mask: GlyphMask::Coverage,
            rotation: 0.0,
            color: None,
            transform: None,
            clip: None,
            kind: crate::render::quad::kind::RECT,
        });
    };
    match style {
        TextDecorationStyle::Solid => push(x0, x1, y),
        TextDecorationStyle::Double => {
            push(x0, x1, y - thickness);
            push(x0, x1, y + thickness);
        }
        TextDecorationStyle::Dotted => {
            let d = thickness.max(1.0);
            let step = d * 2.0;
            let mut x = x0;
            while x < x1 {
                push(x, (x + d).min(x1), y);
                x += step;
            }
        }
        TextDecorationStyle::Dashed => {
            let dash = (thickness * 3.0).max(2.0);
            let gap = dash * 0.7;
            let mut x = x0;
            while x < x1 {
                push(x, (x + dash).min(x1), y);
                x += dash + gap;
            }
        }
        TextDecorationStyle::Wavy => {
            let step = (thickness * 1.5).max(2.0);
            let amp = thickness * 0.8;
            let mut x = x0;
            let mut i = 0usize;
            while x < x1 {
                let nx = (x + step * 1.4).min(x1);
                push(x, nx, y + amp * ((i as f32) * 0.9).sin());
                x = nx;
                i += 1;
            }
        }
    }
}

/// 把一个字形放进图集；命中只 `touch`（刷新 LRU），不栅格化。
///
/// `shear` 非 0 时对栅格做合成斜体剪切，`stroke_half_px` 非 0 时另外派生一份
/// 描边环（独立图集键）。两者都作用在**同一份 SDF** 上，因此正文与环的像素
/// 几何天然对齐。
fn ensure_glyph<S: GlyphSource>(
    atlas: &mut GlyphAtlas,
    source: &mut S,
    font_id: u32,
    glyph_id: u32,
    key: u32,
    shear: f32,
    stroke_half_px: f32,
) {
    if atlas.touch(font_id, glyph_id, key).is_some() {
        return;
    }
    let px = key & !ATLAS_FLAG_MASK;
    let r = source
        .rasterize_in(font_id, glyph_id, px)
        .unwrap_or(AtlasRaster {
            offset: Point::new(0.0, 0.0),
            width: 0,
            height: 0,
            sdf: Vec::new(),
            spread: SDF_SPREAD,
            base_px: px as f32,
            is_bitmap: false,
        });
    let r = super::synthetic_bold::shear_sdf(r, shear);
    let ring = (stroke_half_px > 0.0 && !r.sdf.is_empty() && !r.is_bitmap)
        .then(|| super::text_stroke::ring_raster(&r, stroke_half_px));
    atlas.get_or_insert(font_id, glyph_id, key, Some(r));
    if let Some(ring) = ring {
        atlas.get_or_insert(font_id, glyph_id, key | STROKE_FLAG, Some(ring));
    }
}

// ---------------------------------------------------------------------------
// Skia 1:1 纯 Rust 路径（`ZEPHYRA_SKIA_TEXT=1`）。
//
// 这条路径不改变 shader / DXBC：字形遮罩按 Skia 的 A8 覆盖率语义生成，写进
// 现有 RGBA8 图集的 alpha 平面，由 `GlyphMask::Coverage`（shader mode 0）采样。
// 这样 A/B 只切换 CPU 侧算法，GPU 侧逐字节保持一致。
// ---------------------------------------------------------------------------

use std::cell::RefCell;
use std::collections::HashSet;

type CacheQuad = super::text_cache::GlyphQuad;
type CacheKey = super::text_cache::CacheKey;
type ConicContour = super::skia_edges::ConicContour;
type CacheMask = super::text_cache::Mask;
type CacheMode = super::text_cache::MaskMode;
type CacheToken = super::text_cache::AtlasTokenKey;

/// `SkGlyph::PackIDSkPoint` 的 2 bit X 相位：`(frac(x)+1)*4 & 3`
/// （`src/core/SkGlyph.h:148-193`，P05）。
fn skia_phase(pen_x: f32) -> u32 {
    let frac = pen_x - pen_x.floor();
    (((frac + 1.0) * 4.0) as u32) & 3
}

/// `hinting` 解析出的 mask mode → `text_cache` 重新导出的同语义类型。
/// 两者来自同一份 `gpu_oracle.rs` 的 `#[path]` 副本，按 code 显式映射。
fn cache_mode(mode: super::gpu_oracle::MaskMode) -> CacheMode {
    match mode {
        super::gpu_oracle::MaskMode::Coverage => CacheMode::Coverage,
        super::gpu_oracle::MaskMode::Sdf => CacheMode::Sdf,
        super::gpu_oracle::MaskMode::Msdf => CacheMode::Msdf,
        super::gpu_oracle::MaskMode::LcdRgb => CacheMode::LcdRgb,
        super::gpu_oracle::MaskMode::LcdBgr => CacheMode::LcdBgr,
        super::gpu_oracle::MaskMode::ColorRgba => CacheMode::ColorRgba,
    }
}

/// Skia 路径是否产出真正的 LCD16 每通道覆盖率并走 shader mode 7。
///
/// 与 `render/quad.rs::glyph_shape_mode` 的 `GlyphMask::SkiaLcd16 →
/// SKIA_LCD16_MODE(7)` 对齐：只要 Skia 1:1 路径开着，CPU 侧就产出
/// `Mask::Lcd16`（5/6/5 + 12-tap FIR），GPU 侧用单个 correcting LUT
/// 逐通道校正。关闭时逐字节沿用原来的 A8 / MSDF 路径。
#[inline]
fn skia_lcd16_active() -> bool {
    static LCD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LCD.get_or_init(|| {
        super::skia_text_enabled() && std::env::var_os("ZEPHYRA_SKIA_LCD").is_some()
    })
}

/// 图集键：低 16 位显示字号，`phase<<16`，CJK 合成粗体标志 `1<<24`，
/// bit25 是 LCD16（mode 7）标志 —— 切换 A8↔LCD16 时键必然不同，旧遮罩不会命中。
fn skia_atlas_px(display_px: f32, pen_x: f32, cjk: bool) -> u32 {
    (display_px.max(1.0).round() as u32)
        | (skia_phase(pen_x) << 16)
        | if cjk && display_px <= STEM_DARKEN_MAX_PX {
            1 << 24
        } else {
            0
        }
        | if skia_lcd16_active() { 1 << 25 } else { 0 }
}

/// 挂在一座 `TextStack` 上的 Skia 流水线状态。
///
/// `sfnt` 提供字形/轮廓/度量，`shaper` 提供 BiDi + 连字 + 步进，
/// `hinting` 提供 kNone 相位与 roundOut 边界，`coverage_raster` 生成 A8，
/// `text_cache` 负责 strike / mask / bulk token / quad 批次，
/// `skia_math` + `gpu_oracle` 提供字节精确常量与 shader 数学 oracle。
pub struct SkiaTextPipeline {
    /// 与宿主 `GlyphSource::font_data()` 同源的 `(font_id, 字体字节)`；
    /// 第一项是默认字体。多字体回退链按 `font_id` 逐字形取对应字节。
    fonts: Vec<(u32, Vec<u8>)>,
    /// A8 路径保持线性：shader mode 6 负责唯一一次 LUT。
    lut: super::coverage_raster::GammaTables,
    /// LCD16 路径的字节精确 Skia LUT（contrast 0.5 / gamma 0，8×256）。
    /// Skia 在 5/6/5 打包**之前**逐通道查这张表（SkScalerContext.cpp:430-443）。
    correcting_lut: [u8; 2048],
    /// Wave-2 G 已公开 `Mask` / `MaskMode` / `AtlasTokenKey`，这里直接用
    /// `AtlasCache` 做 LRU + 世代语义，不再自建 HashMap 与本地 RGBA 打包。
    cache: RefCell<super::text_cache::AtlasCache>,
    bulk: RefCell<super::text_cache::GlyphDataBulk>,
    /// 本流水线真正产出过遮罩的图集键，用来逐字形选择 Coverage/MSDF 模式。
    produced: RefCell<HashSet<(u32, u32, u32)>>,
    /// `gpu_oracle` 复算的 LUT 探针（Skia 默认 contrast/gamma）。
    pub oracle_byte: u8,
}

impl SkiaTextPipeline {
    fn new(fonts: Vec<(u32, Vec<u8>)>) -> Option<Self> {
        // 字体字节直接来自宿主 `GlyphSource`，不再依赖 `ZEPHYRA_FONT` 环境变量：
        // 多字体回退链里的每一份字体都带自己的 font_id。
        if fonts.is_empty() {
            return None;
        }
        // 构造时就验证 SFNT 可解析；之后每次按需重解析表目录（成本极低）。
        for (_, bytes) in &fonts {
            super::sfnt::FontRef::new(bytes).ok()?;
        }
        // A8 遮罩保持 4× FIR 后的原始覆盖率：shader mode 6 做唯一一次 LUT。
        // LCD16 则在 CPU 侧、565 打包之前查字节精确的 Skia 表；shader mode 7
        // 只做整数 LCD blit（其第二次 LUT 由 shader 所有者同步移除）。
        let lut = super::coverage_raster::GammaTables::linear();
        let contrast = super::skia_math::SK_GAMMA_CONTRAST;
        let gamma = super::skia_math::SK_GAMMA_EXPONENT;
        let correcting_lut = super::skia_math::build_lut(contrast, gamma);
        let row = super::gpu_oracle::skia_build_correcting_lut(
            0,
            contrast,
            super::gpu_oracle::luma_mode_for_gamma(gamma),
            gamma,
        );
        Some(Self {
            fonts,
            lut,
            correcting_lut,
            cache: RefCell::new(super::text_cache::AtlasCache::new(
                super::atlas::ATLAS_SIZE,
                super::atlas::ATLAS_SIZE,
                64 << 20,
            )),
            bulk: RefCell::new(super::text_cache::GlyphDataBulk::new(4096)),
            produced: RefCell::new(HashSet::new()),
            oracle_byte: row[255],
        })
    }

    /// 默认字体 id（回退链的第一份）。
    pub fn font_id(&self) -> u32 {
        self.fonts.first().map(|(id, _)| *id).unwrap_or(0)
    }

    /// 该流水线携带的字体数量。
    pub fn font_count(&self) -> usize {
        self.fonts.len()
    }

    fn font_bytes(&self, font_id: u32) -> Option<&[u8]> {
        self.fonts
            .iter()
            .find(|(id, _)| *id == font_id)
            .map(|(_, b)| b.as_slice())
    }

    /// 已由 Skia 路径产出遮罩的图集键数量（诊断用）。
    pub fn produced_glyph_count(&self) -> usize {
        self.produced.borrow().len()
    }

    fn font(&self, font_id: u32) -> Option<super::sfnt::FontRef<'_>> {
        super::sfnt::FontRef::new(self.font_bytes(font_id)?).ok()
    }

    /// `shaper` 自带一份 `#[path]` 引入的 `sfnt`，其 `FontShapeSource` 只为该类型
    /// 实现；这里给出对应视图，两份解析器读的是同一份字体字节。
    fn shape_font(&self) -> Option<super::shaper::sfnt::FontRef<'_>> {
        super::shaper::sfnt::FontRef::new(self.font_bytes(self.font_id())?).ok()
    }

    /// P20：`shaper` 的 BiDi / GSUB（feature 门控）/ 回退 / 位置结果 → core 的 `ShapedRun`。
    ///
    /// 同时经 `text_cache::merge_runs` 合并相邻同字体 run（O43），
    /// 合并后的顺序即 glyph 的最终视觉顺序。
    /// Wave-2 E 的门控已落地：直接传 `FontRef`，用参考 feature 集整形，
    /// 不再需要此前屏蔽全部替换/连字的 `SafeShapeFont` 适配器。
    fn shape_runs(&self, text: &str, style: &TextStyle) -> Option<Vec<super::ShapedRun>> {
        let size = style.effective_size().max(1.0);
        let font = self.shape_font()?;
        let entry = super::shaper::FontEntry::new(self.font_id(), &font, size);
        let direction = match style.direction {
            super::TextDirection::Auto => super::shaper::TextDirection::Auto,
            super::TextDirection::Ltr => super::shaper::TextDirection::Ltr,
            super::TextDirection::Rtl => super::shaper::TextDirection::Rtl,
        };
        let features = super::shaper::ShapeFeatures::reference();
        let detailed =
            super::shaper::shape_detailed_with_features(text, &[entry], direction, Some(&features));
        if detailed.is_empty() {
            return None;
        }
        // 覆盖缺口：主字体缺字时 shaper 会产出 .notdef(0)。返回 None 让调用方
        // 回退到宿主自己的回退链整形（FontSet 会切到覆盖该字符的字体），
        // 而不是画一屏豆腐块。
        if detailed.iter().any(|r| r.glyphs.contains(&0)) {
            return None;
        }

        // 先扁平化 cluster / font / bidi，顺序与下面交给 merge_runs 的保持一致。
        let mut meta: Vec<(u32, std::ops::Range<usize>, u8)> = Vec::new();
        let mut runs = Vec::with_capacity(detailed.len());
        for r in &detailed {
            for (_, cluster) in r.glyphs.iter().zip(r.clusters.iter()) {
                meta.push((r.font_id, cluster.clone(), r.bidi_level));
            }
            runs.push(super::text_cache::TextRun {
                font_id: r.font_id.min(u16::MAX as u32) as u16,
                positioning: super::text_cache::GlyphPositioning::Full,
                offset_y: 0.0,
                glyphs: r.glyphs.clone(),
                positions: r.positions.iter().map(|p| [p.x, p.y]).collect(),
            });
        }
        let merged = super::text_cache::merge_runs(runs);
        let mut cursor = 0usize;
        let mut out = Vec::with_capacity(merged.len());
        for run in &merged {
            let mut glyphs = Vec::with_capacity(run.glyphs.len());
            let mut pen = 0.0f32;
            for (&gid, pos) in run.glyphs.iter().zip(run.positions.iter()) {
                let advance = super::shaper::FontShapeSource::advance_px(&font, gid, size, 1.0);
                let Some(&(fid, ref cluster, _level)) = meta.get(cursor) else {
                    break;
                };
                cursor += 1;
                // Skia `check_glyph_position` 的同款 NaN-safe 守卫（O38）。
                if !super::text_cache::glyph_position_valid([pos[0], pos[1]]) {
                    continue;
                }
                glyphs.push(super::ShapedGlyph {
                    glyph_id: gid as u32,
                    font_id: fid,
                    cluster: cluster.clone(),
                    advance,
                    offset: Point::new(pos[0] - pen, -pos[1]),
                    color_glyph: false,
                    embolden: 0.0,
                });
                pen += advance;
            }
            let rtl = meta
                .get(cursor.saturating_sub(1))
                .map(|&(_, _, level)| level % 2 == 1)
                .unwrap_or(false);
            out.push(super::ShapedRun {
                glyphs,
                rtl,
                script: "",
            });
        }
        Some(out)
    }

    /// 把缓存里的最终覆盖率按 `text_cache::normalize_mask_for_rgba8` 的规则铺进
    /// 图集的 RGBA8 槽位（四周补 SDF_PADDING 像素的零，供 shader 采样）。
    #[allow(clippy::too_many_arguments)] // 参数与 AtlasRaster 的字段一一对应
    fn padded_raster(
        &self,
        mask: &CacheMask,
        width: usize,
        height: usize,
        offset: Point,
        base_px: f32,
        font_id: u32,
        glyph_id: u32,
        px: u32,
    ) -> AtlasRaster {
        let rgba = super::text_cache::normalize_mask_for_rgba8(mask);
        let pad = SDF_PADDING as usize;
        let (pw, ph) = (width + 2 * pad, height + 2 * pad);
        let mut padded = vec![0u8; pw * ph * 4];
        for y in 0..height {
            for x in 0..width {
                let src = (y * width + x) * 4;
                if src + 4 > rgba.len() {
                    continue;
                }
                let dst = ((y + pad) * pw + x + pad) * 4;
                padded[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
            }
        }
        self.produced.borrow_mut().insert((font_id, glyph_id, px));
        AtlasRaster {
            offset,
            width: width as u32,
            height: height as u32,
            sdf: padded,
            spread: SDF_SPREAD,
            base_px,
            is_bitmap: false,
        }
    }

    /// LCD16 的 Skia 顺序：4× FIR 字节 → **每通道 correcting LUT** → 5/6/5 打包。
    ///
    /// FIR 用 `skia_edges::rasterize_lcd_intermediate_skia`（conic-aware 解析边）
    /// 产生 4× 子样本，再复用 `coverage_raster::pack_4x_h_rows`（byte-exact，
    /// 272/256 墨扩散保留）；这里只在打包前插入 `SkMaskGamma` 的表查找
    ///（`SkScalerContext.cpp:430-443`），之后 shader mode 7 只做整数 LCD blit。
    ///
    /// 行索引按 `SkMaskGamma.h:229-245` 的 `(channel >> 5) * 256`；`src_rgb` 用
    /// REF_VERDICT.md 钉住的 (231,240,244)，三通道 bucket 都是 7。
    fn skia_lcd16_mask(
        &self,
        contours: &[ConicContour],
        scale: f32,
        ink_origin: (f32, f32),
        width: usize,
        height: usize,
        phase: u32,
    ) -> CacheMask {
        const TEXT_RGB: [u8; 3] = [231, 240, 244];
        const SPP: usize = 4;
        let sample_width = (width.saturating_sub(2)) * SPP;
        // 与 `skia_edges` 的 live 测试一致：conics 是**字体单位/y-up**，由
        // scale + ink_origin 折叠成墨迹相对的 y-down 设备坐标；`ink_conics_from_font`
        // 已经做过这一步，若再传它会导致 y 二次翻转、遮罩全空。相位只在这里施加一次。
        let src = super::skia_edges::rasterize_lcd_intermediate_skia(
            contours,
            scale,
            ink_origin,
            (-1, 0),
            width,
            height,
            (phase, 0),
            false,
            SPP,
            super::coverage_raster::FillRule::NonZero,
        );
        let rows = super::coverage_raster::pack_4x_h_rows(&src, sample_width, height, false);
        let buckets = [
            (TEXT_RGB[0] >> 5) as usize * 256,
            (TEXT_RGB[1] >> 5) as usize * 256,
            (TEXT_RGB[2] >> 5) as usize * 256,
        ];
        let mut out = Vec::with_capacity(height * width);
        for row in rows {
            for [r, g, b] in row {
                let corrected = [
                    self.correcting_lut[buckets[0] + r as usize],
                    self.correcting_lut[buckets[1] + g as usize],
                    self.correcting_lut[buckets[2] + b as usize],
                ];
                out.push(super::coverage_raster::pack_888_to_rgb16(
                    corrected[0],
                    corrected[1],
                    corrected[2],
                ));
            }
        }
        CacheMask::Lcd16(out)
    }

    /// P06/P07：`hinting` 决定遮罩格式，`sfnt`+`msdf` 提供轮廓，
    /// `coverage_raster` 产出 4× A8 + FIR 的 A8 覆盖率，`text_cache` 缓存。
    fn raster_glyph(&self, font_id: u32, glyph_id: u32, px: u32) -> Option<AtlasRaster> {
        if glyph_id > u16::MAX as u32 || px == 0 {
            return None;
        }
        // 多字体回退链：按图集键里的 font_id 取对应字体字节。
        let bytes = self.font_bytes(font_id)?;
        let gid = glyph_id as u16;
        // 高 16 位携带 Skia 的 2 bit 子像素相位，bit24 是 CJK 合成粗体标志；
        // 低位是显示字号。
        let size = (px & 0xFFFF) as f32;
        let phase_x = (px >> 16) & 3;
        let phase_x_f = phase_x as f32 / 4.0;
        let font = self.font(font_id)?;
        let upem = font.units_per_em().ok()? as f32;
        // mode 7 要求图集是 5/6/5 每通道覆盖率，所以向 hinting 请求 LcdRgb
        // （RGB 水平排列）；小字号/未知几何原本会被降级成 Coverage，但这里
        // 显式传 RgbH + 单位矩阵，且下面 `a8_from_lcd: false` 强制产出
        // Mask::Lcd16。非 Skia 路径（本函数只在 Skia 路径上调用）请求不变。
        let requested_mode = if skia_lcd16_active() {
            super::gpu_oracle::MaskMode::LcdRgb
        } else {
            super::gpu_oracle::MaskMode::Coverage
        };
        let mask_options = super::hinting::mask_options_for_size(
            requested_mode,
            size,
            super::hinting::PixelGeometry::RgbH,
            super::hinting::Post2x2::identity(),
        );
        // 相位只应用一次：这里把 phase/4 传给 adjust_outline **只为 roundOut 出
        // 正确的整数遮罩盒**（SkGlyph.cpp:693-731 的 RoundingSpec；
        // SkScalerContext.cpp:211-223 的 SaturateGlyphBounds）；我们丢弃它返回的
        // points，真正平移样本的是下面 rasterize_lcd_intermediate 的 phase
        //（SkScalerContext.cpp:915-922 把子像素偏移施加到路径）。二者不是两次平移。
        let rounding =
            super::gpu_oracle::rounding_spec(true, super::gpu_oracle::AxisAlignment::None);
        let adjusted =
            super::hinting::adjust_outline(&font, gid, size, 1.0, phase_x_f, 0.0, rounding).ok()?;
        let w = adjusted.saturated.width as usize;
        let h = adjusted.saturated.height as usize;
        if w == 0 || h == 0 || w > 4096 || h > 4096 {
            return None;
        }
        // FIR 的水平卤绕要在墨迹左右各多 1 像素（SkScalerContext.cpp:637-639），
        // 所以遮罩宽度是 w+2，落点左移 1 像素。
        let mask_w = w + 2;
        // 缓存键必须带真实遮罩格式：mode 7 产出的是 Lcd16，因此即使大字号
        // （>48px）被 mask_options_for_size 降级成 Coverage，也要按 LcdRgb
        // 缓存，否则旧的 A8 条目会被误命中（见 skia_atlas_px 的 bit25）。
        let cache_mode = if skia_lcd16_active() {
            CacheMode::LcdRgb
        } else {
            cache_mode(mask_options.mode)
        };
        let key = CacheKey::new(
            super::text_cache::FontIdentity::from_bytes(bytes),
            CacheToken {
                font_id: font_id.min(u16::MAX as u32) as u16,
                glyph_id: gid,
                phase_x: (phase_x & 3) as u8,
                phase_y: (adjusted.phase_y & 3) as u8,
                mask_mode: cache_mode,
                px_size: size.min(u16::MAX as f32) as u16,
                hinting: 0,
                contrast_internal: super::skia_math::DEFAULT_CONTRAST_Q,
                gamma_internal: super::skia_math::DEFAULT_GAMMA_Q,
            },
        );
        let offset = Point::new(
            adjusted.bbox.left as f32 - 1.0,
            -adjusted.bbox.bottom as f32,
        );

        if let Some(entry) = self.cache.borrow_mut().get(&key) {
            return Some(self.padded_raster(
                &entry.mask,
                mask_w,
                h,
                offset,
                size,
                font_id,
                glyph_id,
                px,
            ));
        }

        // Skia 路径的轮廓源是 conic-aware 解析边（保留 TrueType on/off-curve 标志），
        // 不再是 `msdf::outline_contours` 的 N=8 均匀折线。取**字体单位/y-up**的
        // conic 点（与 `skia_edges` 的 live 测试同口径）；缩放/翻转交给下面的矩阵。
        // HANDOFF 里写的 `ink_conics_from_font` 已经完成缩放与 y 翻转，再送进矩阵会
        // 二次翻转、遮罩全空（实测 Latin/CJK 全零），因此这里用的是 parse_conic_contours。
        let raw_conics = super::skia_edges::parse_conic_contours(bytes, gid, &[]);
        if raw_conics.is_empty() {
            return None;
        }
        let conics = raw_conics;
        let scale = size / upem;
        // Skia 的 blit 原点（SkScalerContext.cpp:635-639）：图集 slot 以字形的
        // **左下角**为原点。`analytic_contour_device_with` 的设备映射是
        // `y = ty - p.y*scale`（skia_edges.rs:396），所以 `ty` 必须取 y-up bbox 的
        // **下沿** `bottom`，才能把最低点平到 y=0、整字形落进 `[0, h)`。
        //
        //   - 曾误用 `bbox.top`（= -4，上沿/负值）：整字形上移出缓冲，`empty`
        //     判定为真，Skia 路径静默回退 MSDF。
        //   - 也曾试 `-bbox.top`：字形整体偏出 mask 底部，只剩约 5% 的墨。
        let ink_origin = (adjusted.bbox.left as f32, adjusted.bbox.bottom as f32);
        // 不做 CJK 合成粗体：那是旧 SDF 路径为「位图缩小后笔画被冲淡」做的补偿。
        // 本路径按显示字号栅格化原始轮廓，再加粗只会比 Edge/ClearType 更重
        // （实测 13~16px CJK 的墨量是 Edge 的 1.2~1.5 倍）。
        // 相位只在栅格化矩阵里施加一次（generate_mask_skia /
        // rasterize_lcd_intermediate_skia 的 phase），conic 点本身不平移。
        // mode 7（LCD16）：4× FIR → Skia LUT → 565，全部在 CPU 完成；
        // mode 6（A8）：4× FIR → (r+g+b)/3，保持原始覆盖率，由 shader 做唯一 LUT。
        let cache_mask = if skia_lcd16_active() {
            self.skia_lcd16_mask(&conics, scale, ink_origin, mask_w, h, phase_x)
        } else {
            let mask = super::skia_edges::generate_mask_skia(
                &conics,
                scale,
                ink_origin,
                (-1, 0),
                mask_w,
                h,
                (phase_x, 0),
                [255, 255, 255],
                &self.lut,
                &super::coverage_raster::LcdConfig {
                    a8_from_lcd: true,
                    ..Default::default()
                },
                super::coverage_raster::FillRule::NonZero,
                false,
            );
            match mask {
                super::coverage_raster::Mask::A8(mut v) => {
                    // 小字加重。A8 路径没有 MSDF 的 `embolden` 可平移阈值，
                    // shader mode 6 的 `skia_correcting_lut` 也不够（14px CJK
                    // 实心率只有 9.3%），只能在这里补。见 `darken_a8_coverage`。
                    if size <= STEM_DARKEN_MAX_PX {
                        darken_a8_coverage(&mut v, size);
                    }
                    CacheMask::A8(v)
                }
                super::coverage_raster::Mask::Lcd16(v) => CacheMask::Lcd16(v),
            }
        };
        let empty = match &cache_mask {
            CacheMask::A8(v) => v.iter().all(|&x| x == 0),
            CacheMask::Lcd16(v) => v.iter().all(|&x| x == 0),
        };
        if empty {
            return None;
        }
        let _ = self.cache.borrow_mut().ensure_mask(
            key,
            cache_mask.clone(),
            mask_w as u32,
            h as u32,
            SDF_PADDING,
            cache_mode,
        );
        let generation = super::text_cache::fnv1a64_bytes(bytes);
        let mut bulk = self.bulk.borrow_mut();
        if bulk.begin(generation) {
            bulk.commit_rebuild(generation);
        }
        let plots = bulk.plot_count();
        bulk.refresh_bulk_if_final(plots);
        drop(bulk);
        Some(self.padded_raster(&cache_mask, mask_w, h, offset, size, font_id, glyph_id, px))
    }
}

fn ensure_skia_glyph(
    pipeline: &SkiaTextPipeline,
    atlas: &mut GlyphAtlas,
    font_id: u32,
    glyph_id: u32,
    px: u32,
) -> bool {
    if atlas.touch(font_id, glyph_id, px).is_some() {
        return true;
    }
    let Some(raster) = pipeline.raster_glyph(font_id, glyph_id, px & !ATLAS_FLAG_MASK) else {
        return false;
    };
    pipeline
        .produced
        .borrow_mut()
        .insert((font_id, glyph_id, px));
    atlas
        .get_or_insert(font_id, glyph_id, px, Some(raster))
        .is_some()
}

/// 文本栈：把字符流变成可绘制的字形。
pub struct TextStack<S: GlyphSource> {
    source: S,
    atlas: GlyphAtlas,
    /// 无字体模式：所有测量返回零、不产出字形。
    disabled: bool,
    /// `ZEPHYRA_SKIA_TEXT=1` 时挂载的纯 Rust 流水线；`None` 时原路径逐字节不变。
    skia: Option<SkiaTextPipeline>,
}

impl<S: GlyphSource> TextStack<S> {
    /// 按宿主字体来源构造 Skia 流水线（开关关闭或没有字体字节时为 `None`）。
    fn skia_pipeline_for(source: &S) -> Option<SkiaTextPipeline> {
        if !super::skia_text_enabled() {
            return None;
        }
        let fonts = source
            .font_data()
            .into_iter()
            .map(|(id, bytes)| (id, bytes.to_vec()))
            .collect();
        SkiaTextPipeline::new(fonts)
    }

    /// 用一个字形来源构造。
    pub fn new(source: S) -> Self {
        let skia = Self::skia_pipeline_for(&source);
        Self {
            source,
            atlas: GlyphAtlas::new(),
            disabled: false,
            skia,
        }
    }

    /// 用指定边长的图集构造。
    ///
    /// 存在的意义是让**淘汰路径**能被端到端测到：`glyph_quads` 的两趟写法之所以
    /// 必要，只有真的触发一次重排才能看出来，而默认的 1K² 图集要放进上万个字形
    /// 才会满。测试用一张小图集，几行就能把那条路跑通。
    ///
    /// ⚠ 生产代码请用 [`Self::new`]：后端建纹理读的是 `atlas::ATLAS_SIZE`，
    /// 自定义边长会让上传尺寸与纹理对不上。
    pub fn with_atlas_size(source: S, side: u32) -> Self {
        let skia = Self::skia_pipeline_for(&source);
        Self {
            source,
            atlas: GlyphAtlas::with_size(side),
            disabled: false,
            skia,
        }
    }

    /// 图集。宿主把它上传成纹理。
    pub fn atlas(&self) -> &GlyphAtlas {
        &self.atlas
    }

    /// 换掉图集的**淘汰策略**（丢谁、按什么顺序重排）。
    ///
    /// 宿主实际持有的是 `TextStack` 而不是 `GlyphAtlas`，所以没有这一层的话
    /// [`super::EvictionPolicy`] 就只是个够不着的契约。
    ///
    /// 换策略**不重建图集**：已有的位图与 uv 全部保留，新策略从下一次放不下时开始
    /// 生效 —— 换策略本身不该让所有幸存者的 uv 失效（那会让宿主白重传一次 4MB）。
    ///
    /// 两种真实动机见 [`super::EvictionPolicy`]: 按可见性淘汰（弹窗打开时不留被遮挡的
    /// 背景文字）、以及"只丢不排"以避开每次淘汰都重传整张图集。
    pub fn set_atlas_policy(&mut self, policy: impl super::EvictionPolicy + 'static) {
        self.atlas.set_policy(policy);
    }

    /// 用指定边长**与淘汰策略**构造。
    ///
    /// 与 [`Self::with_atlas_size`] 的差别只有策略那一个参数；生产路径仍然应该用
    /// [`Self::new`]（后端建纹理读的是 `atlas::ATLAS_SIZE`）。
    pub fn with_atlas_policy(
        source: S,
        side: u32,
        policy: impl super::EvictionPolicy + 'static,
    ) -> Self {
        let skia = Self::skia_pipeline_for(&source);
        Self {
            source,
            atlas: GlyphAtlas::with_policy(side, policy),
            disabled: false,
            skia,
        }
    }

    /// 图集统计。
    pub fn atlas_stats(&self) -> super::AtlasStats {
        self.atlas.stats()
    }

    /// 图集**位图内容**的版本号。
    ///
    /// 宿主靠它决定「要不要把图集重传给 GPU」。⚠ 不要用 `atlas_stats().glyphs`
    /// 代替：淘汰之后字形数可能不变而纹理已整体重排，那样 GPU 会一直用旧图集。
    pub fn atlas_revision(&self) -> u64 {
        self.atlas.revision()
    }

    /// 字形来源（只读）。多字体的应用用它检查覆盖范围。
    pub fn source(&self) -> &S {
        &self.source
    }

    /// 字形来源（可变）。用于枚举可用字形、按 `font_id` 分派等场景。
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    /// 当前是否真的在跑 Skia 1:1 纯 Rust 路径。
    pub fn skia_text_active(&self) -> bool {
        self.skia.is_some()
    }

    /// Skia 流水线诊断句柄（仅在开关生效且字体可读时为 `Some`）。
    pub fn skia_pipeline(&self) -> Option<&SkiaTextPipeline> {
        self.skia.as_ref()
    }

    /// **无字体模式**：不产出任何字形，所有测量返回零尺寸。
    ///
    /// 用于"这台机器找不到字体"的降级 —— 文本节点于是既不占空间也不绘制，其余
    /// 节点完全不受影响。这比 panic 好得多：后者让"没装字体"变成"程序不能跑"。
    pub fn disabled(source: S) -> Self {
        Self {
            source,
            atlas: GlyphAtlas::new(),
            disabled: true,
            skia: None,
        }
    }

    /// 排版：显式换行 + UAX #14 自动断行 + 按字素簇整形。
    ///
    /// `line_break_opportunities` 给出合法断点；当段内没有任何合法断点能放下时
    /// （例如一长串没有空格的字母），退化为按字素簇强断，保证不会生成空行或死循环。
    fn layout(
        &mut self,
        text: &str,
        style: &TextStyle,
        px_size: f32,
        max_width: Option<f32>,
    ) -> Vec<Line> {
        use unicode_segmentation::UnicodeSegmentation;

        let mut lines: Vec<Line> = Vec::new();
        let paragraphs: Vec<&str> = text.split('\n').collect();
        let paragraph_count = paragraphs.len();

        for (pi, para) in paragraphs.into_iter().enumerate() {
            // 字素簇边界与各自的近似宽度（仅用于断行决策）。
            let mut bounds: Vec<usize> = para.grapheme_indices(true).map(|(i, _)| i).collect();
            bounds.push(para.len());
            let mut cluster_widths = Vec::with_capacity(bounds.len().saturating_sub(1));
            for w in bounds.windows(2) {
                let slice = &para[w[0]..w[1]];
                let width: f32 = slice
                    .chars()
                    .map(|ch| {
                        // 多字体回退时宽度必须按"最终会用的那份字体"算，否则换行
                        // 决策与实际排出的字形步进不一致。
                        let (font_id, id) = self.source.glyph_in(ch, style);
                        self.source.advance_in(font_id, id, px_size)
                            + style.letter_spacing
                            + if ch.is_whitespace() {
                                style.word_spacing
                            } else {
                                0.0
                            }
                    })
                    .sum();
                cluster_widths.push(width);
            }
            let mut breaks = line_break_opportunities(para);
            // 连字符断点：只在断词处插入 '-'，词末（段落/空格）不变。
            let hyphen_breaks: Vec<usize> = if style.hyphens {
                let h = hyphenation_opportunities(para);
                for &p in &h {
                    if let Err(i) = breaks.binary_search(&p) {
                        breaks.insert(i, p);
                    }
                }
                h
            } else {
                Vec::new()
            };

            let mut start = 0usize;
            loop {
                let mut end = para.len();
                if let Some(max) = max_width {
                    if start < para.len() {
                        let mut acc = 0.0f32;
                        let mut best = None;
                        for (i, &b) in bounds.iter().enumerate().skip(1) {
                            if b <= start {
                                continue;
                            }
                            acc += cluster_widths[i - 1];
                            if acc > max {
                                break;
                            }
                            if breaks.binary_search(&b).is_ok() {
                                best = Some(b);
                            }
                        }
                        if let Some(b) = best {
                            end = b;
                        } else {
                            // 没有合法断点：按字素簇强断，且至少放一个簇。
                            let mut acc = 0.0f32;
                            let mut last = bounds
                                .iter()
                                .find(|&&b| b > start)
                                .copied()
                                .unwrap_or(para.len());
                            let mut first = true;
                            for (i, &b) in bounds.iter().enumerate().skip(1) {
                                if b <= start {
                                    continue;
                                }
                                let w = cluster_widths[i - 1];
                                if !first && acc + w > max {
                                    break;
                                }
                                acc += w;
                                last = b;
                                first = false;
                            }
                            end = last;
                        }
                    }
                }

                let line_text = &para[start..end];
                // Skia 路径：BiDi / 连字 / kern / 回退由 shaper 决定，再按
                // text_cache 的 run-merge 结果排序；失败时逐字节退回原整形器。
                let skia_runs = self
                    .skia
                    .as_ref()
                    .and_then(|p| p.shape_runs(line_text, style));
                let runs = match skia_runs {
                    Some(r) => r,
                    None => self.source.shape(line_text, style),
                };

                let mut glyphs: Vec<PlacedGlyph> = Vec::new();
                // 与 glyphs 平行：该字形的字素簇是否以空白开头（两端对齐的拉伸点）。
                let mut break_after: Vec<bool> = Vec::new();
                let mut pen = 0.0f32;
                let mut seen_clusters = std::collections::HashSet::new();
                for run in runs {
                    for g in run.glyphs {
                        let is_space = line_text[g.cluster.start..]
                            .chars()
                            .next()
                            .is_some_and(char::is_whitespace);
                        // 字间距按字素簇而不是按字形：连字合成的多个字符只算一次。
                        let spacing = if seen_clusters.insert(g.cluster.start) {
                            style.letter_spacing + if is_space { style.word_spacing } else { 0.0 }
                        } else {
                            0.0
                        };
                        glyphs.push(PlacedGlyph {
                            glyph_id: g.glyph_id,
                            font_id: g.font_id,
                            // x_offset 是 GPOS 的临时偏移，不改变 pen；y 取 core 的 y-down。
                            offset: Point::new(pen + g.offset.x, g.offset.y),
                            advance: g.advance + spacing,
                            color_glyph: g.color_glyph,
                            embolden: g.embolden,
                            rotation: 0.0,
                        });
                        break_after.push(is_space);
                        // 间距计入行宽：否则对齐与断行用的宽度与实际字形跨度不一致。
                        pen += g.advance + spacing;
                    }
                }

                // 在音节断点处断行 ⇒ 行尾补一个连字符字形。
                if end < para.len() && hyphen_breaks.binary_search(&end).is_ok() {
                    let (fid, hid) = self.source.glyph_in('-', style);
                    let adv = self.source.advance_in(fid, hid, px_size) + style.letter_spacing;
                    glyphs.push(PlacedGlyph {
                        glyph_id: hid,
                        font_id: fid,
                        offset: Point::new(pen, 0.0),
                        advance: adv,
                        color_glyph: false,
                        embolden: 0.0,
                        rotation: 0.0,
                    });
                    break_after.push(false);
                    pen += adv;
                }

                let is_last = pi + 1 == paragraph_count && end >= para.len();
                // Justify：把剩余宽度均摊到空白簇上，末行保持左对齐（CSS 行为）。
                if style.text_align == TextAlign::Justify && !is_last {
                    if let Some(max) = max_width {
                        let extra = max - pen;
                        let breaks = break_after.iter().filter(|&&b| b).count();
                        if extra > 0.0 && breaks > 0 {
                            let per = extra / breaks as f32;
                            let mut shift = 0.0f32;
                            for (i, g) in glyphs.iter_mut().enumerate() {
                                g.offset.x += shift;
                                if break_after[i] {
                                    shift += per;
                                }
                            }
                            pen += extra;
                        }
                    }
                }

                lines.push(Line {
                    baseline: Point::new(0.0, 0.0),
                    width: pen,
                    glyphs,
                    is_last,
                });

                if end >= para.len() {
                    break;
                }
                start = end;
            }
        }
        lines
    }
}

impl<S: GlyphSource> TextStack<S> {
    /// 排版并填好基线。
    fn shape_impl(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>) -> ShapedText {
        if self.disabled {
            return ShapedText {
                size: Size::new(0.0, 0.0),
                lines: Vec::new(),
                px_size: 0.0,
            };
        }
        // G06：大小写变换必须在 BiDi / 断行 / 整形之前完成，否则字素簇边界与
        // `line_break_opportunities` 的偏移都会指向变换前的文本。`none` 是 Cow::Borrowed。
        let transformed = transform_text(text, style.text_transform);
        let text = transformed.as_ref();

        self.source.set_palette(style.palette);
        let base_px = style.effective_size().max(1.0);
        // G13 / font-size-adjust：CSS 语义是"把 x-height 比调整到给定值"。
        // 用 base_px 下量到的 x_height 求实际字号；测量与绘制都用同一个 px_size。
        let base_metrics = self.source.metrics(base_px);
        let px_size = match style.font_size_adjust {
            Some(adjust) if adjust.is_finite() && adjust > 0.0 => match base_metrics {
                Some(m) if m.x_height > 0.0 => (base_px * adjust * base_px / m.x_height).max(1.0),
                _ => base_px,
            },
            _ => base_px,
        };
        // C3 + G13 / font-optical-sizing：opsz 轴用实际绘制字号，且排版与绘制
        // 必须共用同一份轴设置。
        let variations = effective_variations(style, px_size);
        self.source.set_variations(&variations);
        let metrics = if (px_size - base_px).abs() > 1e-6 {
            self.source.metrics(px_size)
        } else {
            base_metrics
        };
        let line_height = resolved_line_height(style, px_size, metrics);

        // 空文本：返回**零行**而不是"一行空行"。
        //
        // 后者会让空标签占掉一个行高的空间 —— 于是一个空 `Text` 节点在垂直堆叠里
        // 凭空多出 16.8px 的间隙，而这种间隙在截图里看不出来源。零行才能让「没有
        // 内容」与「没有高度」等价。
        if text.is_empty() {
            return ShapedText {
                size: Size::new(0.0, 0.0),
                lines: Vec::new(),
                px_size,
            };
        }

        let mut lines = self.layout(text, style, px_size, max_width);

        // 最大行数：超出时截断，并在末行补省略号（SkParagraph 的 max_lines +
        // ellipsis）。补之前先把放不下的尾字退掉，保证"正文 + 省略号"仍在
        // max_width 内；否则截断后的行会比容器还宽。
        if let Some(limit) = style.max_lines {
            if lines.len() > limit {
                lines.truncate(limit);
                if let Some(last) = lines.last_mut() {
                    let ell = style.ellipsis.as_deref().unwrap_or("…");
                    let mut ell_glyphs = Vec::new();
                    let skia_ell = self.skia.as_ref().and_then(|p| p.shape_runs(ell, style));
                    let ell_runs = match skia_ell {
                        Some(r) => r,
                        None => self.source.shape(ell, style),
                    };
                    for run in ell_runs {
                        for g in run.glyphs {
                            ell_glyphs.push(PlacedGlyph {
                                glyph_id: g.glyph_id,
                                font_id: g.font_id,
                                offset: Point::new(g.offset.x, g.offset.y),
                                advance: g.advance,
                                color_glyph: g.color_glyph,
                                embolden: g.embolden,
                                rotation: 0.0,
                            });
                        }
                    }
                    let ell_width: f32 = ell_glyphs.iter().map(|g| g.advance).sum();
                    if let Some(max) = max_width {
                        while !last.glyphs.is_empty() && last.width + ell_width > max {
                            let removed = last.glyphs.pop().expect("非空");
                            last.width = (last.width - removed.advance).max(0.0);
                        }
                    }
                    for mut g in ell_glyphs {
                        g.offset.x += last.width;
                        last.width += g.advance;
                        last.glyphs.push(g);
                    }
                    last.is_last = true;
                }
            }
        }

        // 填基线与水平对齐：逐行下移一个行高，并按 text_align 给每行加 x 偏移。
        //
        // 对齐以 `max_width` 为容器宽度：Left=0, Center=0.5, Right=1。
        // `max_width` 为 None 时只有一行，宽度已是文本宽度，不做对齐。
        let align_factor = match style.text_align {
            // Justify 的额外宽度已在 layout() 里摊到空白上，这里不能再整体平移。
            TextAlign::Left | TextAlign::Justify => 0.0,
            TextAlign::Center => 0.5,
            TextAlign::Right => 1.0,
        };
        // 行距（含段间距）：相邻两行基线之间的距离。
        let line_pitch = line_height + style.paragraph_spacing;
        for (i, line) in lines.iter_mut().enumerate() {
            line.baseline = Point::new(0.0, (i as f32 + 1.0) * line_pitch);
            if let Some(max) = max_width {
                let x_offset = (max - line.width) * align_factor;
                if x_offset != 0.0 {
                    for g in line.glyphs.iter_mut() {
                        g.offset.x += x_offset;
                    }
                }
            }
        }

        // 旋转 / 圆弧路径：给每个字形算自身旋转角（以及圆弧上的垂直偏移）。
        if style.rotation.is_some() || style.path.is_some() {
            for line in &mut lines {
                let half = line.width * 0.5;
                for g in &mut line.glyphs {
                    match style.path {
                        Some(super::TextPath::Arc { radius }) if radius.abs() > 1.0 => {
                            let sign = radius.signum();
                            let r = radius.abs();
                            let x = (g.offset.x + g.advance * 0.5 - half).clamp(-r + 1.0, r - 1.0);
                            let sag = r - (r * r - x * x).max(0.0).sqrt();
                            g.offset.y -= sign * sag;
                            g.rotation = -sign * (x / r).asin();
                        }
                        _ => g.rotation = style.rotation.unwrap_or(0.0),
                    }
                }
            }
        }

        // 宽度取**最长的一行**，不是"每行容量"。
        let width = lines.iter().map(|l| l.width).fold(0.0f32, f32::max);
        // 总高度 = (行数-1) × 行距 + 第一行行高。
        let height = if lines.is_empty() {
            0.0
        } else {
            (lines.len() as f32 - 1.0) * line_pitch + line_height
        };
        ShapedText {
            size: Size::new(width, height),
            lines,
            // 排版时字号就在手上，直接带下去。`glyph_quads` 靠它查图集 ——
            // 曾经那里是**反推**的，而那条启发式只对纯拉丁成立（含 CJK 时错一倍）。
            px_size,
        }
    }
}

impl<S: GlyphSource> super::TextEngine for TextStack<S> {
    fn shape(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>) -> ShapedText {
        self.shape_impl(text, style, max_width)
    }

    fn advance(&mut self, ch: char, style: &TextStyle) -> f32 {
        if self.disabled {
            return 0.0;
        }
        // ★ H3：字形 id 是**字体局部**的，跨字体无意义。回退链（FontSet）里 '中'
        // 的 glyph id 来自 font N，而旧的 `self.source.advance(id, px)` 在 FontSet
        // 的实现里被解释成"问第一份字体" ⇒ 用 font 0 的度量查 font N 的字形 id，
        // 得到无关宽度，光标/前缀宽度错位（画廊的输入框 prefix 就走这里）。
        //
        // Chromium 的不变量：`shape_result_run.h` 把 FontData 存在 GlyphData 旁边；
        // 这里等价地先用 `glyph_in` 拿到字形**自己的** font_id，再走 `advance_in`。
        let px = style.effective_size().max(1.0);
        let (font_id, glyph_id) = self.source.glyph_in(ch, style);
        self.source.advance_in(font_id, glyph_id, px)
            + style.letter_spacing
            + if ch.is_whitespace() {
                style.word_spacing
            } else {
                0.0
            }
    }

    fn line_height(&mut self, style: &TextStyle) -> f32 {
        if self.disabled {
            return 0.0;
        }
        let px = style.effective_size().max(1.0);
        resolved_line_height(style, px, self.source.metrics(px))
    }
}

impl<S: GlyphSource> TextRender for TextStack<S> {
    /// # 为什么先展平再打包
    ///
    /// `self.source` 与 `self.atlas` 的可变借用不能同时存在（都是 `self` 的字段）。
    /// 而"问来源要几何"与"交给图集打包"必须交替进行 —— 每问一个字形就要打包一个。
    ///
    /// 所以顺序是：先一次性把所有几何问出来（只借 source），再统一打包（只借
    /// atlas）。代价是多一个 `Vec` 与每字形一次 `coverage` 克隆；换来的是不需要
    /// `unsafe`、不需要 `Rc<RefCell>`、也不需要"回调可重复调用"这种隐晦约束。
    ///
    /// # ⚠ 打包必须分**两趟**，不能边放边读
    ///
    /// 第一趟把所有字形都放进图集，第二趟才读 uv 拼四边形。
    ///
    /// 原因是**淘汰会重排整张图集**：一旦某个字形放不下，`GlyphAtlas` 会丢掉最久未用
    /// 的那些、把幸存者重新排一遍，于是**所有幸存的 uv 都变了**。如果边放边读，第一趟
    /// 早期读到并已经写进 `quads` 的 uv 就会指向后来被别人占用的位置 ——
    /// 画面上是「几个字换成了别的字」，然后随淘汰时机随机变化。那不是崩溃，所以更贵。
    ///
    /// 两趟之后就稳定了：第一趟结束时图集不再变化，第二趟只读不写（不再插入 ⇒ 不再
    /// 淘汰），uv 在整趟循环里都是对的。
    ///
    /// # ⚠⚠ 第一趟必须**先查图集**，命中就不能栅格化
    ///
    /// 这一条是本函数里最贵的性能判据，量级差得很远：`rasterize` 要做完整的字体
    /// 轮廓提取 + 抗锯齿栅格化（ab_glyph 的 `outline_glyph` → `draw`），而
    /// `get_or_insert` 命中缓存时会把刚算出来的位图**直接丢掉**。
    ///
    /// 原先的实现无条件先 `rasterize` 再 `get_or_insert`，于是**稳态下每帧都要把
    /// 全部可见字形重新栅格化一遍**，哪怕一个字都没变。实测（demo 113 个字形四边形）
    /// 它独占 `paint` 阶段的 85%，整帧 1.1ms → 优化后 0.13ms。
    ///
    /// 这类"算出来只是为了扔掉"的浪费有一个共同特征：**功能完全正确**，所以任何
    /// 功能测试都抓不到它，只有计时能。
    ///
    /// 跳过栅格化时**仍要 `touch`**（刷新 LRU 时间戳），否则静止一段时间后第一次
    /// 更新会引发连锁淘汰 + 整张图集重排 → 所有 uv 变化 → 一次 4MB 重传。理由见
    /// [`crate::text::GlyphAtlas::touch`]。
    fn glyph_quads(
        &mut self,
        shaped: &ShapedText,
        origin: Point,
        style: &TextStyle,
    ) -> Option<(TextureRef, Vec<GlyphQuad>)> {
        if self.disabled || shaped.lines.is_empty() {
            return None;
        }
        // 图集按**栅格化基准字号**缓存：SDF 与显示字号无关，所有字号共用一套位图。
        // `ShapedText::px_size` 是显示字号，只用来算绘制时的缩放，不再参与图集查找。
        let display_px = shaped.px_size;
        debug_assert!(
            display_px > 0.0,
            "ShapedText::px_size 为 0 —— 排版时没填？手搭的 ShapedText 要自己填"
        );
        // 绘制前同步可变轴：栅格化与 MSDF 轮廓都必须用与排版同一份实例。
        // opsz 由 effective_variations 按 display_px 重算，不能读 style.variations
        // 原样（那会把排版时写入的 opsz 丢掉，测量与绘制实例不一致）。
        let variations = effective_variations(style, display_px);
        self.source.set_variations(&variations);
        self.source.set_palette(style.palette);
        // 小字号 CJK 的轮廓级合成粗体：图集还没有这份字形时才会真正栅格化，
        // 所以必须在第一趟之前设好（见下方 ensure_glyph）。
        self.source.set_synthetic_bold(display_px, style.weight);
        // 按显示字号选 SDF 基准档：大字号用 128/256，保证只缩小不放大。
        let tier = sdf_tier(display_px);
        // 加粗位图用独立键：`px` 仍是逻辑基准档，供装饰线等只读路径使用。
        let px = tier;
        // G03 / FIX 4：剪切必须**逐字形**决定。回退链可能同时含真斜体 face
        // （拉丁）与正体 face（CJK）：前者已由字体选择换过 font_id，不能再剪；
        // 后者仍要合成。下面的图集键与 `ensure_glyph` 的 shear 都用逐字形值，
        // 否则会取到另一份位图（或两份位图内容相同）。
        let source_has_italic = self.source.has_italic_face();
        // G09：描边宽度按 tier/display 比换算到 SDF 基准像素。
        let stroke_half_px = match style.text_stroke {
            Some(stroke) => {
                super::text_stroke::width_in_base_px(stroke.width, px as f32, display_px) * 0.5
            }
            None => 0.0,
        };
        // #2.2：大字号 LCD 退化灰度，单元 48px 仍可用。
        let lcd = effective_lcd(display_px, style.lcd);
        // 注意：图集键用的是每个字形自带的 `font_id`，支持多字体/回退场景。

        // 归一化用图集**实际**的边长，而不是全局 `ATLAS_SIZE`。
        //
        // 曾经写死 `ATLAS_SIZE`：`GlyphAtlas` 记的 uv 是像素，两者必须一致。用固定
        // 常量的话，一旦图集边长与常量不同，所有 uv 会整体偏移一个比例 —— 而那是
        // "字形出现在错误的位置/大小"，看起来像打包 bug。
        let inv = 1.0 / self.atlas.size() as f32;

        // Skia 覆盖率遮罩按**显示字号 + 2 bit 相位**栅格化：从 128px SDF 档缩到
        // 15px 会把细笔画平均成灰；而只按整数位置栅格化又会在小数落点上被 GPU
        // 双线性抹糊。两种都做了，绘制端再把字形吸附到整数设备位置。
        let mut skia_flags: Vec<bool> = Vec::new();

        // ---- 第一趟：把字形全部放进去。----
        //
        // 遍历顺序与 `shaped.lines` 严格一致，第二趟的游标才认得。
        //
        // 空白字形也占一个位置（零尺寸），以保持游标对齐 —— 若在这里跳过，后面
        // 所有字形都会取到**上一个**的位图，于是整段文字显示成同一个字反复出现。
        // 这类 bug 极难从截图里定位，因为它看起来"基本是对的"。
        //
        // ⚠ 两条路径的**顺序不可交换**：命中缓存的也要走一趟（`touch`），否则上面
        // 那条"静止后连锁淘汰"的坑就回来了。
        for line in &shaped.lines {
            for g in &line.glyphs {
                // FIX 4：每个字形各自算剪切与图集键，混排里真斜体与正体不再互相污染。
                let shear = shear_for_glyph(source_has_italic, g.font_id, style);
                let italic_key = if shear != 0.0 { ITALIC_FLAG } else { 0 };
                // COLR 字形在 `rasterize` 里已把整张 paint graph 合成进**基字形**的
                // RGBA 图集条目，这里只需入基字形；不再按层展开。
                // 与 `AbGlyphSource::set_synthetic_bold` 以及第二趟 `emit` 里的 `key_px`
                // **同一条判据**：`weight > 400` 或小字号（≤24px）的 stem darkening
                // 都走轮廓外扩。这里曾只写 `style.weight > 400`，于是第一趟按
                // `tier` 插、第二趟按 `tier | BOLD_FLAG` 查，`atlas.get` 全部
                // `None` —— 侧栏与卡片整片文字消失（真机截图可复现）。
                let want_bold = style.weight > 400 || display_px <= STEM_DARKEN_MAX_PX;
                let key_px = bold_atlas_px(px, want_bold) | italic_key;
                let skia_px = skia_atlas_px(
                    display_px,
                    g.offset.x,
                    self.source.is_cjk(g.font_id, g.glyph_id),
                );
                // 合成斜体必须走 SDF + shear 路径：Skia 的 5/6/5 位图没有
                // 可重采样的有符号距离场，强行送进去只会得到彩边。
                let skia_done = shear == 0.0
                    && self.skia.as_ref().is_some_and(|p| {
                        ensure_skia_glyph(p, &mut self.atlas, g.font_id, g.glyph_id, skia_px)
                    });
                skia_flags.push(skia_done);
                if !skia_done {
                    ensure_glyph(
                        &mut self.atlas,
                        &mut self.source,
                        g.font_id,
                        g.glyph_id,
                        key_px,
                        shear,
                        stroke_half_px,
                    );
                }
            }
        }

        // ---- 第二趟：只读 uv，拼四边形。----
        //
        // 这一趟**不再插入** ⇒ 不会淘汰 ⇒ uv 稳定。用 `get` 而不是 `get_or_insert`：
        // 万一第一趟里被淘汰掉了，这里就该跳过它（`None`），而不是又插一次把别人
        // 挤掉 —— 那会让"谁留下来"随遍历顺序漂移。
        //
        // ⚠ **不能**用 `touch` 顶替 `get`：那会在淘汰掉某个字形时把它**重新插回来**
        // （`touch` 只在命中时返回 `None`，不做插入，所以其实等价）—— 但语义上
        // 第二趟就该纯读。任何"顺便插一下"的行为都会让"这一趟不改变图集"的前提
        // 失效，而那条前提正是两趟写法成立的原因。
        let mut quads = Vec::new();
        let mut skia_iter = skia_flags.into_iter();
        for line in &shaped.lines {
            let baseline_y = origin.y + line.baseline.y;
            for g in &line.glyphs {
                // 与第一趟**同一个**逐字形决策：这里读图集时键必须完全一致。
                let italic_key = if shear_for_glyph(source_has_italic, g.font_id, style) != 0.0 {
                    ITALIC_FLAG
                } else {
                    0
                };
                // Skia 相位遮罩画在整数设备位置；非 Skia 字形保留浮点落点。
                let baseline_x = if self.skia.is_some() {
                    origin.x + g.offset.x.floor()
                } else {
                    origin.x + g.offset.x
                };
                // 一个字形可能是彩色字形（COLR），那时它展开成多层 quad；
                // 每层就是一个普通 glyph id + 调色板颜色。
                let mut emit = |gid: u32,
                                color: Option<Color>,
                                color_glyph: bool,
                                colr_transform: Option<[f32; 6]>,
                                colr_clip: Option<Rect>| {
                    let is_skia = skia_iter.next().unwrap_or(false);
                    let is_cjk = self.source.is_cjk(g.font_id, gid);
                    let key_px = if is_skia {
                        skia_atlas_px(display_px, g.offset.x, is_cjk)
                    } else {
                        // 与 `AbGlyphSource::set_synthetic_bold` 同一条判据：
                        // `weight > 400` 或小字号（≤24px）的 stem darkening 都走
                        // 轮廓外扩，位图必须用同一档键，否则键与位图不一致。
                        let want_bold = style.weight > 400 || display_px <= STEM_DARKEN_MAX_PX;
                        bold_atlas_px(px, want_bold) | italic_key
                    };
                    let Some(entry) = self.atlas.get(g.font_id, gid, key_px) else {
                        // 淘汰掉了：多半是图集装不下这一帧的整个字符集。跳过而不是
                        // 整段放弃 —— 部分文本可见远好于整段消失。
                        return;
                    };
                    // 空槽是**合法**的：空格等字形有步进但没有位图（`rasterize` 返回
                    // `None`），这里必须跳过，不能因为"槽位非空"的断言把它炸掉。
                    // 真正要防的是"非空槽位的 uv 越界"，断言在下面 uv 构造后。
                    if entry.size.width <= 0.0 || entry.size.height <= 0.0 {
                        return;
                    }
                    // 显示字号 / 基准字号 = SDF 到屏幕的缩放。offset、size 都按这个
                    // 比例放大；uv 覆盖**含留白**的整块，否则最外沿采不到过渡带。
                    let scale = display_px / entry.base_px;
                    let pad = SDF_PADDING as f32;
                    let uv = UvRect::new(
                        (entry.uv.x - pad) * inv,
                        (entry.uv.y - pad) * inv,
                        (entry.size.width + 2.0 * pad) * inv,
                        (entry.size.height + 2.0 * pad) * inv,
                    );
                    // FIX 5：淘汰重排后幸存者的 uv 全被重写；越界意味着像素与 uv
                    // 已经不同版（H1）。带上 font/glyph id，日志能直接定位是哪个字。
                    // 容差 1e-4：uv 由像素坐标除以边长得到（如 6/7 + 1/7 在 f32 里是
                    // 1.000000036），严格的 <= 1.0 会误报。与 paint.rs 的同类断言一致。
                    const UV_EPS: f32 = 1e-4;
                    debug_assert!(
                        uv.x >= -UV_EPS
                            && uv.y >= -UV_EPS
                            && uv.x + uv.width <= 1.0 + UV_EPS
                            && uv.y + uv.height <= 1.0 + UV_EPS,
                        "字形 (font {}, glyph {}) 的 uv {:?} 越过图集边界 —— \
                         图集重排后像素与 uv 版本不一致",
                        g.font_id,
                        gid,
                        uv
                    );
                    // `w` 是 smoothstep 在 SDF 值域上的过渡半宽：
                    // d_screen = (s - 0.5) · 2·spread·scale，令 d_screen = ±AA_BAND 即得。
                    // 文字专用的 AA 过渡带目标（**显示像素**），与四边形 SDF 的 `AA_BAND`(0.75)
                    // 解耦：图集档位在 ≤128px 字号上恒为 128，于是 `scale` 随字号增长，
                    // 同一个 0.75 的目标在 48px 上只剩 0.75px 过渡带（实测 hero 的竖笔
                    // 是 5px 实心 + 1px 斜坡，而 Chrome/DirectWrite 是 4px 实心 + 2px
                    // 斜坡）。按显示像素给目标，任何字号都拿到约 2px 的软沿。
                    let w = text_aa_band_px(display_px) / (2.0 * entry.spread * scale);

                    // G09：描边 quad 必须在正文**之前**发射（同一图集、同一个
                    // MSDF 采样模式 2，仅 uv 指向环、颜色取描边色、dst 略外扩）。
                    // 这样描边在正文下层，正文仍然完整盖在环的内半边之上。
                    if stroke_half_px > 0.0 && !entry.is_bitmap && !is_skia {
                        if let (Some(stroke), Some(ring)) = (
                            style.text_stroke,
                            self.atlas.get(g.font_id, gid, key_px | STROKE_FLAG),
                        ) {
                            let ring_uv = UvRect::new(
                                (ring.uv.x - pad) * inv,
                                (ring.uv.y - pad) * inv,
                                (ring.size.width + 2.0 * pad) * inv,
                                (ring.size.height + 2.0 * pad) * inv,
                            );
                            let grow = stroke.width * 0.5;
                            quads.push(GlyphQuad {
                                uv: ring_uv,
                                dst: Rect::new(
                                    baseline_x + (ring.offset.x - pad) * scale - grow,
                                    baseline_y + (ring.offset.y - pad) * scale - grow,
                                    (ring.size.width + 2.0 * pad) * scale + 2.0 * grow,
                                    (ring.size.height + 2.0 * pad) * scale + 2.0 * grow,
                                ),
                                color_glyph: false,
                                // 复用 mode 2；环的过渡带略宽于正文，得到软硬
                                // 适中的描边边缘而不引入新 shader 分支。
                                mask: GlyphMask::Msdf {
                                    w: w.max(0.15),
                                    embolden: 0.0,
                                },
                                rotation: g.rotation,
                                color: Some(stroke.color),
                                transform: None,
                                clip: None,
                                kind: crate::render::quad::kind::GLYPH,
                            });
                        }
                    }

                    quads.push(GlyphQuad {
                        uv,
                        // offset 是**屏幕方向**（y 向下）相对基线原点的偏移，基线之上为负。
                        // 留白在墨迹之外，所以左上角要再往外推 pad。
                        dst: Rect::new(
                            baseline_x + (entry.offset.x - pad) * scale,
                            baseline_y + (entry.offset.y - pad) * scale,
                            (entry.size.width + 2.0 * pad) * scale,
                            (entry.size.height + 2.0 * pad) * scale,
                        ),
                        color_glyph,
                        // 真实来源产出 MSDF；替身只填灰度 SDF，但三通道相等时
                        // `median(r,g,b)` 退化为单通道，所以同一条 shader 路径通用。
                        // LCD 只是 MSDF 上的另一种采样方式，不另存一套位图。
                        mask: if entry.is_bitmap {
                            GlyphMask::ColorRgba
                        } else if is_skia && skia_lcd16_active() {
                            // Skia 遮罩是真正的 5/6/5 **最终覆盖率**：FIR 字节经
                            // CPU 侧 correcting LUT 后打包（Mask::Lcd16 铺进 RGBA8），
                            // 由选择器送到 shader mode 7 做纯整数 LCD blit。
                            GlyphMask::SkiaLcd16
                        } else if is_skia {
                            // A8 覆盖率（alpha 平面）：shader mode 6 做唯一一次
                            // Skia correcting LUT。必须与 CPU 实际产出的遮罩格式
                            // 一致 —— 把 A8 标成 SkiaLcd16 会让 mode 7 把
                            // RGB=(255,255,255) 当成满覆盖率，输出退化成二值。
                            GlyphMask::Coverage
                        } else {
                            match lcd {
                                Some(order) => GlyphMask::LcdMsdf {
                                    w,
                                    embolden: effective_embolden(
                                        style, g.embolden, display_px, is_cjk,
                                    ),
                                    order,
                                },
                                None => GlyphMask::Msdf {
                                    w,
                                    embolden: effective_embolden(
                                        style, g.embolden, display_px, is_cjk,
                                    ),
                                },
                            }
                        },
                        rotation: g.rotation,
                        color,
                        transform: colr_transform.map(|m| {
                            // 平移量从字体单位换算到屏幕像素；旋转/缩放到布局本身已归一化。
                            [m[0], m[1], m[2], m[3], m[4] * scale, m[5] * scale]
                        }),
                        clip: colr_clip.map(|c| {
                            Rect::new(
                                baseline_x + c.x * scale,
                                baseline_y + c.y * scale,
                                c.width * scale,
                                c.height * scale,
                            )
                        }),
                        kind: crate::render::quad::kind::GLYPH,
                    });
                };
                emit(g.glyph_id, None, g.color_glyph, None, None);
            }
        }

        // Skia 路径：字形四边形先过 `text_cache::QuadBatch`（O35/O44/O58），
        // 每个 quad 带上 Skia mask mode 与 bulk-use token 的世代；几何由 batch
        // 回写，其余字段（COLR 变换/裁剪/颜色）不变。
        if let Some(pipeline) = self.skia.as_ref() {
            let original = std::mem::take(&mut quads);
            let generation = pipeline.bulk.borrow().use_token();
            let mut batch = super::text_cache::QuadBatch::with_capacity(original.len());
            for q in &original {
                batch.push(CacheQuad {
                    x0: q.dst.x,
                    y0: q.dst.y,
                    x1: q.dst.x + q.dst.width,
                    y1: q.dst.y + q.dst.height,
                    u0: q.uv.x,
                    v0: q.uv.y,
                    u1: q.uv.x + q.uv.width,
                    v1: q.uv.y + q.uv.height,
                    color: 0,
                    mask_mode: match q.mask {
                        GlyphMask::Coverage => super::gpu_oracle::MaskMode::Coverage.code(),
                        GlyphMask::Sdf { .. } => super::gpu_oracle::MaskMode::Sdf.code(),
                        GlyphMask::Msdf { .. } => super::gpu_oracle::MaskMode::Msdf.code(),
                        // SKIA_LCD16 哨兵（w = -1.0）必须显式落到 LcdRgb 码，
                        // 否则会被下面的普通 LcdMsdf(Rgb) 分支吞掉。
                        GlyphMask::LcdMsdf { w, .. } if w < 0.0 => {
                            super::gpu_oracle::MaskMode::LcdRgb.code()
                        }
                        GlyphMask::LcdMsdf {
                            order: crate::paint::LcdOrder::Rgb,
                            ..
                        } => super::gpu_oracle::MaskMode::LcdRgb.code(),
                        GlyphMask::LcdMsdf {
                            order: crate::paint::LcdOrder::Bgr,
                            ..
                        } => super::gpu_oracle::MaskMode::LcdBgr.code(),
                        GlyphMask::ColorRgba => super::gpu_oracle::MaskMode::ColorRgba.code(),
                    },
                    atlas_generation: generation,
                    atlas_size: (self.atlas.size(), self.atlas.size()),
                });
            }
            quads = original
                .into_iter()
                .zip(batch.as_slice())
                .map(|(mut q, b)| {
                    if q.mask == GlyphMask::Coverage || q.mask.is_skia_lcd16() {
                        q.uv = UvRect::new(b.u0, b.v0, b.u1 - b.u0, b.v1 - b.v0);
                        q.dst = Rect::new(b.x0, b.y0, b.x1 - b.x0, b.y1 - b.y0);
                    }
                    q
                })
                .collect();
        }

        // ---- 文字阴影：复制字形 quad、偏移 + 独立颜色，插在正文之前。----
        //
        // 模糊不额外做高斯卷积：SDF 的 smoothstep 过渡带本身就是"软边"，加宽
        // `w` 就等价于模糊，且 `w` 与屏幕像素的关系在排版端已经算好
        // （`w = AA_BAND / (2·spread·scale)`），所以 `blur_w = blur·w / AA_BAND`
        // 对任意字号都给出统一的屏幕空间模糊量。
        if let Some(shadow) = style.shadow {
            let mut with_shadow = Vec::with_capacity(quads.len() * 2);
            for q in &quads {
                if q.kind != crate::render::quad::kind::GLYPH {
                    continue;
                }
                let mut s = *q;
                s.dst = Rect::new(
                    q.dst.x + shadow.offset.x,
                    q.dst.y + shadow.offset.y,
                    q.dst.width,
                    q.dst.height,
                );
                s.color = Some(shadow.color);
                if shadow.blur_sigma > 0.0 {
                    let extra =
                        (shadow.blur_sigma * q.mask.w() / crate::render::quad::AA_BAND).min(0.25);
                    if extra > 0.0 {
                        s.mask = match q.mask {
                            GlyphMask::Sdf { w } => GlyphMask::Sdf { w: w + extra },
                            GlyphMask::Msdf { w, embolden } => GlyphMask::Msdf {
                                w: w + extra,
                                embolden,
                            },
                            // SKIA_LCD16（w = -1.0）没有 smoothstep 过渡带，
                            // 不参与模糊扩宽；上面 q.mask.w() 已返回 0，extra
                            // 必为 0，这里显式兜底，防止升级成一等变体后漏匹配。
                            GlyphMask::LcdMsdf { w, .. } if w < 0.0 => q.mask,
                            GlyphMask::LcdMsdf { w, embolden, order } => GlyphMask::LcdMsdf {
                                w: w + extra,
                                embolden,
                                order,
                            },
                            GlyphMask::Coverage | GlyphMask::ColorRgba => q.mask,
                        };
                    }
                }
                with_shadow.push(s);
            }
            with_shadow.append(&mut quads);
            quads = with_shadow;
        }

        // ---- 装饰线：按每行**实际字形跨度**追加纯色矩形。----
        //
        // 用字形跨度而不是 `line.width`：两端对齐后两者可能不同，而装饰线必须
        // 跟着字形走。走 RECT 分支，不采样纹理，也不增加 shader 变体。
        if style.decoration.any() {
            // 装饰线的默认粗细/位置取自字体真实度量（Skia 的 underline/strikeout
            // metrics）；拿不到时才退回"字号 × 百分比"的经验值。
            let metrics = self.source.metrics(display_px);
            let base_thickness = style
                .decoration_thickness
                .unwrap_or_else(|| {
                    metrics
                        .and_then(|m| {
                            if style.decoration.underline {
                                (m.underline_thickness > 0.0).then_some(m.underline_thickness)
                            } else {
                                (m.strikethrough_thickness > 0.0)
                                    .then_some(m.strikethrough_thickness)
                            }
                        })
                        .unwrap_or(display_px * 0.06)
                })
                .max(0.5);
            let thickness =
                (base_thickness * style.decoration_thickness_multiplier.max(0.05)).max(0.25);
            let underline_offset = style.decoration_offset.unwrap_or_else(|| {
                metrics
                    .and_then(|m| (m.underline_position > 0.0).then_some(m.underline_position))
                    .unwrap_or(display_px * 0.12)
            });
            for line in &shaped.lines {
                let Some(x0) = line
                    .glyphs
                    .iter()
                    .map(|g| g.offset.x)
                    .fold(None, |acc: Option<f32>, x| {
                        Some(acc.map_or(x, |a| a.min(x)))
                    })
                else {
                    continue;
                };
                let x1 = line
                    .glyphs
                    .iter()
                    .map(|g| g.offset.x + g.advance)
                    .fold(f32::MIN, f32::max);
                if x1 <= x0 {
                    continue;
                }
                let baseline_y = origin.y + line.baseline.y;
                let mut ys = Vec::new();
                if style.decoration.underline {
                    ys.push(baseline_y + underline_offset);
                }
                if style.decoration.strikethrough {
                    // 删除线在基线**上方**：FontMetrics 里存的是 y 向下有符号值
                    // （通常为负），所以直接相加；字体没给表时退回原来的经验值。
                    let strike_offset = metrics
                        .and_then(|m| {
                            (m.strikethrough_position != 0.0).then_some(m.strikethrough_position)
                        })
                        .unwrap_or(-display_px * 0.30);
                    ys.push(baseline_y + strike_offset);
                }
                if style.decoration.overline {
                    ys.push(baseline_y - display_px * 0.78);
                }
                for y in ys {
                    // kGaps：在墨迹穿过装饰线的字形处留缺口（Skia 的
                    // TextDecorationMode::kGaps / CSS text-decoration-skip-ink）。
                    let mut segments = vec![(x0, x1)];
                    if style.decoration_mode == TextDecorationMode::Gaps {
                        let mut gaps = Vec::new();
                        // 与第一趟 `ensure_glyph` 同一条判据（含小字号 stem
                        // darkening），否则这里查不到字形、gaps 永不生效。
                        let want_bold = style.weight > 400 || display_px <= STEM_DARKEN_MAX_PX;
                        for g in &line.glyphs {
                            let key_px = bold_atlas_px(px, want_bold);
                            let Some(entry) = self.atlas.get(g.font_id, g.glyph_id, key_px) else {
                                continue;
                            };
                            let sc = display_px / entry.base_px.max(1.0);
                            let ink_top = baseline_y + entry.offset.y * sc;
                            let ink_bottom = ink_top + entry.size.height * sc;
                            if ink_top < y + thickness && ink_bottom > y - thickness {
                                gaps.push((g.offset.x, g.offset.x + g.advance));
                            }
                        }
                        for (ga, gb) in gaps {
                            let mut next = Vec::new();
                            for (a, b) in segments {
                                if gb <= a || ga >= b {
                                    next.push((a, b));
                                } else {
                                    if ga > a {
                                        next.push((a, ga.min(b)));
                                    }
                                    if gb < b {
                                        next.push((gb.max(a), b));
                                    }
                                }
                            }
                            segments = next;
                        }
                    }
                    for (a, b) in segments {
                        push_decoration(
                            &mut quads,
                            origin.x + a,
                            origin.x + b,
                            y,
                            thickness,
                            style.decoration_style,
                        );
                    }
                }
            }
        }

        Some((TextureRef::new(super::ATLAS_NAME), quads))
    }
}

/// 测试用的字形来源：定宽、每字符一块位图。
///
/// 用来断言**排版逻辑**（断行、基线、尺寸）与**图集接线**（uv、缓存）而不掺入真实
/// 字体 —— 真实字体的行为由 base 层那侧的断言覆盖。
#[derive(Debug, Default, Clone)]
pub struct FixedWidth {
    /// 每字符步进（像素）。
    pub advance: f32,
}

impl GlyphSource for FixedWidth {
    fn glyph_id(&mut self, ch: char) -> u32 {
        ch as u32
    }

    fn advance(&mut self, _glyph_id: u32, _px_size: f32) -> f32 {
        self.advance
    }

    /// **全都有位图** —— 定宽替身要能验证"每个字符一个四边形"。
    ///
    /// 空白字形（空格）的路径由 `space_advances_but_renders_nothing` 那类断言覆盖：
    /// 它需要"有步进、无位图"，而本替身不区分字符。
    fn rasterize(&mut self, _glyph_id: u32, px_size: u32) -> Option<AtlasRaster> {
        // 画一个固定 32px 的实心块 —— 有位图，于是整条 `glyph_quads` 路径可测。
        // 固定尺寸（而不是 px_size/2）让替身几何不随 SDF 档位 [128,256,512] 的
        // 调整漂移：淘汰测试按"160px 图集装得下几个字形"算容量，依赖这个尺寸。
        let n = 32.min(px_size.max(1));
        let ink = vec![255u8; (n * n) as usize];
        Some(AtlasRaster {
            offset: Point::new(0.0, 0.0),
            width: n,
            height: n,
            sdf: from_coverage(&ink, n, n, SDF_PADDING),
            spread: SDF_SPREAD,
            // 固定 64：替身几何断言（四边形尺寸、图集容量）写死于此，不能跟着
            // 生产环境的 SDF_BASE_PX (128) 改动。
            base_px: 64.0,
            is_bitmap: false,
        })
    }

    fn font_id(&self) -> u32 {
        0
    }
}

/// 测试用字形来源：offset **随字符变化**（模仿 ab_glyph 的 y-down 约定）。
///
/// `FixedWidth` 的 offset 恒为 0 —— 那种替身测不出基线公式（所有字形都退化成
/// 同一个矩形）。真实字体里 'a' / 'h' / 'p' 的 offset 各不相同，基线公式的
/// 符号错误**只有**在 offset 有符号时才暴露。
#[derive(Debug, Default, Clone)]
pub struct VaryingOffset {
    advance: f32,
    /// 位图全高（像素）。
    full: f32,
    width: f32,
}

impl GlyphSource for VaryingOffset {
    fn glyph_id(&mut self, ch: char) -> u32 {
        ch as u32
    }

    fn advance(&mut self, _glyph_id: u32, _px_size: f32) -> f32 {
        self.advance
    }

    fn rasterize(&mut self, glyph_id: u32, _px_size: u32) -> Option<AtlasRaster> {
        // (位图顶在基线之上的像素数, 位图底在基线之下的像素数)
        let (top, below) = match char::from_u32(glyph_id)? {
            // x-height 档：a e n
            'a' | 'e' | 'n' => (self.full * 0.7, 0.0),
            // 升部档：h l
            'h' | 'l' => (self.full, 0.0),
            // descender 档：p y
            'p' | 'y' => (self.full * 0.7, self.full * 0.3),
            _ => (self.full * 0.7, 0.0),
        };
        let (w, h) = (self.width as u32, (top + below) as u32);
        let ink = vec![255u8; (w * h).max(4) as usize];
        Some(AtlasRaster {
            // y-down：基线之上为负。
            offset: Point::new(0.0, -top),
            width: w,
            height: h,
            sdf: from_coverage(&ink, w, h, SDF_PADDING),
            spread: SDF_SPREAD,
            // 固定 64：替身的几何断言（基线/descender 相对位置）写于此，不能跟着
            // 生产环境的 SDF_BASE_PX (128) 改动，否则 quad 尺寸整体减半。
            base_px: 64.0,
            is_bitmap: false,
        })
    }

    fn font_id(&self) -> u32 {
        0
    }
}

#[cfg(test)]
#[path = "../../tests/unit/text/stack_tests.rs"]
mod tests;

/// FIX 4：混排里真斜体 face 与正体 face 必须各自决定要不要合成剪切。
#[cfg(test)]
mod per_glyph_italic_tests {
    use super::*;
    use crate::text::fontset::{FontMeta, FontSet};
    use crate::text::{FontStyle, TextEngine, TextRender};

    #[test]
    fn mixed_cjk_latin_shears_only_the_upright_face() {
        // 拉丁斜体 face（覆盖 A，不覆盖中）+ 正体 CJK face（覆盖中）。
        // 与仓库里其他字体测试一致：缺字体时跳过而不是假失败。
        let (Ok(li), Ok(ci)) = (
            std::fs::read(r"C:\Windows\Fonts\ariali.ttf"),
            std::fs::read(r"C:\Windows\Fonts\simhei.ttf"),
        ) else {
            return;
        };
        let mut set = FontSet::new();
        set.add(9001, &li, FontMeta::new("ItalicLatin", 400).italic())
            .unwrap();
        set.add(9002, &ci, FontMeta::new("CjkUpright", 400))
            .unwrap();
        let mut stack = TextStack::new(set);
        let style = TextStyle {
            font_style: FontStyle::Italic,
            ..Default::default()
        };

        let shaped = stack.shape("A中", &style, None);
        let glyphs: Vec<_> = shaped.lines.iter().flat_map(|l| l.glyphs.iter()).collect();
        assert_eq!(glyphs.len(), 2, "这段文本应当是 A + 中 两个字形");
        let latin = glyphs
            .iter()
            .find(|g| g.font_id == 9001)
            .expect("A 应走斜体 face");
        let cjk = glyphs
            .iter()
            .find(|g| g.font_id == 9002)
            .expect("中 应走正体 CJK face");

        // 先把需要 &self 的查询做完，再借用 &mut stack 画图。
        let (_, quads) = stack
            .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
            .unwrap();
        assert_eq!(quads.len(), 2);

        let tier = sdf_tier(shaped.px_size);
        // 与生产同一条判据：小字号（≤24px）的 stem darkening 也走粗体键。
        let want_bold_at_this_size = style.weight > 400 || shaped.px_size <= STEM_DARKEN_MAX_PX;
        let base = |bold: bool| bold_atlas_px(tier, bold || want_bold_at_this_size);
        // 真斜体：只栅格化无 ITALIC_FLAG 的位图（不能再剪切一次）。
        let plain = base(false);
        assert!(
            stack
                .atlas
                .get(latin.font_id, latin.glyph_id, plain)
                .is_some(),
            "斜体 face 的字形应按原样命中图集"
        );
        assert!(
            stack
                .atlas
                .get(latin.font_id, latin.glyph_id, plain | ITALIC_FLAG)
                .is_none(),
            "斜体 face 不应再生成合成剪切位图"
        );
        // 正体 CJK：栅格化的是带 ITALIC_FLAG 的剪切位图。
        let bold_key = base(true);
        assert!(
            stack
                .atlas
                .get(cjk.font_id, cjk.glyph_id, bold_key | ITALIC_FLAG)
                .is_some(),
            "正体 CJK 字形必须合成剪切（图集键带 ITALIC_FLAG）"
        );
    }
}
