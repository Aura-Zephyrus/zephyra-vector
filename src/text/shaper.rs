#![forbid(unsafe_code)]
//! 纯 Rust 整形器（Wave 2 Package E），消费 Wave 1 的 `sfnt::FontRef`，零新增依赖。
//!
//! 本文件与 Skia/HarfBuzz 的对应关系（所有引用均来自 `E:\example\skia` 稀疏检出）：
//!
//! - 段落 BiDi 分析与代码单元标记：
//!   `modules/skparagraph/src/ParagraphImpl.cpp:275-307`（`getBidiRegions` 在 `:285`，
//!   `computeCodeUnitFlags` 在 `:291`）；
//!   `modules/skparagraph/src/TextLine.cpp:913-931`（`BidiRunIterator` / `ScriptRunIterator`）。
//! - 整形 → 未解析块 → 字体回替循环：
//!   `modules/skparagraph/src/OneLineShaper.cpp:17-54`（`commitRunBuffer` 找未解析块）、
//!   `:84-145`（`fillGaps`）、`:147-230`（`finish` 产出 RunInfo，`:206-215` 携带
//!   font / bidiLevel / script / advance / cluster）。
//! - Run 合并：`src/core/SkTextBlob.cpp:428-488`；定位模式 `:194-196`。
//! - 字体覆盖打分：`modules/skparagraph/src/FontCollection.cpp:325-409,452-462`；
//!   本仓对应用例 `src/text/fontset.rs:129-160`（覆盖过滤 + 打分 + 同分靠前）。
//! - 字形位置累加：`src/core/SkFont.cpp:268-292`（`getPos`：先写位置再累加 advance）；
//!   规约见 `docs/SKIA_TEXT_1TO1_SPEC.md` P19/V32。
//! - 缺失码点 → glyph 0：`src/core/SkTypeface.cpp:365-375,415-438`。
//! - GSUB 单替换 / 连字、GPOS PairPos、`kern` 表复用 Wave 1 `sfnt.rs:875-980`；
//!   不重复解析任何 SFNT 表（**feature 门控例外**，见下）。
//!
//! ## GSUB feature 门控（集成交接）
//!
//! GSUB LookupType 1 单替换与 LookupType 4 连字**只在对应 OpenType feature 启用时
//! 才生效**，与 Skia/HarfBuzz 一致：`OneLineShaper.cpp:400-425` 通过显式下发
//! `liga=0` 关闭连字；本仓参考配置 `src/text/ab_glyph_source.rs:413-429` 默认开启
//! `liga/clig/calt/ccmp/kern/mark/mkmk/locl`，用户 tag 覆盖默认值。
//! [`ShapeFeatures`] 即这套开关，[`ShapeFeatures::default`] 为参考默认集；
//! `ss01`/`salt` 等装饰性 feature 默认关闭，因此 MiSans 的 `'Z'`(197)→226
//! 不再被无条件替换。门控点：`shape_segment` → `FontShapeSource::*_for`。
//!
//! **集成方（`stack.rs`）交接**：有了门控后可以删除 `SafeShapeFont` 的
//! `single_substitutions`/`ligatures` 全屏蔽过滤器，直接把
//! `shaper::sfnt::FontRef` 传给 [`FontEntry`]，用 [`shape_detailed`]（默认 feature）
//! 或 [`shape_detailed_with_features`]（显式 feature）整形；无需再在集成侧丢字形。
//!
//! 输出可直接喂给集成方的 `GlyphSource`：[`GlyphRun`] 只含字形、位置、字体 id 与
//! BiDi 层级，`u8` 层级奇偶即方向（偶 LTR / 奇 RTL）。所有标识符为英文，文档为中文。

#[path = "sfnt.rs"]
pub mod sfnt;

pub use sfnt::{GlyphId, GlyphPosition};

use sfnt::{FontRef, Ligature, SingleSubstitution, TableTag};
use std::ops::Range;

// ---------------------------------------------------------------------------
// OpenType feature 开关
// ---------------------------------------------------------------------------

/// 参与整形的 OpenType feature tag 集合（四字节 ASCII，如 `b"liga"`）。
///
/// 默认集对齐 Skia 参考整形配置（本仓 `src/text/ab_glyph_source.rs:416-422`：
/// `liga`/`clig`/`calt`/`ccmp`/`kern`/`mark`/`mkmk`/`locl`），另含 HarfBuzz 默认的
/// `rlig`。`ss01`/`ss02`/`salt`/`smcp` 等装饰性 feature 不在其中，因此字体里
/// 「任意字母 → 备用字形」的替换不会在默认整形中生效。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapeFeatures {
    enabled: Vec<[u8; 4]>,
}

impl ShapeFeatures {
    /// 空集合（除显式开启的 tag 外不应用任何 GSUB 替换）。
    pub const fn new() -> Self {
        Self {
            enabled: Vec::new(),
        }
    }

    /// Skia/HarfBuzz 参考默认 feature 集。
    pub fn reference() -> Self {
        Self {
            enabled: [
                *b"liga", *b"clig", *b"calt", *b"ccmp", *b"rlig", *b"kern", *b"mark", *b"mkmk",
                *b"locl",
            ]
            .to_vec(),
        }
    }

    /// 开启一个四字节 feature tag（长度不是 4 的 ASCII 字符串被忽略）。
    pub fn with_tag(mut self, tag: &str) -> Self {
        if let Ok(bytes) = <[u8; 4]>::try_from(tag.as_bytes()) {
            if !self.enabled.contains(&bytes) {
                self.enabled.push(bytes);
            }
        }
        self
    }

    /// 关闭一个四字节 feature tag。
    pub fn without_tag(mut self, tag: &str) -> Self {
        if let Ok(bytes) = <[u8; 4]>::try_from(tag.as_bytes()) {
            self.enabled.retain(|t| *t != bytes);
        }
        self
    }

    /// 该 tag 是否启用。
    pub fn is_enabled(&self, tag: &[u8; 4]) -> bool {
        self.enabled.contains(tag)
    }

    /// 已启用的 tag（只读切片）。
    pub fn enabled_tags(&self) -> &[[u8; 4]] {
        &self.enabled
    }
}

impl Default for ShapeFeatures {
    /// 默认即 Skia/HarfBuzz 参考集（见 [`ShapeFeatures::reference`]）。
    fn default() -> Self {
        Self::reference()
    }
}

// ---------------------------------------------------------------------------
// 公共 API
// ---------------------------------------------------------------------------

/// 段落基准方向。`Auto` 用 UAX #9 P2/P3 的第一个强字符决定（`TextLine.cpp:919`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextDirection {
    /// 由文本自身的第一个强方向字符决定，无强字符时按 LTR。
    Auto,
    /// 显式 LTR（嵌入层级 0）。
    Ltr,
    /// 显式 RTL（嵌入层级 1）。
    Rtl,
}

/// 字体查询接口。集成方若持有 crate 自己的 `crate::text::sfnt::FontRef`，可为其
/// 写一个薄适配器实现本 trait；本模块内的 [`sfnt::FontRef`] 已直接实现。
pub trait FontShapeSource {
    /// `SkTypeface::unicharToGlyph`：缺失码点返回 0（`SkTypeface.cpp:371-375`）。
    fn glyph_for(&self, codepoint: u32) -> u16;
    /// `head.unitsPerEm`，仅用于配合默认位置实现。
    fn units_per_em(&self) -> u16;
    /// `hmtx` advance 缩放为像素（P19），不含 kerning。
    fn advance_px(&self, gid: GlyphId, size: f32, scale_x: f32) -> f32;
    /// P19 / `SkFont::getPos`：按**逻辑或视觉给定的顺序**返回每个字形的位置。
    fn pen_positions(
        &self,
        glyphs: &[GlyphId],
        size: f32,
        scale_x: f32,
        origin_x: f32,
        origin_y: f32,
    ) -> Vec<GlyphPosition>;
    /// GSUB LookupType 1 单字形替换（**未门控的原始列表**），按 GSUB lookup 顺序。
    ///
    /// 整形流程不再调用本方法；保留仅为兼容已有实现。新代码请用
    /// [`FontShapeSource::single_substitutions_for`]。
    fn single_substitutions(&self) -> Vec<SingleSubstitution>;
    /// GSUB LookupType 4 连字（**未门控的原始列表**，含覆盖表首字形）。
    ///
    /// 整形流程不再调用本方法；保留仅为兼容已有实现。新代码请用
    /// [`FontShapeSource::ligatures_for`]。
    fn ligatures(&self) -> Vec<Ligature>;

    /// 按 `features` 门控后的 GSUB LookupType 1 单替换。
    ///
    /// 默认返回空：自定义字体源必须自行按 feature 过滤后覆盖本方法，绝不能把
    /// 无关 feature 的替换无条件注入。`FontRef` 的实现解析 GSUB FeatureList，
    /// 只返回被启用 feature 引用的 lookup。
    fn single_substitutions_for(&self, _features: &ShapeFeatures) -> Vec<SingleSubstitution> {
        Vec::new()
    }

    /// 按 `features` 门控后的 GSUB LookupType 4 连字。默认同样返回空。
    fn ligatures_for(&self, _features: &ShapeFeatures) -> Vec<Ligature> {
        Vec::new()
    }
}

impl<'a> FontShapeSource for FontRef<'a> {
    fn glyph_for(&self, codepoint: u32) -> u16 {
        self.unichar_to_glyph(codepoint)
    }

    fn units_per_em(&self) -> u16 {
        self.units_per_em().unwrap_or(1000)
    }

    fn advance_px(&self, gid: GlyphId, size: f32, scale_x: f32) -> f32 {
        FontRef::advance_px(self, gid, size, scale_x).unwrap_or(0.0)
    }

    fn pen_positions(
        &self,
        glyphs: &[GlyphId],
        size: f32,
        scale_x: f32,
        origin_x: f32,
        origin_y: f32,
    ) -> Vec<GlyphPosition> {
        self.pen_positions(glyphs, size, scale_x, origin_x, origin_y)
            .unwrap_or_default()
    }

    fn single_substitutions(&self) -> Vec<SingleSubstitution> {
        self.gsub_single_substitutions().unwrap_or_default()
    }

    fn ligatures(&self) -> Vec<Ligature> {
        self.gsub_ligatures().unwrap_or_default()
    }

    fn single_substitutions_for(&self, features: &ShapeFeatures) -> Vec<SingleSubstitution> {
        let Some(gsub) = self.table(TableTag::GSUB) else {
            return Vec::new();
        };
        gated_single_substitutions(gsub, features)
    }

    fn ligatures_for(&self, features: &ShapeFeatures) -> Vec<Ligature> {
        let Some(gsub) = self.table(TableTag::GSUB) else {
            return Vec::new();
        };
        gated_ligatures(gsub, features)
    }
}

// ---------------------------------------------------------------------------
// GSUB feature 门控解析
//
// `sfnt.rs::open_type_lookups` 丢弃了 FeatureList → lookupIndex 的关联，无法判断
// 一条替换属于哪个 feature；这里只读 GSUB 的 FeatureList / LookupList（不改 sfnt.rs），
// 把由启用 feature 引用的 lookup 单独解析。所有读取都带边界检查，坏字体安全退化。
// ---------------------------------------------------------------------------

fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    let bytes = data.get(off..off.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn tag_at(data: &[u8], off: usize) -> Option<[u8; 4]> {
    let bytes = data.get(off..off.checked_add(4)?)?;
    Some([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// GSUB LookupList → `(lookup 下标, lookupType, 子表字节)`，保持 lookup 顺序。
fn gsub_lookups(gsub: &[u8]) -> Vec<(u16, u16, Vec<&[u8]>)> {
    let Some(list_off) = u16_at(gsub, 8).map(usize::from) else {
        return Vec::new();
    };
    let Some(count) = u16_at(gsub, list_off).map(usize::from) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..count {
        let Some(p) = list_off.checked_add(2 + 2 * i) else {
            break;
        };
        let Some(rel) = u16_at(gsub, p) else { break };
        let Some(lookup_off) = list_off.checked_add(usize::from(rel)) else {
            break;
        };
        let Some(lookup_type) = u16_at(gsub, lookup_off) else {
            break;
        };
        let Some(sub_count_off) = lookup_off.checked_add(4) else {
            break;
        };
        let Some(sub_count) = u16_at(gsub, sub_count_off).map(usize::from) else {
            break;
        };
        let mut subs = Vec::new();
        for j in 0..sub_count {
            let Some(p) = lookup_off.checked_add(6 + 2 * j) else {
                break;
            };
            let Some(rel) = u16_at(gsub, p) else { break };
            let Some(abs) = lookup_off.checked_add(usize::from(rel)) else {
                break;
            };
            if abs < gsub.len() {
                subs.push(&gsub[abs..]);
            }
        }
        out.push((i as u16, lookup_type, subs));
    }
    out
}

/// 从 GSUB FeatureList 收集被启用 feature 引用的 lookup 下标（去重升序）。
/// `featureListOffset == 0` 表示字体没有声明任何 feature：此时不应用替换。
fn gsub_enabled_lookup_indices(gsub: &[u8], features: &ShapeFeatures) -> Vec<u16> {
    let Some(list_off) = u16_at(gsub, 6).map(usize::from) else {
        return Vec::new();
    };
    if list_off == 0 {
        return Vec::new();
    }
    let Some(count) = u16_at(gsub, list_off).map(usize::from) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..count {
        let Some(rec) = list_off.checked_add(2).and_then(|b| b.checked_add(6 * i)) else {
            break;
        };
        let Some(tag) = tag_at(gsub, rec) else { break };
        if !features.is_enabled(&tag) {
            continue;
        }
        let Some(rel_off) = rec.checked_add(4) else {
            break;
        };
        let Some(rel) = u16_at(gsub, rel_off) else {
            break;
        };
        let Some(feature_off) = list_off.checked_add(usize::from(rel)) else {
            break;
        };
        let Some(count_off) = feature_off.checked_add(2) else {
            break;
        };
        let Some(lookup_count) = u16_at(gsub, count_off).map(usize::from) else {
            break;
        };
        for j in 0..lookup_count {
            let Some(p) = feature_off.checked_add(4 + 2 * j) else {
                break;
            };
            if let Some(index) = u16_at(gsub, p) {
                out.push(index);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Coverage 表展开为 glyph 列表（格式 1/2；畸形表安全截断）。
fn coverage_glyphs(coverage: &[u8]) -> Vec<GlyphId> {
    let Some(fmt) = u16_at(coverage, 0) else {
        return Vec::new();
    };
    let Some(count) = u16_at(coverage, 2).map(usize::from) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match fmt {
        1 => {
            for i in 0..count {
                let Some(p) = 4usize.checked_add(2 * i) else {
                    break;
                };
                let Some(g) = u16_at(coverage, p) else { break };
                out.push(g);
            }
        }
        2 => {
            for i in 0..count {
                let Some(p) = 4usize.checked_add(6 * i) else {
                    break;
                };
                let Some(start) = u16_at(coverage, p).map(usize::from) else {
                    break;
                };
                let Some(end_off) = p.checked_add(2) else {
                    break;
                };
                let Some(end) = u16_at(coverage, end_off).map(usize::from) else {
                    break;
                };
                if end < start {
                    continue;
                }
                for g in start..=end {
                    out.push(g as GlyphId);
                    if out.len() >= 65536 {
                        return out;
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// Coverage 表中第 `index` 个字形（连字首组件使用）。
fn coverage_nth(coverage: &[u8], index: usize) -> Option<GlyphId> {
    match u16_at(coverage, 0)? {
        1 => u16_at(coverage, 4usize.checked_add(2 * index)?),
        2 => {
            let count = usize::from(u16_at(coverage, 2)?);
            let mut acc = 0usize;
            for i in 0..count {
                let p = 4usize.checked_add(6 * i)?;
                let start = usize::from(u16_at(coverage, p)?);
                let end = usize::from(u16_at(coverage, p.checked_add(2)?)?);
                let span = end.saturating_sub(start) + 1;
                if index < acc + span {
                    return (start + index - acc).try_into().ok();
                }
                acc += span;
            }
            None
        }
        _ => None,
    }
}

/// GSUB SingleSubst 子表（format 1/2）→ 替换对。
fn parse_single_subst(sub: &[u8]) -> Vec<SingleSubstitution> {
    let Some(fmt) = u16_at(sub, 0) else {
        return Vec::new();
    };
    let Some(cov_rel) = u16_at(sub, 2).map(usize::from) else {
        return Vec::new();
    };
    let Some(coverage) = sub.get(cov_rel..) else {
        return Vec::new();
    };
    let glyphs = coverage_glyphs(coverage);
    match fmt {
        1 => {
            let Some(delta) = u16_at(sub, 4).map(|v| (v as i16) as u16) else {
                return Vec::new();
            };
            glyphs
                .into_iter()
                .map(|glyph| SingleSubstitution {
                    glyph,
                    substitute: glyph.wrapping_add(delta),
                })
                .collect()
        }
        2 => {
            let Some(count) = u16_at(sub, 4).map(usize::from) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for (i, glyph) in glyphs.into_iter().enumerate().take(count) {
                let Some(p) = 6usize.checked_add(2 * i) else {
                    break;
                };
                let Some(substitute) = u16_at(sub, p) else {
                    break;
                };
                out.push(SingleSubstitution { glyph, substitute });
            }
            out
        }
        _ => Vec::new(),
    }
}

/// GSUB LigatureSubst 子表（format 1）→ 连字列表。
fn parse_lig_subst(sub: &[u8]) -> Vec<Ligature> {
    if u16_at(sub, 0) != Some(1) {
        return Vec::new();
    }
    let Some(cov_rel) = u16_at(sub, 2).map(usize::from) else {
        return Vec::new();
    };
    let Some(coverage) = sub.get(cov_rel..) else {
        return Vec::new();
    };
    let Some(set_count) = u16_at(sub, 4).map(usize::from) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for set_index in 0..set_count {
        let Some(p) = 6usize.checked_add(2 * set_index) else {
            break;
        };
        let Some(set_rel) = u16_at(sub, p).map(usize::from) else {
            break;
        };
        let Some(set) = sub.get(set_rel..) else {
            continue;
        };
        let Some(lig_count) = u16_at(set, 0).map(usize::from) else {
            continue;
        };
        let Some(first) = coverage_nth(coverage, set_index) else {
            continue;
        };
        for li in 0..lig_count {
            let Some(p) = 2usize.checked_add(2 * li) else {
                break;
            };
            let Some(lig_rel) = u16_at(set, p).map(usize::from) else {
                break;
            };
            let Some(lig) = set.get(lig_rel..) else {
                continue;
            };
            let Some(ligature) = u16_at(lig, 0) else {
                continue;
            };
            let Some(comp_count) = u16_at(lig, 2).map(usize::from) else {
                continue;
            };
            if comp_count < 2 {
                continue;
            }
            let mut components = vec![first];
            let mut complete = true;
            for ci in 0..comp_count - 1 {
                let Some(p) = 4usize.checked_add(2 * ci) else {
                    complete = false;
                    break;
                };
                let Some(component) = u16_at(lig, p) else {
                    complete = false;
                    break;
                };
                components.push(component);
            }
            if complete {
                out.push(Ligature {
                    components,
                    ligature,
                });
            }
        }
    }
    out
}

fn gated_single_substitutions(gsub: &[u8], features: &ShapeFeatures) -> Vec<SingleSubstitution> {
    let enabled = gsub_enabled_lookup_indices(gsub, features);
    if enabled.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (index, lookup_type, subs) in gsub_lookups(gsub) {
        if lookup_type != 1 || !enabled.contains(&index) {
            continue;
        }
        for sub in subs {
            out.extend(parse_single_subst(sub));
        }
    }
    out
}

fn gated_ligatures(gsub: &[u8], features: &ShapeFeatures) -> Vec<Ligature> {
    let enabled = gsub_enabled_lookup_indices(gsub, features);
    if enabled.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (index, lookup_type, subs) in gsub_lookups(gsub) {
        if lookup_type != 4 || !enabled.contains(&index) {
            continue;
        }
        for sub in subs {
            out.extend(parse_lig_subst(sub));
        }
    }
    out
}

/// 一份参与整形的字体。`font_id` 直接写进 [`GlyphRun::font_id`]，
/// `size` / `scale_x` 按 P19 换算 advance 与 kerning。
#[derive(Debug, Clone, Copy)]
pub struct FontEntry<'a, F: FontShapeSource + ?Sized> {
    /// 集成方用于查图集/字形源的 id。
    pub font_id: u32,
    /// 字体表查询对象。
    pub font: &'a F,
    /// 字号（px/DIP）。
    pub size: f32,
    /// 横向缩放（`SkFont::setScaleX`）。
    pub scale_x: f32,
    /// 打分加成：数值越大越优先（对齐 `FontCollection::selectStyle` 的评分）。
    pub priority: i32,
    /// 是否 emoji 字体；emoji 码点优先选它（`OneLineShaper.cpp:17-54` 的 unresolved 修复）。
    pub emoji: bool,
}

impl<'a, F: FontShapeSource + ?Sized> FontEntry<'a, F> {
    /// 构造一份默认字体条目（scale=1、priority=0、非 emoji）。
    pub fn new(font_id: u32, font: &'a F, size: f32) -> Self {
        Self {
            font_id,
            font,
            size,
            scale_x: 1.0,
            priority: 0,
            emoji: false,
        }
    }

    /// 设置横向缩放。
    pub fn with_scale_x(mut self, scale_x: f32) -> Self {
        self.scale_x = scale_x;
        self
    }

    /// 设置字体打分加成（同分时靠前的条目胜出）。
    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// 标记为 emoji 回退字体。
    pub fn with_emoji(mut self, emoji: bool) -> Self {
        self.emoji = emoji;
        self
    }
}

/// 一个视觉顺序的连续 run，字段与集成方约定完全一致。
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphRun {
    /// 字形 id，顺序是**视觉顺序**（RTL run 已反转，`SkTextBlob.cpp:428-488`）。
    pub glyphs: Vec<GlyphId>,
    /// 与 `glyphs` 一一对应，由 [`FontShapeSource::pen_positions`] 产生。
    pub positions: Vec<GlyphPosition>,
    /// 提供这些字形的字体条目 id。
    pub font_id: u32,
    /// UAX #9 解析层级；偶数为 LTR、奇数为 RTL（`OneLineShaper.cpp:209`）。
    pub bidi_level: u8,
}

/// 带 cluster 的整形结果：cluster 是原文 UTF-8 字节区间，对应 HarfBuzz 的
/// `BufferClusterLevel::MonotoneGraphemes`（`src/text/ab_glyph_source.rs:444`）。
#[derive(Debug, Clone, PartialEq)]
pub struct DetailedRun {
    /// 视觉顺序的字形。
    pub glyphs: Vec<GlyphId>,
    /// 与字形一一对应的笔位置。
    pub positions: Vec<GlyphPosition>,
    /// 字体条目 id。
    pub font_id: u32,
    /// BiDi 层级。
    pub bidi_level: u8,
    /// 每个字形对应的原文区间（连字覆盖全部组件）。
    pub clusters: Vec<Range<usize>>,
}

impl GlyphRun {
    /// 该 run 是否为 RTL。
    pub fn is_rtl(&self) -> bool {
        self.bidi_level % 2 == 1
    }

    /// 用最后一个位置 + 最后字形 advance 估算 run 宽度（P19 `measureText`）。
    pub fn advance_total<F: FontShapeSource + ?Sized>(
        &self,
        font: &F,
        size: f32,
        scale_x: f32,
    ) -> f32 {
        let last_pos = self.positions.last().map(|p| p.x).unwrap_or(0.0);
        match self.glyphs.last() {
            Some(&gid) => last_pos + font.advance_px(gid, size, scale_x),
            None => 0.0,
        }
    }
}

/// 稳定入口：文本 + 字体列表 + 基准方向 → 视觉顺序的 [`GlyphRun`] 序列。
///
/// 步骤（对应 P20）：
/// 1. UAX #9 子集分级：`BaseLevel` / W1–W7 / N1–N2 / L2 视觉重排；
/// 2. 逐码点字体覆盖打分与回退（`OneLineShaper.cpp:28-54,147-160`）；
/// 3. 每段做 GSUB 单替换 + 最长连字；
/// 4. 按视觉顺序重排后以 (font, level) 合并相邻 run（`SkTextBlob.cpp:428-488`）；
/// 5. 每个 run 调用字体的 `pen_positions` 产出 P19 位置。
pub fn shape<F: FontShapeSource + ?Sized>(
    text: &str,
    fonts: &[FontEntry<'_, F>],
    direction: TextDirection,
) -> Vec<GlyphRun> {
    shape_with_features(text, fonts, direction, None)
}

/// [`shape`] 的显式 feature 版本：`features` 为 `None` 时使用
/// [`ShapeFeatures::default`]（Skia/HarfBuzz 参考集），保持旧调用方零改动。
pub fn shape_with_features<F: FontShapeSource + ?Sized>(
    text: &str,
    fonts: &[FontEntry<'_, F>],
    direction: TextDirection,
    features: Option<&ShapeFeatures>,
) -> Vec<GlyphRun> {
    shape_detailed_with_features(text, fonts, direction, features)
        .into_iter()
        .map(|d| GlyphRun {
            glyphs: d.glyphs,
            positions: d.positions,
            font_id: d.font_id,
            bidi_level: d.bidi_level,
        })
        .collect()
}

/// 与 [`shape`] 相同，但额外保留 cluster 区间，供集成方做字素级断行/字距。
pub fn shape_detailed<F: FontShapeSource + ?Sized>(
    text: &str,
    fonts: &[FontEntry<'_, F>],
    direction: TextDirection,
) -> Vec<DetailedRun> {
    shape_detailed_with_features(text, fonts, direction, None)
}

/// [`shape_detailed`] 的显式 feature 版本；`None` 即 [`ShapeFeatures::default`]。
///
/// 集成方（`stack.rs`）可把原先屏蔽全部替换的 `SafeShapeFont` 换回裸 `FontRef`，
/// 直接调用本函数并传 `None`：门控在 shaper 内部完成，无需再过滤字形。
pub fn shape_detailed_with_features<F: FontShapeSource + ?Sized>(
    text: &str,
    fonts: &[FontEntry<'_, F>],
    direction: TextDirection,
    features: Option<&ShapeFeatures>,
) -> Vec<DetailedRun> {
    if text.is_empty() || fonts.is_empty() {
        return Vec::new();
    }

    let reference = ShapeFeatures::default();
    let features = features.unwrap_or(&reference);

    let chars: Vec<CharInfo> = text
        .char_indices()
        .enumerate()
        .map(|(index, (byte_start, ch))| CharInfo {
            index,
            byte_start,
            ch,
        })
        .collect();
    let base = base_level(&chars, direction);
    let levels = resolve_levels(&chars, base);

    // 逻辑顺序整形：先按 (字体, 层级) 分段，段内做 GSUB 替换/连字。
    let mut pending: Vec<PendingGlyph> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if is_format_char(chars[i].ch) {
            i += 1;
            continue;
        }
        let level = levels[i];
        let font_index = select_font(fonts, chars[i].ch as u32);
        let start = i;
        i += 1;
        while i < chars.len()
            && !is_format_char(chars[i].ch)
            && levels[i] == level
            && select_font(fonts, chars[i].ch as u32) == font_index
        {
            i += 1;
        }
        shape_segment(
            fonts[font_index].font,
            &chars[start..i],
            font_index,
            level,
            features,
            &mut pending,
        );
    }

    // UAX #9 L2：按层级从高到低反转每个同层级连续块，得到视觉顺序。
    let order = visual_order(&levels);
    let mut rank = vec![0usize; chars.len()];
    for (r, &idx) in order.iter().enumerate() {
        rank[idx] = r;
    }
    pending.sort_by_key(|g| rank[g.char_index]);

    // 合并相邻同 (font, level) 的字形，再统一计算笔位置。
    let mut merged: Vec<(usize, DetailedRun)> = Vec::new();
    for g in pending {
        if let Some(last) = merged.last_mut() {
            if last.0 == g.font_index && last.1.bidi_level == g.level {
                last.1.glyphs.push(g.gid);
                last.1.clusters.push(g.cluster_start..g.cluster_end);
                continue;
            }
        }
        merged.push((
            g.font_index,
            DetailedRun {
                glyphs: vec![g.gid],
                positions: Vec::new(),
                font_id: fonts[g.font_index].font_id,
                bidi_level: g.level,
                clusters: std::iter::once(g.cluster_start..g.cluster_end).collect(),
            },
        ));
    }
    for (font_index, run) in &mut merged {
        let entry = &fonts[*font_index];
        run.positions = entry
            .font
            .pen_positions(&run.glyphs, entry.size, entry.scale_x, 0.0, 0.0);
    }
    merged.into_iter().map(|(_, r)| r).collect()
}

// ---------------------------------------------------------------------------
// 内部数据结构
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct CharInfo {
    /// 在原文字符序列中的下标（用于 L2 重排）。
    index: usize,
    /// UTF-8 字节起点（用于 cluster）。
    byte_start: usize,
    /// 字符本身。
    ch: char,
}

#[derive(Debug, Clone)]
struct PendingGlyph {
    gid: u16,
    cluster_start: usize,
    cluster_end: usize,
    /// 该字形第一个字符的下标（连字取首字符）。
    char_index: usize,
    font_index: usize,
    level: u8,
}

/// UAX #9 字符类别（只保留本 corpus 需要的子集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    L,
    R,
    Al,
    En,
    An,
    Nsm,
    Ws,
    B,
    S,
    On,
    Lre,
    Rle,
    Lro,
    Rlo,
    Pdf,
}

fn is_format_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x202A | 0x202B | 0x202C | 0x202D | 0x202E | 0x2066 | 0x2067 | 0x2068 | 0x2069
    )
}

/// 字符分类。强 RTL 块（希伯来/阿拉伯/叙利亚/塔纳）优先于 `char::is_alphabetic`；
/// 组合标记先于强 RTL 块，符合 UAX #9 Table 4 的 NSM 优先级。
fn classify(cp: u32) -> CharClass {
    match cp {
        0x202A | 0x2066 => return CharClass::Lre,
        0x202B | 0x2067 => return CharClass::Rle,
        0x202D | 0x2068 => return CharClass::Lro,
        0x202E => return CharClass::Rlo,
        0x202C | 0x2069 => return CharClass::Pdf,
        0x0A | 0x0D | 0x85 | 0x2028 | 0x2029 => return CharClass::B,
        0x09 | 0x0B | 0x0C | 0x1C..=0x1F => return CharClass::S,
        0x20 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x202F | 0x205F | 0x3000 => return CharClass::Ws,
        0x0300..=0x036F
        | 0x0483..=0x0489
        | 0x0591..=0x05BD
        | 0x05BF
        | 0x05C1..=0x05C2
        | 0x05C4..=0x05C5
        | 0x05C7
        | 0x0610..=0x061A
        | 0x064B..=0x065F
        | 0x0670
        | 0x06D6..=0x06DC
        | 0x06DF..=0x06E4
        | 0x06E7..=0x06E8
        | 0x06EA..=0x06ED
        | 0x0711
        | 0x0730..=0x074A
        | 0x07A6..=0x07B0
        | 0xFB1E => return CharClass::Nsm,
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => return CharClass::R,
        // 阿拉伯数字必须先于整个阿拉伯块（否则 Al 抢先匹配）。
        0x0660..=0x0669 => return CharClass::An,
        0x06F0..=0x06F9 => return CharClass::En,
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => {
            return CharClass::Al
        }
        0x0700..=0x074F | 0x0780..=0x07BF => return CharClass::R,
        0x30..=0x39 => return CharClass::En,
        _ => {}
    }
    if let Some(ch) = char::from_u32(cp) {
        if ch.is_alphabetic() {
            return CharClass::L;
        }
    }
    CharClass::On
}

fn next_even(level: u8) -> u8 {
    if level.is_multiple_of(2) {
        level
    } else {
        level + 1
    }
}

fn next_odd(level: u8) -> u8 {
    if level.is_multiple_of(2) {
        level + 1
    } else {
        level
    }
}

/// UAX #9 P2/P3：第一个强字符决定基准；`TextLine.cpp:919` 的 `BidiRunIterator`。
fn base_level(chars: &[CharInfo], direction: TextDirection) -> u8 {
    match direction {
        TextDirection::Ltr => 0,
        TextDirection::Rtl => 1,
        TextDirection::Auto => {
            for c in chars {
                match classify(c.ch as u32) {
                    CharClass::L => return 0,
                    CharClass::R | CharClass::Al => return 1,
                    _ => {}
                }
            }
            0
        }
    }
}

/// UAX #9 X1–X10 + W1–W7 + N1/N2 的嵌入层级解析（不含完整 isolate 语义）。
fn resolve_levels(chars: &[CharInfo], base: u8) -> Vec<u8> {
    let mut classes: Vec<CharClass> = Vec::with_capacity(chars.len());
    let mut raw: Vec<u8> = Vec::with_capacity(chars.len());
    // 栈顶：(当前嵌入层级, 方向覆盖)。`ParagraphImpl.cpp:281-295` 的 bidi 区域。
    let mut stack: Vec<(u8, Option<CharClass>)> = vec![(base, None)];

    for c in chars {
        let cls = classify(c.ch as u32);
        let (cur_level, override_cls) = *stack.last().expect("stack 从 base 开始，非空");
        let level = match cls {
            CharClass::Lre => {
                stack.push((next_even(cur_level), None));
                cur_level
            }
            CharClass::Rle => {
                stack.push((next_odd(cur_level), None));
                cur_level
            }
            CharClass::Lro => {
                stack.push((next_even(cur_level), Some(CharClass::L)));
                cur_level
            }
            CharClass::Rlo => {
                stack.push((next_odd(cur_level), Some(CharClass::R)));
                cur_level
            }
            CharClass::Pdf => {
                if stack.len() > 1 {
                    stack.pop();
                }
                cur_level
            }
            _ => {
                let effective = override_cls.unwrap_or(cls);
                match effective {
                    CharClass::L | CharClass::En => next_even(cur_level),
                    CharClass::R | CharClass::Al | CharClass::An => next_odd(cur_level),
                    CharClass::Nsm => raw.last().copied().unwrap_or(cur_level),
                    _ => cur_level,
                }
            }
        };
        classes.push(cls);
        raw.push(level);
    }

    // W2/W3：L 后的 AN → ON；R/Al 后的 EN → AN。
    for i in 1..classes.len() {
        let prev = classes[i - 1];
        if classes[i] == CharClass::An && matches!(prev, CharClass::L | CharClass::En) {
            classes[i] = CharClass::On;
            raw[i] = next_even(raw[i]);
        } else if classes[i] == CharClass::En
            && matches!(prev, CharClass::R | CharClass::Al | CharClass::An)
        {
            classes[i] = CharClass::An;
            raw[i] = next_odd(raw[i]);
        }
    }

    // N1/N2：中性字符按两侧强字符的方向解析，两侧不同则取段落基准。
    let mut out = raw.clone();
    let mut i = 0usize;
    while i < classes.len() {
        if !is_neutral(classes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < classes.len() && is_neutral(classes[i]) {
            i += 1;
        }
        let end = i;
        let forced_base = (start..end).any(|j| classes[j] == CharClass::B);
        let prev = (0..start)
            .rev()
            .find(|&j| !is_neutral(classes[j]) && !is_format(classes[j]));
        let next =
            (end..classes.len()).find(|&j| !is_neutral(classes[j]) && !is_format(classes[j]));
        let level = if forced_base {
            base
        } else {
            match (prev, next) {
                (Some(p), Some(n)) if raw[p] == raw[n] => raw[p],
                (Some(p), Some(n)) if raw[p] % 2 == raw[n] % 2 => raw[p].max(raw[n]),
                _ => base,
            }
        };
        for slot in out.iter_mut().take(end).skip(start) {
            *slot = level;
        }
    }
    out
}

fn is_neutral(cls: CharClass) -> bool {
    matches!(
        cls,
        CharClass::Ws | CharClass::On | CharClass::B | CharClass::S
    )
}

fn is_format(cls: CharClass) -> bool {
    matches!(
        cls,
        CharClass::Lre | CharClass::Rle | CharClass::Lro | CharClass::Rlo | CharClass::Pdf
    )
}

/// UAX #9 L2：从最高层到 1 层，逐层反转“层级 ≥ 当前层”的连续块。
fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let max_level = levels.iter().copied().max().unwrap_or(0);
    for level in (1..=max_level).rev() {
        let mut i = 0usize;
        while i < order.len() {
            if levels[order[i]] >= level {
                let start = i;
                while i < order.len() && levels[order[i]] >= level {
                    i += 1;
                }
                order[start..i].reverse();
            } else {
                i += 1;
            }
        }
    }
    order
}

/// emoji 优先 + 覆盖打分（`FontCollection.cpp:325-409,452-462`；`fontset.rs:133-160`）。
fn is_emoji(cp: u32) -> bool {
    matches!(cp, 0x1F000..=0x1FAFF | 0x2600..=0x27BF)
}

fn select_font<F: FontShapeSource + ?Sized>(fonts: &[FontEntry<'_, F>], cp: u32) -> usize {
    let emoji = is_emoji(cp);
    let mut best = 0usize;
    let mut best_score = i32::MIN;
    for (i, entry) in fonts.iter().enumerate() {
        if entry.font.glyph_for(cp) == 0 {
            continue;
        }
        let mut score = entry.priority;
        if emoji && entry.emoji {
            score += 1000;
        }
        // 同分靠前（`fontset.rs:159-160` 的稳定 tie-breaking）。
        score -= i as i32;
        if score > best_score {
            best_score = score;
            best = i;
        }
    }
    best
}

/// 段内整形：cmap → **按 feature 门控的** GSUB 单替换 → GSUB 最长连字（cluster 合并）。
fn shape_segment<F: FontShapeSource + ?Sized>(
    font: &F,
    chars: &[CharInfo],
    font_index: usize,
    level: u8,
    features: &ShapeFeatures,
    out: &mut Vec<PendingGlyph>,
) {
    let mut glyphs: Vec<PendingGlyph> = chars
        .iter()
        .map(|c| PendingGlyph {
            gid: font.glyph_for(c.ch as u32),
            cluster_start: c.byte_start,
            cluster_end: c.byte_start + c.ch.len_utf8(),
            char_index: c.index,
            font_index,
            level,
        })
        .collect();

    // GSUB LookupType 1：**只应用启用 feature 引用的 lookup**（`字形` gating 见
    // `gated_single_substitutions`），不再对每条 cmap 映射无条件替换。
    for sub in font.single_substitutions_for(features) {
        for g in &mut glyphs {
            if g.gid == sub.glyph {
                g.gid = sub.substitute;
            }
        }
    }

    // GSUB LookupType 4：同样按 feature 门控；贪婪最长匹配，与 Wave 1
    // `apply_ligatures`（`sfnt.rs:982-1011`）一致。
    let ligatures = font.ligatures_for(features);
    let mut result: Vec<PendingGlyph> = Vec::with_capacity(glyphs.len());
    let mut i = 0usize;
    while i < glyphs.len() {
        let mut best: Option<(usize, u16)> = None;
        for lig in &ligatures {
            let len = lig.components.len();
            if len >= 2
                && i + len <= glyphs.len()
                && glyphs[i..i + len]
                    .iter()
                    .zip(&lig.components)
                    .all(|(g, &c)| g.gid == c)
                && best.is_none_or(|(bl, _)| len > bl)
            {
                best = Some((len, lig.ligature));
            }
        }
        match best {
            Some((len, lig_gid)) => {
                let mut merged = glyphs[i].clone();
                merged.gid = lig_gid;
                merged.cluster_end = glyphs[i + len - 1].cluster_end;
                // char_index 保留首字符，L2 重排时连字整体位于首字符位置。
                result.push(merged);
                i += len;
            }
            None => {
                result.push(glyphs[i].clone());
                i += 1;
            }
        }
    }
    out.extend(result);
}

// ---------------------------------------------------------------------------
// 固定向量测试（§5 V32 / V33 / V36 / V37 + run merge / BiDi / fallback）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u16(out: &mut [u8], off: usize, v: u16) {
        out[off..off + 2].copy_from_slice(&v.to_be_bytes());
    }
    fn put_i16(out: &mut [u8], off: usize, v: i16) {
        out[off..off + 2].copy_from_slice(&v.to_be_bytes());
    }
    fn put_u32(out: &mut [u8], off: usize, v: u32) {
        out[off..off + 4].copy_from_slice(&v.to_be_bytes());
    }
    fn push_u16(out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&v.to_be_bytes());
    }
    fn push_i16(out: &mut Vec<u8>, v: i16) {
        out.extend_from_slice(&v.to_be_bytes());
    }
    fn push_u32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_be_bytes());
    }

    fn sfnt(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut sorted = tables.to_vec();
        sorted.sort_by_key(|t| t.0);
        let n = sorted.len();
        let mut out = vec![0u8; 12 + 16 * n];
        put_u32(&mut out, 0, 0x0001_0000);
        put_u16(&mut out, 4, n as u16);
        let mut offset = 12 + 16 * n;
        for (i, (tag, data)) in sorted.iter().enumerate() {
            let rec = 12 + 16 * i;
            out[rec..rec + 4].copy_from_slice(tag);
            put_u32(&mut out, rec + 8, offset as u32);
            put_u32(&mut out, rec + 12, data.len() as u32);
            out.extend_from_slice(data);
            offset += data.len();
            while !offset.is_multiple_of(4) {
                out.push(0);
                offset += 1;
            }
        }
        out
    }

    fn head() -> Vec<u8> {
        let mut t = vec![0u8; 54];
        put_u32(&mut t, 0, 0x0001_0000);
        put_u16(&mut t, 18, 1000);
        put_i16(&mut t, 50, 0);
        t
    }
    fn hhea() -> Vec<u8> {
        let mut t = vec![0u8; 36];
        put_u32(&mut t, 0, 0x0001_0000);
        put_i16(&mut t, 4, 800);
        put_i16(&mut t, 6, -200);
        put_i16(&mut t, 8, 100);
        put_u16(&mut t, 34, 14);
        t
    }
    fn hmtx() -> Vec<u8> {
        let advances: [u16; 14] = [
            500, 600, 500, 900, 400, 400, 500, 500, 500, 500, 500, 500, 500, 500,
        ];
        let mut t = Vec::new();
        for a in advances {
            push_u16(&mut t, a);
            push_i16(&mut t, 0);
        }
        t
    }
    fn maxp() -> Vec<u8> {
        let mut t = vec![0u8; 6];
        put_u32(&mut t, 0, 0x0001_0000);
        put_u16(&mut t, 4, 14);
        t
    }

    fn cmap4(mapping: &[(u32, u16)]) -> Vec<u8> {
        let mut pairs: Vec<(u32, u16)> = mapping.to_vec();
        pairs.sort_by_key(|p| p.0);
        let seg = pairs.len() + 1;
        let mut t = Vec::new();
        push_u16(&mut t, 4);
        let length_pos = t.len();
        push_u16(&mut t, 0);
        push_u16(&mut t, 0);
        push_u16(&mut t, (seg * 2) as u16);
        push_u16(&mut t, 0);
        push_u16(&mut t, 0);
        push_u16(&mut t, 0);
        for &(cp, _) in &pairs {
            push_u16(&mut t, cp as u16);
        }
        push_u16(&mut t, 0xFFFF);
        push_u16(&mut t, 0);
        for &(cp, _) in &pairs {
            push_u16(&mut t, cp as u16);
        }
        push_u16(&mut t, 0xFFFF);
        let delta_start = 16 + 4 * seg;
        for _ in 0..seg {
            push_u16(&mut t, 0);
        }
        for (i, &(cp, gid)) in pairs.iter().enumerate() {
            put_u16(&mut t, delta_start + 2 * i, gid.wrapping_sub(cp as u16));
        }
        push_u16(&mut t, 1);
        for _ in 0..seg {
            push_u16(&mut t, 0);
        }
        let len = t.len() as u16;
        put_u16(&mut t, length_pos, len);
        t
    }

    fn cmap12(mapping: &[(u32, u16)]) -> Vec<u8> {
        let mut pairs: Vec<(u32, u16)> = mapping.to_vec();
        pairs.sort_by_key(|p| p.0);
        let mut t = Vec::new();
        push_u16(&mut t, 12);
        push_u16(&mut t, 0);
        let length_pos = t.len();
        push_u32(&mut t, 0);
        push_u32(&mut t, 0);
        push_u32(&mut t, pairs.len() as u32);
        for &(cp, gid) in &pairs {
            push_u32(&mut t, cp);
            push_u32(&mut t, cp);
            push_u32(&mut t, gid as u32);
        }
        let len = t.len() as u32;
        put_u32(&mut t, length_pos, len);
        t
    }

    /// 与 §3.0 / Wave 1 `sfnt.rs` 测试夹具一致：同时给出 format 4 与 format 12，
    /// cmap 子表优先级选中 (3,10) format 12（`sfnt.rs:323-367`）。
    fn cmap(mapping: &[(u32, u16)]) -> Vec<u8> {
        let f4 = cmap4(mapping);
        let f12 = cmap12(mapping);
        let mut t = vec![0u8; 4 + 8 * 2];
        put_u16(&mut t, 0, 0);
        put_u16(&mut t, 2, 2);
        put_u16(&mut t, 4, 3);
        put_u16(&mut t, 6, 1);
        put_u32(&mut t, 8, 20);
        put_u16(&mut t, 12, 3);
        put_u16(&mut t, 14, 10);
        put_u32(&mut t, 16, 20 + f4.len() as u32);
        t.extend_from_slice(&f4);
        t.extend_from_slice(&f12);
        t
    }

    fn kern() -> Vec<u8> {
        let mut sub = Vec::new();
        push_u16(&mut sub, 0);
        push_u16(&mut sub, 18);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 6);
        push_u16(&mut sub, 0);
        push_u16(&mut sub, 6);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 2);
        push_i16(&mut sub, -80);
        let mut t = Vec::new();
        push_u16(&mut t, 0x0001);
        push_u16(&mut t, 1);
        push_u32(&mut t, 8);
        t.extend_from_slice(&sub);
        t
    }

    /// 构造带 `DFLT` script / FeatureList / LookupList 的 GSUB 表。
    /// `features` 每项为 `(四字节 tag, 该 feature 引用的 lookup 下标)`；
    /// `lookups` 为按 lookup 下标排列的完整 lookup 表字节。
    fn gsub_with_features(features: &[([u8; 4], &[u16])], lookups: &[Vec<u8>]) -> Vec<u8> {
        // DFLT script：ScriptList(2+6) + ScriptTable(4) + LangSys(6+2N)。
        let indices: Vec<u16> = (0..features.len() as u16).collect();
        let mut script = Vec::new();
        push_u16(&mut script, 1);
        script.extend_from_slice(b"DFLT");
        push_u16(&mut script, 8);
        push_u16(&mut script, 4); // defaultLangSysOffset
        push_u16(&mut script, 0); // langSysCount
        push_u16(&mut script, 0); // lookupOrderOffset
        push_u16(&mut script, 0xFFFF); // requiredFeatureIndex
        push_u16(&mut script, indices.len() as u16);
        for i in &indices {
            push_u16(&mut script, *i);
        }

        let mut feature_list = Vec::new();
        push_u16(&mut feature_list, features.len() as u16);
        let mut feature_tables = Vec::new();
        let record_end = 2 + 6 * features.len();
        for (tag, lookup_indices) in features {
            feature_list.extend_from_slice(tag);
            push_u16(
                &mut feature_list,
                (record_end + feature_tables.len()) as u16,
            );
            push_u16(&mut feature_tables, 0); // featureParamsOffset
            push_u16(&mut feature_tables, lookup_indices.len() as u16);
            for i in *lookup_indices {
                push_u16(&mut feature_tables, *i);
            }
        }
        feature_list.extend_from_slice(&feature_tables);

        let mut lookup_list = Vec::new();
        push_u16(&mut lookup_list, lookups.len() as u16);
        let mut lookup_bodies = Vec::new();
        for lookup in lookups {
            push_u16(
                &mut lookup_list,
                (2 + 2 * lookups.len() + lookup_bodies.len()) as u16,
            );
            lookup_bodies.extend_from_slice(lookup);
        }
        lookup_list.extend_from_slice(&lookup_bodies);

        let script_off = 10usize;
        let feature_off = script_off + script.len();
        let lookup_off = feature_off + feature_list.len();
        let mut out = vec![0u8; 10];
        put_u32(&mut out, 0, 0x0001_0000);
        put_u16(&mut out, 4, script_off as u16);
        put_u16(&mut out, 6, feature_off as u16);
        put_u16(&mut out, 8, lookup_off as u16);
        out.extend_from_slice(&script);
        out.extend_from_slice(&feature_list);
        out.extend_from_slice(&lookup_list);
        out
    }

    /// GSUB LookupType 4：`(4,5) -> 3`，与 §3.0 固定字体一致（挂在 `liga` 下）。
    fn gsub_lig() -> Vec<u8> {
        let mut lig = Vec::new();
        push_u16(&mut lig, 3);
        push_u16(&mut lig, 2);
        push_u16(&mut lig, 5);
        let mut ligset = Vec::new();
        push_u16(&mut ligset, 1);
        push_u16(&mut ligset, 4);
        ligset.extend_from_slice(&lig);
        let mut coverage = Vec::new();
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 4);
        let mut sub = Vec::new();
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 8);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 20);
        sub.extend_from_slice(&coverage);
        while sub.len() < 20 {
            sub.push(0);
        }
        sub.extend_from_slice(&ligset);
        let mut lookup = Vec::new();
        push_u16(&mut lookup, 4);
        push_u16(&mut lookup, 0);
        push_u16(&mut lookup, 1);
        push_u16(&mut lookup, 8);
        lookup.extend_from_slice(&sub);
        gsub_with_features(&[(*b"liga", &[0])], &[lookup])
    }

    /// GSUB LookupType 1 format 2 子表 + lookup：`from -> to`（coverage 格式 1）。
    fn single_sub_lookup(from: u16, to: u16) -> Vec<u8> {
        let mut coverage = Vec::new();
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, from);
        let mut sub = Vec::new();
        push_u16(&mut sub, 2);
        push_u16(&mut sub, 8);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, to);
        sub.extend_from_slice(&coverage);
        while sub.len() < 8 {
            sub.push(0);
        }
        sub.extend_from_slice(&coverage);
        let mut lookup = Vec::new();
        push_u16(&mut lookup, 1);
        push_u16(&mut lookup, 0);
        push_u16(&mut lookup, 1);
        push_u16(&mut lookup, 8);
        lookup.extend_from_slice(&sub);
        lookup
    }

    /// GPOS PairPos format 1：`(1,2)` XAdvance = -80（回退路径）。
    fn gpos() -> Vec<u8> {
        let mut coverage = Vec::new();
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 1);
        let mut pairset = Vec::new();
        push_u16(&mut pairset, 1);
        push_u16(&mut pairset, 2);
        push_i16(&mut pairset, -80);
        let mut sub = Vec::new();
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 8);
        push_u16(&mut sub, 0x0004);
        push_u16(&mut sub, 0);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 20);
        sub.extend_from_slice(&coverage);
        while sub.len() < 20 {
            sub.push(0);
        }
        sub.extend_from_slice(&pairset);
        let mut lookup = Vec::new();
        push_u16(&mut lookup, 2);
        push_u16(&mut lookup, 0);
        push_u16(&mut lookup, 1);
        push_u16(&mut lookup, 8);
        lookup.extend_from_slice(&sub);
        let mut list = Vec::new();
        push_u16(&mut list, 1);
        push_u16(&mut list, 4);
        list.extend_from_slice(&lookup);
        let mut t = vec![0u8; 10];
        put_u16(&mut t, 0, 1);
        put_u16(&mut t, 8, 10);
        t.extend_from_slice(&list);
        t
    }

    fn mapping_full() -> Vec<(u32, u16)> {
        vec![
            (0x41, 1),
            (0x56, 2),
            (0xFB01, 3),
            (0x66, 4),
            (0x69, 5),
            (0x61, 6),
            (0x62, 7),
            (0x63, 8),
            (0x20, 9),
            (0x05E9, 10),
            (0x05DC, 11),
            (0x05D5, 12),
            (0x05DD, 13),
        ]
    }

    /// §3.0 的完整合成字体（含 kern / GSUB / GPOS）。
    fn full_font() -> Vec<u8> {
        sfnt(&[
            (*b"head", head()),
            (*b"hhea", hhea()),
            (*b"hmtx", hmtx()),
            (*b"maxp", maxp()),
            (*b"cmap", cmap(&mapping_full())),
            (*b"kern", kern()),
            (*b"GSUB", gsub_lig()),
            (*b"GPOS", gpos()),
        ])
    }

    /// 仅带 cmap 的字体，用于覆盖/回退测试。
    fn font_with_mapping(mapping: &[(u32, u16)]) -> Vec<u8> {
        sfnt(&[
            (*b"head", head()),
            (*b"hhea", hhea()),
            (*b"hmtx", hmtx()),
            (*b"maxp", maxp()),
            (*b"cmap", cmap(mapping)),
        ])
    }

    fn flat(runs: &[GlyphRun]) -> Vec<GlyphId> {
        runs.iter().flat_map(|r| r.glyphs.iter().copied()).collect()
    }

    #[test]
    fn v32_kern_positions_are_exact() {
        let bytes = full_font();
        let font = FontRef::new(&bytes).unwrap();
        let runs = shape("AV", &[FontEntry::new(0, &font, 10.0)], TextDirection::Ltr);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].glyphs, vec![1, 2]);
        assert_eq!(runs[0].bidi_level, 0);
        let xs: Vec<f32> = runs[0].positions.iter().map(|p| p.x).collect();
        assert_eq!(xs.len(), 2);
        assert!((xs[0] - 0.0).abs() <= 1e-6, "{xs:?}");
        assert!((xs[1] - 5.2).abs() <= 1e-6, "{xs:?}");
        assert!((runs[0].positions[1].x - runs[0].positions[0].x - 5.2).abs() <= 1e-6);
    }

    #[test]
    fn v33_ligature_fi_is_glyph_three() {
        let bytes = full_font();
        let font = FontRef::new(&bytes).unwrap();
        let runs = shape("fi", &[FontEntry::new(0, &font, 10.0)], TextDirection::Ltr);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].glyphs, vec![3]);
        let xs: Vec<f32> = runs[0].positions.iter().map(|p| p.x).collect();
        assert_eq!(xs, vec![0.0]);
        assert!((runs[0].advance_total(&font, 10.0, 1.0) - 9.0).abs() <= 1e-6);
        let detailed = shape_detailed("fi", &[FontEntry::new(0, &font, 10.0)], TextDirection::Ltr);
        assert_eq!(detailed[0].clusters, vec![0..2]);
    }

    #[test]
    fn v36_bidi_visual_order_is_exact() {
        let bytes = full_font();
        let font = FontRef::new(&bytes).unwrap();
        let runs = shape(
            "abc שלום",
            &[FontEntry::new(0, &font, 10.0)],
            TextDirection::Ltr,
        );
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert_eq!(runs[0].glyphs, vec![6, 7, 8, 9]);
        assert_eq!(runs[0].bidi_level, 0);
        assert_eq!(runs[1].glyphs, vec![13, 12, 11, 10]);
        assert_eq!(runs[1].bidi_level, 1);
        assert_eq!(flat(&runs), vec![6, 7, 8, 9, 13, 12, 11, 10]);
        assert!(runs[1].is_rtl());
    }

    #[test]
    fn rtl_paragraph_is_one_reversed_run() {
        let bytes = full_font();
        let font = FontRef::new(&bytes).unwrap();
        let runs = shape(
            "שלום",
            &[FontEntry::new(0, &font, 10.0)],
            TextDirection::Auto,
        );
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].glyphs, vec![13, 12, 11, 10]);
        assert_eq!(runs[0].bidi_level, 1);
        let xs: Vec<f32> = runs[0].positions.iter().map(|p| p.x).collect();
        assert_eq!(xs, vec![0.0, 5.0, 10.0, 15.0]);
    }

    #[test]
    fn v37_fallback_produces_distinct_font_ids() {
        let ascii = font_with_mapping(&[(0x41, 1), (0x61, 6), (0x20, 9)]);
        let hebrew = font_with_mapping(&[(0x05E9, 10), (0x05DC, 11), (0x05D5, 12), (0x05DD, 13)]);
        let a = FontRef::new(&ascii).unwrap();
        let b = FontRef::new(&hebrew).unwrap();
        let runs = shape(
            "Aש",
            &[FontEntry::new(11, &a, 10.0), FontEntry::new(22, &b, 10.0)],
            TextDirection::Ltr,
        );
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert_eq!(runs[0].font_id, 11);
        assert_eq!(runs[0].glyphs, vec![1]);
        assert_eq!(runs[1].font_id, 22);
        assert_eq!(runs[1].glyphs, vec![10]);
    }

    #[test]
    fn adjacent_same_font_runs_are_merged() {
        let bytes = full_font();
        let font = FontRef::new(&bytes).unwrap();
        // U+202A (LRE) 不产出字形；左右两段同为 font 0 / level 0，必须合并。
        let runs = shape(
            "a\u{202A}b",
            &[FontEntry::new(0, &font, 10.0)],
            TextDirection::Ltr,
        );
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].glyphs, vec![6, 7]);
        assert_eq!(runs[0].positions.len(), 2);
    }

    #[test]
    fn unresolved_codepoints_keep_notdef() {
        let bytes = full_font();
        let font = FontRef::new(&bytes).unwrap();
        let runs = shape("Ω", &[FontEntry::new(0, &font, 10.0)], TextDirection::Ltr);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].glyphs, vec![0]);
    }

    #[test]
    fn gsub_single_substitution_applies_before_ligature() {
        // LookupType 1 format 2：'a' gid6 -> gid7，挂在默认启用的 `ccmp` feature 下。
        let gsub = gsub_with_features(&[(*b"ccmp", &[0])], &[single_sub_lookup(6, 7)]);
        let bytes = sfnt(&[
            (*b"head", head()),
            (*b"hhea", hhea()),
            (*b"hmtx", hmtx()),
            (*b"maxp", maxp()),
            (*b"cmap", cmap(&[(0x61, 6)])),
            (*b"GSUB", gsub),
        ]);
        let font = FontRef::new(&bytes).unwrap();
        let runs = shape("a", &[FontEntry::new(0, &font, 10.0)], TextDirection::Ltr);
        assert_eq!(runs[0].glyphs, vec![7]);
    }

    #[test]
    fn unrelated_letter_is_not_substituted_unless_its_feature_is_enabled() {
        // 回归：审计中 MiSans 的 'Z'(197)→226 属于装饰性 feature（这里用 `ss01`），
        // 默认 feature 集绝不能触发；显式开启 `ss01` 才替换。
        let gsub = gsub_with_features(&[(*b"ss01", &[0])], &[single_sub_lookup(197, 226)]);
        let bytes = sfnt(&[
            (*b"head", head()),
            (*b"hhea", hhea()),
            (*b"hmtx", hmtx()),
            (*b"maxp", maxp()),
            (*b"cmap", cmap(&[(0x5A, 197)])),
            (*b"GSUB", gsub),
        ]);
        let font = FontRef::new(&bytes).unwrap();

        let default_runs = shape("Z", &[FontEntry::new(0, &font, 10.0)], TextDirection::Ltr);
        assert_eq!(default_runs[0].glyphs, vec![197], "默认 feature 不得替换 Z");

        let explicit = ShapeFeatures::default().with_tag("ss01");
        let enabled_runs = shape_with_features(
            "Z",
            &[FontEntry::new(0, &font, 10.0)],
            TextDirection::Ltr,
            Some(&explicit),
        );
        assert_eq!(enabled_runs[0].glyphs, vec![226], "ss01 显式开启后应替换");

        let empty = ShapeFeatures::new();
        let empty_runs = shape_with_features(
            "Z",
            &[FontEntry::new(0, &font, 10.0)],
            TextDirection::Ltr,
            Some(&empty),
        );
        assert_eq!(empty_runs[0].glyphs, vec![197], "空 feature 集不得替换");
    }

    #[test]
    fn ligature_is_gated_by_liga_feature() {
        let bytes = full_font();
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(
            shape("fi", &[FontEntry::new(0, &font, 10.0)], TextDirection::Ltr)[0].glyphs,
            vec![3],
            "默认 liga 开启应连字"
        );
        let no_liga = ShapeFeatures::default().without_tag("liga");
        assert_eq!(
            shape_with_features(
                "fi",
                &[FontEntry::new(0, &font, 10.0)],
                TextDirection::Ltr,
                Some(&no_liga)
            )[0]
            .glyphs,
            vec![4, 5],
            "liga 关闭后保留 f/i 独立字形"
        );
    }

    #[test]
    fn empty_text_has_no_runs() {
        let bytes = full_font();
        let font = FontRef::new(&bytes).unwrap();
        assert!(shape("", &[FontEntry::new(0, &font, 10.0)], TextDirection::Auto).is_empty());
        assert!(shape::<FontRef<'_>>("abc", &[], TextDirection::Ltr).is_empty());
    }

    #[test]
    fn bidi_embedding_levels_are_monotone() {
        let chars: Vec<CharInfo> = "aאבb"
            .char_indices()
            .enumerate()
            .map(|(index, (byte_start, ch))| CharInfo {
                index,
                byte_start,
                ch,
            })
            .collect();
        let levels = resolve_levels(&chars, 0);
        assert_eq!(levels, vec![0, 1, 1, 0]);
        assert_eq!(visual_order(&levels), vec![0, 2, 1, 3]);
    }
}
