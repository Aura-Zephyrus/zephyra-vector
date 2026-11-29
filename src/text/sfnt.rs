#![forbid(unsafe_code)]
//! 纯 Rust 的 SFNT / TrueType 字体表解析器（Wave 1 Package B）。
//!
//! 本模块只读取不可变字体字节，不调用任何原生字体后端，不依赖外部 crate，不使用 unsafe。
//! 语义对齐 Skia 的可观察行为：
//!
//! - 表目录与 TTC 选择：`src/core/SkFontStream.cpp:62-107,178-218`（Skia 不校验 checksum，
//!   只做边界裁剪；本模块同样暴露 checksum 但不因它拒绝字体）。
//! - 字符到字形：`src/core/SkTypeface.cpp:365-375,415-438`；缺失字形一律为 0
//!   （`.notdef` 必须可渲染，不能被丢弃）。
//! - 前进宽度与位置累加：`src/core/SkFont.cpp:204-218,268-292`（按逻辑顺序累加
//!   `advanceVector()`，kerning 施加在前一个 advance 之后）。
//! - 度量：`src/core/SkFont.cpp:322-338,342-358`；`include/core/SkFontMetrics.h:44-50`。
//!
//! 所有整数按 big-endian 读取；所有表访问都有边界检查， hostile font 不会 panic。
//! 对外 API 使用英文标识符，文档为中文，便于 Wave 2 的 shaper / hinting 直接消费。

use std::error::Error;
use std::fmt;

/// 字形编号。对应 Skia 的 `SkGlyphID`（`uint16_t`）。
pub type GlyphId = u16;

/// 四个字节的 SFNT 表标签（如 `b'cmap'`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TableTag(pub [u8; 4]);

impl TableTag {
    /// 从四个字节构造标签。
    pub const fn new(a: u8, b: u8, c: u8, d: u8) -> Self {
        Self([a, b, c, d])
    }

    /// 从 big-endian `u32` 构造标签。
    pub const fn from_u32(value: u32) -> Self {
        Self(value.to_be_bytes())
    }

    /// 转为 big-endian `u32`（SkFontStream 目录里的原始表示）。
    pub const fn as_u32(self) -> u32 {
        u32::from_be_bytes(self.0)
    }

    /// `head`：字体头，含 unitsPerEm 与 loca 格式。
    pub const HEAD: Self = Self::new(b'h', b'e', b'a', b'd');
    /// `hhea`：水平头，含 ascender/descender/lineGap/numberOfHMetrics。
    pub const HHEA: Self = Self::new(b'h', b'h', b'e', b'a');
    /// `hmtx`：水平度量，含 advance 与 left side bearing。
    pub const HMTX: Self = Self::new(b'h', b'm', b't', b'x');
    /// `maxp`：字形数量。
    pub const MAXP: Self = Self::new(b'm', b'a', b'x', b'p');
    /// `cmap`：字符到字形映射。
    pub const CMAP: Self = Self::new(b'c', b'm', b'a', b'p');
    /// `glyf`：TrueType 轮廓。
    pub const GLYF: Self = Self::new(b'g', b'l', b'y', b'f');
    /// `loca`：glyf 的偏移表。
    pub const LOCA: Self = Self::new(b'l', b'o', b'c', b'a');
    /// `kern`：传统字距对。
    pub const KERN: Self = Self::new(b'k', b'e', b'r', b'n');
    /// `GSUB`：字形替换。
    pub const GSUB: Self = Self::new(b'G', b'S', b'U', b'B');
    /// `GPOS`：字形定位。
    pub const GPOS: Self = Self::new(b'G', b'P', b'O', b'S');
    /// `OS/2`：x-height / cap-height / strikeout 等。
    pub const OS2: Self = Self::new(b'O', b'S', b'/', b'2');
    /// `post`：下划线位置与厚度（Fixed 16.16）。
    pub const POST: Self = Self::new(b'p', b'o', b's', b't');
}

/// 解析失败的原因。所有公开查询函数在出错时返回安全默认值或 `Err`，绝不 panic。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// 数据被截断或偏移越界。
    Truncated,
    /// SFNT / 子表版本不支持。
    InvalidVersion,
    /// 必需的字体表不存在。
    MissingTable(TableTag),
    /// 表结构格式不支持。
    InvalidFormat,
    /// 索引超出表内元素范围。
    InvalidIndex,
    /// 数值溢出或不一致（例如 loca 非单调）。
    OutOfRange,
    /// 组合字形递归过深或存在环。
    RecursionLimit,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("truncated or out-of-bounds font data"),
            Self::InvalidVersion => f.write_str("unsupported sfnt version"),
            Self::MissingTable(tag) => {
                write!(f, "missing required table {:?}", tag.0)
            }
            Self::InvalidFormat => f.write_str("unsupported table format"),
            Self::InvalidIndex => f.write_str("index out of range"),
            Self::OutOfRange => f.write_str("inconsistent or overflowing font value"),
            Self::RecursionLimit => f.write_str("composite glyph recursion limit exceeded"),
        }
    }
}

impl Error for ParseError {}

// ---------------------------------------------------------------------------
// 安全的 big-endian 读取原语
// ---------------------------------------------------------------------------

fn slice_at(data: &[u8], off: usize, len: usize) -> Result<&[u8], ParseError> {
    let end = off.checked_add(len).ok_or(ParseError::Truncated)?;
    data.get(off..end).ok_or(ParseError::Truncated)
}

/// 取从 `off` 到数据末尾的切片（子表内部偏移后续自行检查边界）。
fn tail_at(data: &[u8], off: usize) -> Result<&[u8], ParseError> {
    slice_at(data, off, data.len().saturating_sub(off))
}

fn u8_at(data: &[u8], off: usize) -> Result<u8, ParseError> {
    Ok(slice_at(data, off, 1)?[0])
}

fn u16_at(data: &[u8], off: usize) -> Result<u16, ParseError> {
    let s = slice_at(data, off, 2)?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}

fn i16_at(data: &[u8], off: usize) -> Result<i16, ParseError> {
    Ok(u16_at(data, off)? as i16)
}

fn u32_at(data: &[u8], off: usize) -> Result<u32, ParseError> {
    let s = slice_at(data, off, 4)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn i32_at(data: &[u8], off: usize) -> Result<i32, ParseError> {
    Ok(u32_at(data, off)? as i32)
}

/// F2Dot14 定点数（16 位，范围 [-2, 2)）。
fn f2dot14_at(data: &[u8], off: usize) -> Result<f32, ParseError> {
    Ok(i16_at(data, off)? as f32 / 16384.0)
}

/// 顺序读取游标；所有读取都经过边界检查。
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], ParseError> {
        let s = slice_at(self.data, self.pos, len)?;
        self.pos = self.pos.checked_add(len).ok_or(ParseError::Truncated)?;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, ParseError> {
        let v = u8_at(self.data, self.pos)?;
        self.pos += 1;
        Ok(v)
    }

    fn u16(&mut self) -> Result<u16, ParseError> {
        let v = u16_at(self.data, self.pos)?;
        self.pos += 2;
        Ok(v)
    }

    fn i16(&mut self) -> Result<i16, ParseError> {
        Ok(self.u16()? as i16)
    }

    fn skip(&mut self, len: usize) -> Result<(), ParseError> {
        self.take(len).map(|_| ())
    }
}

// ---------------------------------------------------------------------------
// SFNT 容器
// ---------------------------------------------------------------------------

/// 目录中的一条表记录。offset 相对整个字体文件起点（TTC 中也如此，
/// 见 `src/core/SkFontStream.cpp:92,188`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableRecord {
    /// 表标签。
    pub tag: TableTag,
    /// 文件里的 checksum；Skia 读取但不校验，本模块同样不因它拒绝字体。
    pub checksum: u32,
    /// 文件内偏移。
    pub offset: usize,
    /// 字节长度。
    pub length: usize,
}

/// 不可变字体字节的借用视图。所有方法都是确定性的、无内部可变状态。
#[derive(Debug, Clone)]
pub struct FontRef<'a> {
    data: &'a [u8],
    tables: Vec<TableRecord>,
    /// 选择的 TTC 子字体索引（普通 sfnt 为 0）。
    pub ttc_index: u32,
}

impl<'a> FontRef<'a> {
    /// 解析普通 sfnt，或 TTC 的第 0 个子字体。
    pub fn new(data: &'a [u8]) -> Result<Self, ParseError> {
        Self::with_ttc_index(data, 0)
    }

    /// 解析 sfnt；`ttc_index` 用于 `ttcf` 集合。
    ///
    /// 与 `SkFontStream.cpp:76-99` 一致：先识别 `'ttcf'`，再按索引取局部
    /// `SkSFNTHeader` 的文件内偏移，表目录中的表偏移仍是绝对文件偏移。
    pub fn with_ttc_index(data: &'a [u8], ttc_index: u32) -> Result<Self, ParseError> {
        let first = u32_at(data, 0)?;
        let mut base = 0usize;
        if first == 0x7474_6366 {
            // 'ttcf'
            let count = u32_at(data, 8)? as usize;
            let idx = ttc_index as usize;
            if idx >= count {
                return Err(ParseError::InvalidIndex);
            }
            base = (u32_at(
                data,
                12usize.checked_add(4 * idx).ok_or(ParseError::Truncated)?,
            )?) as usize;
        } else if ttc_index != 0 {
            return Err(ParseError::InvalidIndex);
        }

        let version = u32_at(data, base)?;
        // 0x00010000 TrueType, 0x4F54544F 'OTTO', 0x74727565 'true', 0x74797031 'typ1'
        if !matches!(
            version,
            0x0001_0000 | 0x4F54_544F | 0x7472_7565 | 0x7479_7031
        ) {
            return Err(ParseError::InvalidVersion);
        }
        let count = u16_at(data, base.checked_add(4).ok_or(ParseError::Truncated)?)? as usize;
        let dir = base.checked_add(12).ok_or(ParseError::OutOfRange)?;
        let bytes = count.checked_mul(16).ok_or(ParseError::OutOfRange)?;
        slice_at(data, dir, bytes)?;

        let mut tables = Vec::with_capacity(count);
        for i in 0..count {
            let p = dir + 16 * i;
            let tag = TableTag::from_u32(u32_at(data, p)?);
            let checksum = u32_at(data, p + 4)?;
            let offset = u32_at(data, p + 8)? as usize;
            let length = u32_at(data, p + 12)? as usize;
            // SkFontStream::GetTableData 对越界表返回 0；这里跳过坏记录，
            // 让其余表仍然可用（hostile font 不得使整个字体不可读）。
            if slice_at(data, offset, length).is_ok() {
                tables.push(TableRecord {
                    tag,
                    checksum,
                    offset,
                    length,
                });
            }
        }
        Ok(Self {
            data,
            tables,
            ttc_index,
        })
    }

    /// 字体字节（只读）。
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// 目录中的全部有效表记录。
    pub fn tables(&self) -> &[TableRecord] {
        &self.tables
    }

    /// 按标签查表；不存在或越界时返回 `None`。
    pub fn table(&self, tag: TableTag) -> Option<&'a [u8]> {
        for record in &self.tables {
            if record.tag == tag {
                return slice_at(self.data, record.offset, record.length).ok();
            }
        }
        None
    }

    /// `head.unitsPerEm`；为 0 时返回错误以免除零。
    pub fn units_per_em(&self) -> Result<u16, ParseError> {
        let head = self
            .table(TableTag::HEAD)
            .ok_or(ParseError::MissingTable(TableTag::HEAD))?;
        let upem = u16_at(head, 18)?;
        if upem == 0 {
            return Err(ParseError::OutOfRange);
        }
        Ok(upem)
    }

    /// `maxp.numGlyphs`。
    pub fn num_glyphs(&self) -> Result<u16, ParseError> {
        let maxp = self
            .table(TableTag::MAXP)
            .ok_or(ParseError::MissingTable(TableTag::MAXP))?;
        u16_at(maxp, 4)
    }

    // -----------------------------------------------------------------------
    // cmap：字符 → 字形
    // -----------------------------------------------------------------------

    /// 选择 cmap 子表。优先级与 P17 一致：
    /// `(3,10) > (3,1) > (0,4) > (0,3) > (3,0)`；
    /// 若都没有，退回第一张格式受支持的子表。
    fn cmap_subtable(&self) -> Result<&'a [u8], ParseError> {
        let cmap = self
            .table(TableTag::CMAP)
            .ok_or(ParseError::MissingTable(TableTag::CMAP))?;
        let count = u16_at(cmap, 2)? as usize;
        let mut best_rank = usize::MAX;
        let mut best_off: Option<usize> = None;
        let mut fallback_off: Option<usize> = None;
        for i in 0..count {
            let p = 4usize.checked_add(8 * i).ok_or(ParseError::OutOfRange)?;
            let platform = u16_at(cmap, p)?;
            let encoding = u16_at(cmap, p + 2)?;
            let off = u32_at(cmap, p + 4)? as usize;
            let rank = match (platform, encoding) {
                (3, 10) => Some(0),
                (3, 1) => Some(1),
                (0, 4) => Some(2),
                (0, 3) => Some(3),
                (3, 0) => Some(4),
                _ => None,
            };
            if let Some(r) = rank {
                if r < best_rank {
                    best_rank = r;
                    best_off = Some(off);
                }
            }
            if fallback_off.is_none() {
                if let Ok(fmt) = u16_at(cmap, off) {
                    if matches!(fmt, 0 | 4 | 6 | 12 | 13) {
                        fallback_off = Some(off);
                    }
                }
            }
        }
        let off = best_off.or(fallback_off).ok_or(ParseError::InvalidFormat)?;
        let sub = slice_at(cmap, off, 2)?;
        if !matches!(u16_at(sub, 0)?, 0 | 4 | 6 | 12 | 13) {
            return Err(ParseError::InvalidFormat);
        }
        slice_at(cmap, off, cmap.len().saturating_sub(off))
    }

    /// 单个 Unicode code point → 字形；缺失或任何解析错误都返回 0，
    /// 对应 `SkTypeface::unicharToGlyph` 的 `{0}` 初始化
    /// （`src/core/SkTypeface.cpp:371-375`）。
    pub fn unichar_to_glyph(&self, codepoint: u32) -> GlyphId {
        self.try_unichar_to_glyph(codepoint).unwrap_or(0)
    }

    fn try_unichar_to_glyph(&self, codepoint: u32) -> Result<GlyphId, ParseError> {
        let sub = self.cmap_subtable()?;
        cmap_lookup(sub, codepoint)
    }

    /// UTF-8 字节流 → 字形序列。截断/非法序列产生一个 0 字形并停止，
    /// 对应 `SkUTF::NextUTF8` 的失败语义（`src/core/SkUTF.cpp:118-152`）
    /// 与 V31 固定向量。
    pub fn text_to_glyphs(&self, bytes: &[u8]) -> Vec<GlyphId> {
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < bytes.len() {
            match decode_utf8_one(&bytes[i..]) {
                Some((cp, used)) => {
                    out.push(self.unichar_to_glyph(cp));
                    i += used;
                }
                None => {
                    // 非法引导字节：消耗一字节；截断的多字节尾部：一次消耗到末尾。
                    out.push(0);
                    if is_truncated_leader(bytes[i]) {
                        break;
                    }
                    i += 1;
                }
            }
        }
        out
    }

    // -----------------------------------------------------------------------
    // hmtx / hhea：前进宽度
    // -----------------------------------------------------------------------

    /// `hmtx` 中字形的前进宽度（字体单位）。
    pub fn advance(&self, gid: GlyphId) -> Result<i32, ParseError> {
        let hmtx = self
            .table(TableTag::HMTX)
            .ok_or(ParseError::MissingTable(TableTag::HMTX))?;
        let hhea = self
            .table(TableTag::HHEA)
            .ok_or(ParseError::MissingTable(TableTag::HHEA))?;
        let n = u16_at(hhea, 34)? as usize;
        if n == 0 {
            return Err(ParseError::OutOfRange);
        }
        let idx = if (gid as usize) < n {
            gid as usize
        } else {
            n - 1
        };
        Ok(u16_at(hmtx, 4usize.checked_mul(idx).ok_or(ParseError::OutOfRange)?)? as i32)
    }

    /// `hmtx` 中字形的 left side bearing（字体单位）。
    pub fn left_side_bearing(&self, gid: GlyphId) -> Result<i16, ParseError> {
        let hmtx = self
            .table(TableTag::HMTX)
            .ok_or(ParseError::MissingTable(TableTag::HMTX))?;
        let hhea = self
            .table(TableTag::HHEA)
            .ok_or(ParseError::MissingTable(TableTag::HHEA))?;
        let n = u16_at(hhea, 34)? as usize;
        if n == 0 {
            return Err(ParseError::OutOfRange);
        }
        if (gid as usize) < n {
            i16_at(hmtx, 4 * gid as usize + 2)
        } else {
            // 超出 nHMetrics 的字形只存 lsb，紧接最后一个 longHorMetric 之后。
            let lsb_base = 4usize.checked_mul(n).ok_or(ParseError::OutOfRange)?;
            i16_at(
                hmtx,
                lsb_base
                    .checked_add(2 * (gid as usize - n))
                    .ok_or(ParseError::OutOfRange)?,
            )
        }
    }

    /// 前进宽度缩放为像素：`advance * size / upem * scale_x`（P19）。
    pub fn advance_px(&self, gid: GlyphId, size: f32, scale_x: f32) -> Result<f32, ParseError> {
        let upem = self.units_per_em()? as f32;
        Ok(self.advance(gid)? as f32 * size / upem * scale_x)
    }

    // -----------------------------------------------------------------------
    // kern 与 GPOS PairPos
    // -----------------------------------------------------------------------

    /// `kern` 表中 (left,right) 的 x 方向调整（字体单位）；无表/无对时返回 0。
    pub fn kern(&self, left: GlyphId, right: GlyphId) -> i32 {
        self.try_kern(left, right).unwrap_or(0)
    }

    fn try_kern(&self, left: GlyphId, right: GlyphId) -> Result<i32, ParseError> {
        let kern = self
            .table(TableTag::KERN)
            .ok_or(ParseError::MissingTable(TableTag::KERN))?;
        let version = u16_at(kern, 0)?;
        let mut offsets: Vec<usize> = Vec::new();
        match version {
            0 => offsets.push(2),
            1 => {
                let n = u16_at(kern, 2)? as usize;
                for i in 0..n {
                    offsets.push(u32_at(
                        kern,
                        4usize.checked_add(4 * i).ok_or(ParseError::OutOfRange)?,
                    )? as usize);
                }
            }
            _ => return Err(ParseError::InvalidVersion),
        }
        for off in offsets {
            if let Ok(value) = kern_subtable_pair(kern, off, left, right) {
                return Ok(value);
            }
        }
        Err(ParseError::InvalidIndex)
    }

    /// GPOS PairPos 的 (left,right) 调整（字体单位）；无匹配返回 `None`。
    /// 覆盖 LookupType 2 的 format 1 与 format 2。
    pub fn gpos_pair_adjustment(&self, left: GlyphId, right: GlyphId) -> Option<PairAdjustment> {
        self.try_gpos_pair_adjustment(left, right).ok().flatten()
    }

    fn try_gpos_pair_adjustment(
        &self,
        left: GlyphId,
        right: GlyphId,
    ) -> Result<Option<PairAdjustment>, ParseError> {
        let gpos = match self.table(TableTag::GPOS) {
            Some(t) => t,
            None => return Ok(None),
        };
        for (lookup_type, sub) in open_type_lookups(gpos)? {
            if lookup_type != 2 {
                continue;
            }
            let fmt = match u16_at(sub, 0) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let found = match fmt {
                1 => gpos_pair_format1(sub, left, right)?,
                2 => gpos_pair_format2(sub, left, right)?,
                _ => None,
            };
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// 字距对增量：优先传统 `kern` 表，缺失时回退 GPOS PairPos 的 x advance。
    pub fn pair_delta(&self, left: GlyphId, right: GlyphId) -> i32 {
        match self.try_kern(left, right) {
            Ok(v) => v,
            Err(_) => self
                .gpos_pair_adjustment(left, right)
                .map(|p| p.x_advance)
                .unwrap_or(0),
        }
    }

    /// 字距对增量缩放为像素：`delta * size / upem`。
    pub fn kern_px(&self, left: GlyphId, right: GlyphId, size: f32) -> Result<f32, ParseError> {
        let upem = self.units_per_em()? as f32;
        Ok(self.pair_delta(left, right) as f32 * size / upem)
    }

    /// 按 P19 / V32 计算每个字形的笔位置（逻辑顺序，y 恒为 origin_y）。
    /// `src/core/SkFont.cpp:268-292` 的 `getPos` 语义：位置先写入，再累加 advance。
    /// 字距对 (gid, next) 折入**左侧字形的步进**（look-ahead），因此后一个字形
    /// 的位置已经包含 kerning；这正是固定向量 `[0.0, 5.2]` 的约定。
    pub fn pen_positions(
        &self,
        gids: &[GlyphId],
        size: f32,
        scale_x: f32,
        origin_x: f32,
        origin_y: f32,
    ) -> Result<Vec<GlyphPosition>, ParseError> {
        let upem = self.units_per_em()? as f32;
        let mut pen = origin_x;
        let mut out = Vec::with_capacity(gids.len());
        for (i, &gid) in gids.iter().enumerate() {
            out.push(GlyphPosition {
                glyph: gid,
                x: pen,
                y: origin_y,
            });
            let adv = self.advance(gid)? as f32 * size / upem * scale_x;
            // V32 固定向量：字距对 (gid, next) 折入**左侧字形的步进**，
            // 因此下一个字形的位置已经包含 kerning（HarfBuzz/SkParagraph 的约定）。
            let kern = if i + 1 < gids.len() {
                self.pair_delta(gid, gids[i + 1]) as f32 * size / upem
            } else {
                0.0
            };
            pen += adv + kern;
        }
        Ok(out)
    }

    /// 总宽度：`SkFont::measureText` 的 width 累加（不含 shaping 的位置偏移）。
    pub fn measure_width(
        &self,
        gids: &[GlyphId],
        size: f32,
        scale_x: f32,
    ) -> Result<f32, ParseError> {
        let positions = self.pen_positions(gids, size, scale_x, 0.0, 0.0)?;
        let last = gids
            .last()
            .map(|&gid| self.advance_px(gid, size, scale_x))
            .transpose()?
            .unwrap_or(0.0);
        Ok(positions.last().map(|p| p.x).unwrap_or(0.0) + last)
    }

    // -----------------------------------------------------------------------
    // glyf / loca：轮廓
    // -----------------------------------------------------------------------

    /// 取 `loca` 的全部偏移（字体单位），已校验单调性与文件范围。
    fn loca_offsets(&self) -> Result<Vec<u32>, ParseError> {
        let head = self
            .table(TableTag::HEAD)
            .ok_or(ParseError::MissingTable(TableTag::HEAD))?;
        let format = i16_at(head, 50)?;
        let num = self.num_glyphs()? as usize;
        let loca = self
            .table(TableTag::LOCA)
            .ok_or(ParseError::MissingTable(TableTag::LOCA))?;
        let mut offsets = Vec::with_capacity(num.saturating_add(1));
        for i in 0..=num {
            let off = match format {
                0 => {
                    let half = u16_at(loca, 2usize.checked_mul(i).ok_or(ParseError::OutOfRange)?)?;
                    (half as u32).checked_mul(2).ok_or(ParseError::OutOfRange)?
                }
                1 => u32_at(loca, 4usize.checked_mul(i).ok_or(ParseError::OutOfRange)?)?,
                _ => return Err(ParseError::InvalidFormat),
            };
            offsets.push(off);
        }
        // 末尾偏移是相对 glyf 表的；具体切片在 outline_impl 中按 glyf.len() 校验。
        if offsets.windows(2).any(|w| w[0] > w[1]) {
            return Err(ParseError::OutOfRange);
        }
        Ok(offsets)
    }

    /// 字形的轮廓（字体单位，y 向上）。简单字形返回整数点；组合字形按
    /// TrueType 变换规则展开，坐标可能为小数。
    pub fn glyph_outline(&self, gid: GlyphId) -> Result<Outline, ParseError> {
        self.outline_impl(gid, 0)
    }

    fn outline_impl(&self, gid: GlyphId, depth: u32) -> Result<Outline, ParseError> {
        if depth > 32 {
            return Err(ParseError::RecursionLimit);
        }
        let num = self.num_glyphs()? as usize;
        if gid as usize >= num {
            return Err(ParseError::InvalidIndex);
        }
        let offsets = self.loca_offsets()?;
        let start = offsets[gid as usize] as usize;
        let end = offsets[gid as usize + 1] as usize;
        if start == end {
            return Ok(Outline::default());
        }
        let glyf = self
            .table(TableTag::GLYF)
            .ok_or(ParseError::MissingTable(TableTag::GLYF))?;
        let data = slice_at(glyf, start, end.saturating_sub(start))?;
        let mut cursor = Cursor::new(data);
        let contours = cursor.i16()?;
        // bbox：xMin, yMin, xMax, yMax（字体单位）。
        let bbox = BBox {
            x_min: cursor.i16()? as f32,
            y_min: cursor.i16()? as f32,
            x_max: cursor.i16()? as f32,
            y_max: cursor.i16()? as f32,
        };
        if contours >= 0 {
            self.simple_outline(&mut cursor, contours as usize, bbox)
        } else {
            self.composite_outline(&mut cursor, bbox, depth)
        }
    }

    fn simple_outline(
        &self,
        cursor: &mut Cursor<'_>,
        num_contours: usize,
        bbox: BBox,
    ) -> Result<Outline, ParseError> {
        if num_contours == 0 {
            return Ok(Outline {
                bbox,
                ..Outline::default()
            });
        }
        let mut ends = Vec::with_capacity(num_contours);
        for _ in 0..num_contours {
            ends.push(cursor.u16()? as usize);
        }
        if ends.windows(2).any(|w| w[0] >= w[1]) {
            return Err(ParseError::OutOfRange);
        }
        let num_points = ends[num_contours - 1]
            .checked_add(1)
            .ok_or(ParseError::OutOfRange)?;
        let instruction_len = cursor.u16()? as usize;
        cursor.skip(instruction_len)?;

        let mut flags = Vec::with_capacity(num_points);
        while flags.len() < num_points {
            let flag = cursor.u8()?;
            let repeat = if flag & 0x08 != 0 {
                cursor.u8()? as usize + 1
            } else {
                1
            };
            for _ in 0..repeat {
                if flags.len() >= num_points {
                    break;
                }
                flags.push(flag);
            }
        }
        if flags.len() != num_points {
            return Err(ParseError::OutOfRange);
        }

        // X/Y 坐标均为相对增量；短向量 1 字节，否则 2 字节（有符号）。
        let mut xs = Vec::with_capacity(num_points);
        let mut x: i32 = 0;
        for &flag in &flags {
            let delta = if flag & 0x02 != 0 {
                let v = cursor.u8()? as i32;
                if flag & 0x10 != 0 {
                    v
                } else {
                    -v
                }
            } else if flag & 0x10 != 0 {
                0
            } else {
                cursor.i16()? as i32
            };
            x = x.checked_add(delta).ok_or(ParseError::OutOfRange)?;
            xs.push(x);
        }
        let mut ys = Vec::with_capacity(num_points);
        let mut y: i32 = 0;
        for &flag in &flags {
            let delta = if flag & 0x04 != 0 {
                let v = cursor.u8()? as i32;
                if flag & 0x20 != 0 {
                    v
                } else {
                    -v
                }
            } else if flag & 0x20 != 0 {
                0
            } else {
                cursor.i16()? as i32
            };
            y = y.checked_add(delta).ok_or(ParseError::OutOfRange)?;
            ys.push(y);
        }

        let mut contours_out = Vec::with_capacity(num_contours);
        let mut begin = 0usize;
        for &end in &ends {
            let end = end + 1;
            if end > num_points || begin > end {
                return Err(ParseError::OutOfRange);
            }
            let points = (begin..end)
                .map(|i| OutlinePoint {
                    x: xs[i] as f32,
                    y: ys[i] as f32,
                    on_curve: flags[i] & 0x01 != 0,
                })
                .collect();
            contours_out.push(Contour { points });
            begin = end;
        }
        Ok(Outline {
            bbox,
            contours: contours_out,
        })
    }

    fn composite_outline(
        &self,
        cursor: &mut Cursor<'_>,
        bbox: BBox,
        depth: u32,
    ) -> Result<Outline, ParseError> {
        let mut result = Outline {
            bbox,
            ..Outline::default()
        };
        loop {
            let flags = cursor.u16()?;
            let component_gid = cursor.u16()?;
            let arg1 = cursor.i16()?;
            let arg2 = cursor.i16()?;

            let (a, b, c, d) = if flags & 0x0008 != 0 {
                let s = f2dot14_at(cursor.data, cursor.pos)?;
                cursor.skip(2)?;
                (s, 0.0, 0.0, s)
            } else if flags & 0x0040 != 0 {
                let sx = f2dot14_at(cursor.data, cursor.pos)?;
                let sy = f2dot14_at(cursor.data, cursor.pos + 2)?;
                cursor.skip(4)?;
                (sx, 0.0, 0.0, sy)
            } else if flags & 0x0080 != 0 {
                let sx = f2dot14_at(cursor.data, cursor.pos)?;
                let s01 = f2dot14_at(cursor.data, cursor.pos + 2)?;
                let s10 = f2dot14_at(cursor.data, cursor.pos + 4)?;
                let sy = f2dot14_at(cursor.data, cursor.pos + 6)?;
                cursor.skip(8)?;
                (sx, s01, s10, sy)
            } else {
                (1.0, 0.0, 0.0, 1.0)
            };

            let child = self.outline_impl(component_gid, depth + 1)?;
            let mut dx = arg1 as f32;
            let mut dy = arg2 as f32;
            if flags & 0x0002 == 0 {
                // 参数是两个点号：把子字形对应点对齐到已累积的父字形点。
                let parent_points: Vec<OutlinePoint> = result
                    .contours
                    .iter()
                    .flat_map(|c| c.points.iter().copied())
                    .collect();
                let child_points: Vec<OutlinePoint> = child
                    .contours
                    .iter()
                    .flat_map(|c| c.points.iter().copied())
                    .collect();
                let p_idx = arg1 as usize;
                let c_idx = arg2 as usize;
                let parent = parent_points.get(p_idx).ok_or(ParseError::InvalidIndex)?;
                let original = child_points.get(c_idx).ok_or(ParseError::InvalidIndex)?;
                let transformed = transform_point(original.x, original.y, a, b, c, d, 0.0, 0.0);
                dx = parent.x - transformed.0;
                dy = parent.y - transformed.1;
            }
            if flags & 0x0800 != 0 {
                // SCALED_COMPONENT_OFFSET：偏移量也经过变换矩阵。
                let (sx, sy) = transform_point(dx, dy, a, b, c, d, 0.0, 0.0);
                dx = sx;
                dy = sy;
            }
            if flags & 0x0004 != 0 {
                // ROUND_XY_TO_GRID：偏移取整（Skia 的 round 同为 half-away）。
                dx = dx.round();
                dy = dy.round();
            }
            for contour in &child.contours {
                let points = contour
                    .points
                    .iter()
                    .map(|p| {
                        let (x, y) = transform_point(p.x, p.y, a, b, c, d, dx, dy);
                        OutlinePoint {
                            x,
                            y,
                            on_curve: p.on_curve,
                        }
                    })
                    .collect();
                result.contours.push(Contour { points });
            }
            if flags & 0x0020 == 0 {
                break;
            }
        }
        Ok(result)
    }

    // -----------------------------------------------------------------------
    // GSUB / 度量
    // -----------------------------------------------------------------------

    /// GSUB LigatureSubst（LookupType 4, format 1）的全部连字。
    pub fn gsub_ligatures(&self) -> Result<Vec<Ligature>, ParseError> {
        let mut out = Vec::new();
        let gsub = match self.table(TableTag::GSUB) {
            Some(t) => t,
            None => return Ok(out),
        };
        for (lookup_type, sub) in open_type_lookups(gsub)? {
            if lookup_type != 4 {
                continue;
            }
            let fmt = match u16_at(sub, 0) {
                Ok(f) => f,
                Err(_) => continue,
            };
            if fmt != 1 {
                continue;
            }
            let coverage_off = u16_at(sub, 2)? as usize;
            let set_count = u16_at(sub, 4)? as usize;
            let coverage = tail_at(sub, coverage_off)?;
            for set_index in 0..set_count {
                let set_off = u16_at(
                    sub,
                    6usize
                        .checked_add(2 * set_index)
                        .ok_or(ParseError::OutOfRange)?,
                )? as usize;
                let set = match tail_at(sub, set_off) {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let lig_count = u16_at(set, 0)? as usize;
                for li in 0..lig_count {
                    let lig_off = match u16_at(set, 2 + 2 * li) {
                        Ok(v) => v as usize,
                        Err(_) => continue,
                    };
                    let lig = match tail_at(set, lig_off) {
                        Ok(s) => s,
                        Err(_) => continue,
                    };
                    let lig_glyph = u16_at(lig, 0)?;
                    let comp_count = u16_at(lig, 2)? as usize;
                    if comp_count < 2 {
                        continue;
                    }
                    let first = coverage_glyph_at(coverage, set_index)?;
                    let mut components = vec![first];
                    for ci in 0..comp_count - 1 {
                        components.push(u16_at(lig, 4 + 2 * ci)?);
                    }
                    out.push(Ligature {
                        components,
                        ligature: lig_glyph,
                    });
                }
            }
        }
        Ok(out)
    }

    /// GSUB SingleSubst（LookupType 1）的全部单字形替换。
    pub fn gsub_single_substitutions(&self) -> Result<Vec<SingleSubstitution>, ParseError> {
        let mut out = Vec::new();
        let gsub = match self.table(TableTag::GSUB) {
            Some(t) => t,
            None => return Ok(out),
        };
        for (lookup_type, sub) in open_type_lookups(gsub)? {
            if lookup_type != 1 {
                continue;
            }
            let fmt = match u16_at(sub, 0) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let coverage_off = u16_at(sub, 2)? as usize;
            let coverage = match tail_at(sub, coverage_off) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let glyphs = coverage_glyphs(coverage)?;
            match fmt {
                1 => {
                    let delta = i16_at(sub, 4)?;
                    for glyph in glyphs {
                        out.push(SingleSubstitution {
                            glyph,
                            substitute: glyph.wrapping_add(delta as u16),
                        });
                    }
                }
                2 => {
                    let count = u16_at(sub, 4)? as usize;
                    for (i, glyph) in glyphs.iter().enumerate().take(count) {
                        out.push(SingleSubstitution {
                            glyph: *glyph,
                            substitute: u16_at(sub, 6 + 2 * i)?,
                        });
                    }
                }
                _ => continue,
            }
        }
        Ok(out)
    }

    /// 贪婪应用连字：从左到右取最长匹配（Wave 2 shaper 的基础步骤）。
    pub fn apply_ligatures(&self, gids: &[GlyphId]) -> Vec<GlyphId> {
        let ligatures = self.gsub_ligatures().unwrap_or_default();
        let mut out = Vec::with_capacity(gids.len());
        let mut i = 0usize;
        while i < gids.len() {
            let mut best: Option<(usize, GlyphId)> = None;
            for lig in &ligatures {
                let len = lig.components.len();
                if len >= 2
                    && i + len <= gids.len()
                    && gids[i..i + len] == lig.components[..]
                    && best.is_none_or(|(bl, _)| len > bl)
                {
                    best = Some((len, lig.ligature));
                }
            }
            match best {
                Some((len, lig)) => {
                    out.push(lig);
                    i += len;
                }
                None => {
                    out.push(gids[i]);
                    i += 1;
                }
            }
        }
        out
    }

    /// 字体度量，单位 px（我们的 y 向上约定：ascent 为正、descent 为负）。
    /// Skia 的 y 向下值可用 `FontMetrics::skia_ascent` / `skia_descent` 取得。
    pub fn metrics(&self, size: f32) -> Result<FontMetrics, ParseError> {
        let upem = self.units_per_em()? as f32;
        let scale = size / upem;

        let hhea = self
            .table(TableTag::HHEA)
            .ok_or(ParseError::MissingTable(TableTag::HHEA))?;
        let ascender = i16_at(hhea, 4)? as f32;
        let descender = i16_at(hhea, 6)? as f32;
        let line_gap = i16_at(hhea, 8)? as f32;

        let mut x_height = 0.0f32;
        let mut cap_height = 0.0f32;
        let mut strikeout_thickness = 0.0f32;
        let mut strikeout_position = 0.0f32;
        if let Some(os2) = self.table(TableTag::OS2) {
            let version = u16_at(os2, 0)?;
            if version >= 2 && os2.len() >= 90 {
                x_height = i16_at(os2, 86)? as f32;
                cap_height = i16_at(os2, 88)? as f32;
            }
            if os2.len() >= 30 {
                strikeout_thickness = i16_at(os2, 26)? as f32;
                strikeout_position = i16_at(os2, 28)? as f32;
            }
        }

        let mut underline_position = 0.0f32;
        let mut underline_thickness = 0.0f32;
        if let Some(post) = self.table(TableTag::POST) {
            if post.len() >= 16 {
                // post 的 underlinePosition/Thickness 是 Fixed 16.16 字体单位。
                underline_position = i32_at(post, 8)? as f32 / 65536.0;
                underline_thickness = i32_at(post, 12)? as f32 / 65536.0;
            }
        }

        Ok(FontMetrics {
            ascent: ascender * scale,
            descent: descender * scale,
            leading: line_gap * scale,
            x_height: x_height * scale,
            cap_height: cap_height * scale,
            underline_thickness: underline_thickness * scale,
            underline_position: underline_position * scale,
            strikeout_thickness: strikeout_thickness * scale,
            strikeout_position: strikeout_position * scale,
        })
    }
}

// ---------------------------------------------------------------------------
// 公开数据类型
// ---------------------------------------------------------------------------

/// 字形笔位置（P19：`SkFont::getPos` 的一个元素）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphPosition {
    /// 字形编号。
    pub glyph: GlyphId,
    /// x 坐标（px）。
    pub x: f32,
    /// y 坐标（px）。
    pub y: f32,
}

/// 轮廓的包围盒（字体单位，y 向上）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BBox {
    /// 最小 x。
    pub x_min: f32,
    /// 最小 y。
    pub y_min: f32,
    /// 最大 x。
    pub x_max: f32,
    /// 最大 y。
    pub y_max: f32,
}

/// 轮廓点；`on_curve == false` 表示二次贝塞尔的控制点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutlinePoint {
    /// x 坐标（字体单位）。
    pub x: f32,
    /// y 坐标（字体单位）。
    pub y: f32,
    /// 是否在曲线上。
    pub on_curve: bool,
}

/// 一条轮廓（点序列，首末点不一定重合）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Contour {
    /// 点序列。
    pub points: Vec<OutlinePoint>,
}

/// 字形轮廓（字体单位）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outline {
    /// 字形包围盒。
    pub bbox: BBox,
    /// 轮廓列表。
    pub contours: Vec<Contour>,
}

impl Outline {
    /// 所有轮廓的点总数（Wave 2 扁平化/光栅化的计数输入）。
    pub fn point_count(&self) -> usize {
        self.contours.iter().map(|c| c.points.len()).sum()
    }

    /// 轮廓为空（`glyf` 的空字形或 `.notdef` 之外的空白字形）。
    pub fn is_empty(&self) -> bool {
        self.contours.is_empty()
    }
}

/// GPOS PairPos / `kern` 的调整量（字体单位）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PairAdjustment {
    /// 左侧字形 x 偏移（XPlacement）。
    pub x_offset: i32,
    /// 左侧字形 y 偏移（YPlacement）。
    pub y_offset: i32,
    /// x 前进宽度调整（XAdvance）。
    pub x_advance: i32,
    /// y 前进宽度调整（YAdvance）。
    pub y_advance: i32,
}

/// GSUB 连字替换（字形编号序列）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ligature {
    /// 组件字形序列（含首字形）。
    pub components: Vec<GlyphId>,
    /// 连字结果字形。
    pub ligature: GlyphId,
}

/// GSUB 单字形替换。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SingleSubstitution {
    /// 源字形。
    pub glyph: GlyphId,
    /// 目标字形。
    pub substitute: GlyphId,
}

/// 字体度量（px，我们的 y 向上约定）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontMetrics {
    /// 基线上方距离（正数）。
    pub ascent: f32,
    /// 基线下方距离（负数）。
    pub descent: f32,
    /// 行间距。
    pub leading: f32,
    /// x-height（正数）。
    pub x_height: f32,
    /// cap-height（正数）。
    pub cap_height: f32,
    /// 下划线厚度。
    pub underline_thickness: f32,
    /// 下划线位置（基线下方为负）。
    pub underline_position: f32,
    /// 删除线厚度。
    pub strikeout_thickness: f32,
    /// 删除线位置（基线上方为正）。
    pub strikeout_position: f32,
}

impl FontMetrics {
    /// Skia 的 `fAscent`（y 向下，负数）。
    pub fn skia_ascent(&self) -> f32 {
        -self.ascent
    }

    /// Skia 的 `fDescent`（y 向下，正数）。
    pub fn skia_descent(&self) -> f32 {
        -self.descent
    }

    /// `SkFont::getMetrics` 的返回值：`fDescent - fAscent + fLeading`。
    pub fn line_height(&self) -> f32 {
        self.ascent - self.descent + self.leading
    }
}

// ---------------------------------------------------------------------------
// 内部工具
// ---------------------------------------------------------------------------

/// 按 `SkUTF::NextUTF8` 的结构解码一个码点；非法返回 `None`。
fn decode_utf8_one(bytes: &[u8]) -> Option<(u32, usize)> {
    let b0 = *bytes.first()?;
    if b0 < 0x80 {
        return Some((b0 as u32, 1));
    }
    let (need, min_cp, mut cp) = if (0xC2..=0xDF).contains(&b0) {
        (1usize, 0x80u32, (b0 & 0x1F) as u32)
    } else if (0xE0..=0xEF).contains(&b0) {
        (2usize, 0x800u32, (b0 & 0x0F) as u32)
    } else if (0xF0..=0xF4).contains(&b0) {
        (3usize, 0x1_0000u32, (b0 & 0x07) as u32)
    } else {
        return None;
    };
    if bytes.len() <= need {
        return None;
    }
    for &b in &bytes[1..=need] {
        if b & 0xC0 != 0x80 {
            return None;
        }
        cp = (cp << 6) | (b & 0x3F) as u32;
    }
    if cp < min_cp || cp > 0x10_FFFF || (0xD800..=0xDFFF).contains(&cp) {
        return None;
    }
    Some((cp, need + 1))
}

/// 引导字节是否表示“后面还有字节但数据被截断”。
fn is_truncated_leader(byte: u8) -> bool {
    matches!(byte, 0xC2..=0xF4)
}

fn cmap_lookup(sub: &[u8], cp: u32) -> Result<GlyphId, ParseError> {
    match u16_at(sub, 0)? {
        4 => {
            if cp > 0xFFFF {
                return Ok(0);
            }
            let seg_count = u16_at(sub, 6)? as usize / 2;
            if seg_count == 0 {
                return Err(ParseError::OutOfRange);
            }
            // OpenType cmap format 4 字段布局（14 字节头之后）：
            // endCode@14, reservedPad@14+2*seg, startCode@16+2*seg,
            // idDelta@16+4*seg, idRangeOffset@16+6*seg, glyphIdArray@16+8*seg。
            // reservedPad 必须计入；漏掉它会把 idDelta/idRangeOffset 整体前移 2*seg 字节。
            let end_base = 14usize;
            let start_base = 16usize
                .checked_add(2 * seg_count)
                .ok_or(ParseError::OutOfRange)?;
            let delta_base = 16usize
                .checked_add(4 * seg_count)
                .ok_or(ParseError::OutOfRange)?;
            let range_base = 16usize
                .checked_add(6 * seg_count)
                .ok_or(ParseError::OutOfRange)?;
            // 二分查找第一个 endCode >= cp；与 HarfBuzz/Skia 的子表查找一致。
            let mut lo = 0usize;
            let mut hi = seg_count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let end = u16_at(sub, end_base + 2 * mid)? as u32;
                if end < cp {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo >= seg_count {
                return Ok(0);
            }
            let start = u16_at(sub, start_base + 2 * lo)? as u32;
            if cp < start {
                return Ok(0);
            }
            let delta = i16_at(sub, delta_base + 2 * lo)? as u16;
            let range_offset = u16_at(sub, range_base + 2 * lo)? as usize;
            if range_offset == 0 {
                return Ok((cp as u16).wrapping_add(delta));
            }
            let addr = range_base
                .checked_add(2 * lo)
                .and_then(|v| v.checked_add(range_offset))
                .and_then(|v| v.checked_add(2 * (cp as usize - start as usize)))
                .ok_or(ParseError::OutOfRange)?;
            let glyph = u16_at(sub, addr)?;
            if glyph == 0 {
                Ok(0)
            } else {
                Ok(glyph.wrapping_add(delta))
            }
        }
        12 => {
            let groups = u32_at(sub, 12)? as usize;
            let mut lo = 0usize;
            let mut hi = groups;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let p = 16usize
                    .checked_add(12 * mid)
                    .ok_or(ParseError::OutOfRange)?;
                if u32_at(sub, p + 4)? < cp {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo >= groups {
                return Ok(0);
            }
            let p = 16 + 12 * lo;
            let start = u32_at(sub, p)?;
            let end = u32_at(sub, p + 4)?;
            if cp < start || cp > end {
                return Ok(0);
            }
            let gid = u32_at(sub, p + 8)?
                .checked_add(cp - start)
                .ok_or(ParseError::OutOfRange)?;
            if gid > 0xFFFF {
                Ok(0)
            } else {
                Ok(gid as u16)
            }
        }
        13 => {
            let groups = u32_at(sub, 12)? as usize;
            for i in 0..groups {
                let p = 16usize.checked_add(12 * i).ok_or(ParseError::OutOfRange)?;
                let start = u32_at(sub, p)?;
                let end = u32_at(sub, p + 4)?;
                if cp >= start && cp <= end {
                    let gid = u32_at(sub, p + 8)?;
                    return Ok(if gid > 0xFFFF { 0 } else { gid as u16 });
                }
            }
            Ok(0)
        }
        0 => {
            if cp < 256 {
                Ok(u8_at(sub, 6 + cp as usize)? as GlyphId)
            } else {
                Ok(0)
            }
        }
        6 => {
            let first = u16_at(sub, 6)?;
            let count = u16_at(sub, 8)? as usize;
            if cp < first as u32 {
                return Ok(0);
            }
            let index = cp as usize - first as usize;
            if index >= count {
                return Ok(0);
            }
            u16_at(sub, 10 + 2 * index)
        }
        _ => Err(ParseError::InvalidFormat),
    }
}

/// kern format 0 子表查找。配对按 (left,right) 排序；二分定位后取第一处精确匹配，
/// 重复项以表中先出现者为准（确定性 tie-breaking）。
fn kern_subtable_pair(
    data: &[u8],
    off: usize,
    left: GlyphId,
    right: GlyphId,
) -> Result<i32, ParseError> {
    let format = u16_at(data, off)?;
    if format != 0 {
        return Err(ParseError::InvalidFormat);
    }
    let pairs = u16_at(data, off + 6)? as usize;
    let base = off.checked_add(14).ok_or(ParseError::OutOfRange)?;
    let key = ((left as u32) << 16) | right as u32;
    let key_at = |i: usize| -> Result<u32, ParseError> {
        let p = base.checked_add(6 * i).ok_or(ParseError::OutOfRange)?;
        Ok(((u16_at(data, p)? as u32) << 16) | u16_at(data, p + 2)? as u32)
    };
    let mut lo = 0usize;
    let mut hi = pairs;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if key_at(mid)? < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo < pairs && key_at(lo)? == key {
        return i16_at(data, base + 6 * lo + 4).map(i32::from);
    }
    // 非排序 / hostile 表：线性回退，仍取第一处精确匹配。
    for i in 0..pairs {
        if key_at(i)? == key {
            return i16_at(data, base + 6 * i + 4).map(i32::from);
        }
    }
    Err(ParseError::InvalidIndex)
}

/// 遍历 GSUB/GPOS 公共头部的 LookupList，产出 (lookupType, subtableBytes)。
fn open_type_lookups(data: &[u8]) -> Result<Vec<(u16, &[u8])>, ParseError> {
    let list_off = u16_at(data, 8)? as usize;
    let count = u16_at(data, list_off)? as usize;
    let mut out = Vec::new();
    for i in 0..count {
        // LookupList 的 lookupOffsets 相对 LookupList 表起点，不是 GSUB/GPOS 头。
        let relative = u16_at(
            data,
            list_off
                .checked_add(2 + 2 * i)
                .ok_or(ParseError::OutOfRange)?,
        )? as usize;
        let lookup_off = list_off
            .checked_add(relative)
            .ok_or(ParseError::OutOfRange)?;
        let lookup_type = u16_at(data, lookup_off)?;
        let sub_count = u16_at(
            data,
            lookup_off.checked_add(4).ok_or(ParseError::OutOfRange)?,
        )? as usize;
        let sub_base = lookup_off + 6;
        for j in 0..sub_count {
            let rel = u16_at(
                data,
                sub_base.checked_add(2 * j).ok_or(ParseError::OutOfRange)?,
            )? as usize;
            let abs = lookup_off.checked_add(rel).ok_or(ParseError::OutOfRange)?;
            // 子表余下全部字节；后续字段读取仍各自做边界检查。
            match tail_at(data, abs) {
                Ok(sub) => out.push((lookup_type, sub)),
                Err(_) => continue,
            }
        }
    }
    Ok(out)
}

/// Coverage 表中 glyph 的索引；不在表中返回 `Ok(None)`。
fn coverage_index(coverage: &[u8], glyph: GlyphId) -> Result<Option<u16>, ParseError> {
    match u16_at(coverage, 0)? {
        1 => {
            let count = u16_at(coverage, 2)? as usize;
            for i in 0..count {
                if u16_at(coverage, 4 + 2 * i)? == glyph {
                    return Ok(Some(i as u16));
                }
            }
            Ok(None)
        }
        2 => {
            let count = u16_at(coverage, 2)? as usize;
            for i in 0..count {
                let p = 4 + 6 * i;
                let start = u16_at(coverage, p)?;
                let end = u16_at(coverage, p + 2)?;
                if glyph >= start && glyph <= end {
                    let base = u16_at(coverage, p + 4)?;
                    return Ok(Some(base + (glyph - start)));
                }
            }
            Ok(None)
        }
        _ => Err(ParseError::InvalidFormat),
    }
}

/// Coverage 表中第 `index` 个字形。
fn coverage_glyph_at(coverage: &[u8], index: usize) -> Result<GlyphId, ParseError> {
    match u16_at(coverage, 0)? {
        1 => u16_at(coverage, 4 + 2 * index),
        2 => {
            let count = u16_at(coverage, 2)? as usize;
            let mut acc = 0usize;
            for i in 0..count {
                let p = 4 + 6 * i;
                let start = u16_at(coverage, p)? as usize;
                let end = u16_at(coverage, p + 2)? as usize;
                let span = end.saturating_sub(start) + 1;
                if index < acc + span {
                    return Ok((start + index - acc) as GlyphId);
                }
                acc += span;
            }
            Err(ParseError::InvalidIndex)
        }
        _ => Err(ParseError::InvalidFormat),
    }
}

/// Coverage 表中全部字形（小表枚举，供 SingleSubst 展开）。
fn coverage_glyphs(coverage: &[u8]) -> Result<Vec<GlyphId>, ParseError> {
    match u16_at(coverage, 0)? {
        1 => {
            let count = u16_at(coverage, 2)? as usize;
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                out.push(u16_at(coverage, 4 + 2 * i)?);
            }
            Ok(out)
        }
        2 => {
            let count = u16_at(coverage, 2)? as usize;
            let mut out = Vec::new();
            for i in 0..count {
                let p = 4 + 6 * i;
                let start = u16_at(coverage, p)?;
                let end = u16_at(coverage, p + 2)?;
                if end < start || end as usize - start as usize > 65535 {
                    return Err(ParseError::OutOfRange);
                }
                for g in start..=end {
                    out.push(g);
                }
            }
            Ok(out)
        }
        _ => Err(ParseError::InvalidFormat),
    }
}

/// ClassDef 表：字形 → class（默认 0）。
fn class_def(data: &[u8], glyph: GlyphId) -> Result<u16, ParseError> {
    match u16_at(data, 0)? {
        1 => {
            let start = u16_at(data, 2)?;
            let count = u16_at(data, 4)? as usize;
            if glyph < start {
                return Ok(0);
            }
            let index = glyph as usize - start as usize;
            if index >= count {
                return Ok(0);
            }
            u16_at(data, 6 + 2 * index)
        }
        2 => {
            let count = u16_at(data, 2)? as usize;
            for i in 0..count {
                let p = 4 + 6 * i;
                let start = u16_at(data, p)?;
                let end = u16_at(data, p + 2)?;
                if glyph >= start && glyph <= end {
                    return u16_at(data, p + 4);
                }
            }
            Ok(0)
        }
        _ => Err(ParseError::InvalidFormat),
    }
}

/// ValueRecord 的字节宽度（每个已置位字段 2 字节）。
fn value_record_size(format: u16) -> usize {
    format.count_ones() as usize * 2
}

/// 读取一个 ValueRecord；只保留可移植的 placement / advance 字段。
fn read_value_record(
    data: &[u8],
    mut pos: usize,
    format: u16,
) -> Result<PairAdjustment, ParseError> {
    let mut out = PairAdjustment::default();
    let field = |pos: &mut usize| -> Result<i16, ParseError> {
        let v = i16_at(data, *pos)?;
        *pos += 2;
        Ok(v)
    };
    if format & 0x0001 != 0 {
        out.x_offset = field(&mut pos)? as i32;
    }
    if format & 0x0002 != 0 {
        out.y_offset = field(&mut pos)? as i32;
    }
    if format & 0x0004 != 0 {
        out.x_advance = field(&mut pos)? as i32;
    }
    if format & 0x0008 != 0 {
        out.y_advance = field(&mut pos)? as i32;
    }
    Ok(out)
}

/// 优先使用 value1；全零时回退 value2（PairPos 的常见约定）。
fn merge_pair_value(v1: PairAdjustment, v2: PairAdjustment) -> PairAdjustment {
    if v1 == PairAdjustment::default() {
        v2
    } else {
        v1
    }
}

fn gpos_pair_format1(
    sub: &[u8],
    left: GlyphId,
    right: GlyphId,
) -> Result<Option<PairAdjustment>, ParseError> {
    let coverage_off = u16_at(sub, 2)? as usize;
    let vf1 = u16_at(sub, 4)?;
    let vf2 = u16_at(sub, 6)?;
    let set_count = u16_at(sub, 8)? as usize;
    let coverage = tail_at(sub, coverage_off)?;
    let index = match coverage_index(coverage, left)? {
        Some(i) => i as usize,
        None => return Ok(None),
    };
    if index >= set_count {
        return Ok(None);
    }
    let set_off = u16_at(sub, 10 + 2 * index)? as usize;
    let set = tail_at(sub, set_off)?;
    let count = u16_at(set, 0)? as usize;
    let size1 = value_record_size(vf1);
    let size2 = value_record_size(vf2);
    let record_size = 2usize
        .checked_add(size1)
        .and_then(|v| v.checked_add(size2))
        .ok_or(ParseError::OutOfRange)?;
    for i in 0..count {
        let base = 2usize
            .checked_add(i * record_size)
            .ok_or(ParseError::OutOfRange)?;
        if u16_at(set, base)? == right {
            let v1 = read_value_record(set, base + 2, vf1)?;
            let v2 = read_value_record(set, base + 2 + size1, vf2)?;
            return Ok(Some(merge_pair_value(v1, v2)));
        }
    }
    Ok(None)
}

fn gpos_pair_format2(
    sub: &[u8],
    left: GlyphId,
    right: GlyphId,
) -> Result<Option<PairAdjustment>, ParseError> {
    let coverage_off = u16_at(sub, 2)? as usize;
    let vf1 = u16_at(sub, 4)?;
    let vf2 = u16_at(sub, 6)?;
    let class1_off = u16_at(sub, 8)? as usize;
    let class2_off = u16_at(sub, 10)? as usize;
    let class1_count = u16_at(sub, 12)? as usize;
    let class2_count = u16_at(sub, 14)? as usize;
    if class1_count == 0 || class2_count == 0 {
        return Ok(None);
    }
    let coverage = tail_at(sub, coverage_off)?;
    if coverage_index(coverage, left)?.is_none() {
        return Ok(None);
    }
    let cd1 = tail_at(sub, class1_off)?;
    let cd2 = tail_at(sub, class2_off)?;
    let c1 = class_def(cd1, left)? as usize;
    let c2 = class_def(cd2, right)? as usize;
    if c1 >= class1_count || c2 >= class2_count {
        return Ok(None);
    }
    let record_size = value_record_size(vf1)
        .checked_add(value_record_size(vf2))
        .ok_or(ParseError::OutOfRange)?;
    let index = c1
        .checked_mul(class2_count)
        .and_then(|v| v.checked_add(c2))
        .ok_or(ParseError::OutOfRange)?;
    let pos = 16usize
        .checked_add(
            index
                .checked_mul(record_size)
                .ok_or(ParseError::OutOfRange)?,
        )
        .ok_or(ParseError::OutOfRange)?;
    let v1 = read_value_record(sub, pos, vf1)?;
    let v2 = read_value_record(sub, pos + value_record_size(vf1), vf2)?;
    Ok(Some(merge_pair_value(v1, v2)))
}

/// 组合字形变换：`(x,y) -> (a*x + b*y + dx, c*x + d*y + dy)`。
/// 四个矩阵分量加两个平移是 TrueType 组件记录的固有字段，保持直译。
#[allow(clippy::too_many_arguments)]
fn transform_point(x: f32, y: f32, a: f32, b: f32, c: f32, d: f32, dx: f32, dy: f32) -> (f32, f32) {
    (a * x + b * y + dx, c * x + d * y + dy)
}

// ===========================================================================
// 测试：固定向量 V29–V33 / V38 + 畸形表健壮性
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 合成 SFNT 构建器（§3.0 固定字体，所有期望值仅由这些字节推出） ----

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

    #[derive(Clone)]
    struct TestTable {
        tag: TableTag,
        data: Vec<u8>,
    }

    fn sfnt(tables: &[TestTable]) -> Vec<u8> {
        let mut sorted = tables.to_vec();
        sorted.sort_by_key(|t| t.tag);
        let n = sorted.len();
        let mut out = vec![0u8; 12 + 16 * n];
        put_u32(&mut out, 0, 0x0001_0000);
        put_u16(&mut out, 4, n as u16);
        let mut offset = 12 + 16 * n;
        for (i, t) in sorted.iter().enumerate() {
            let rec = 12 + 16 * i;
            put_u32(&mut out, rec, t.tag.as_u32());
            put_u32(&mut out, rec + 8, offset as u32);
            put_u32(&mut out, rec + 12, t.data.len() as u32);
            out.extend_from_slice(&t.data);
            offset += t.data.len();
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
        put_u32(&mut t, 12, 0x5F0F_3CF5);
        put_u16(&mut t, 18, 1000);
        put_i16(&mut t, 50, 0); // short loca
        t
    }

    fn maxp(num_glyphs: u16) -> Vec<u8> {
        let mut t = vec![0u8; 6];
        put_u32(&mut t, 0, 0x0001_0000);
        put_u16(&mut t, 4, num_glyphs);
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

    /// 每个码点单独一段，idDelta 按 16 位回绕，避免 U+FB01 溢出 i16。
    fn cmap4(mapping: &[(u32, u16)]) -> Vec<u8> {
        let mut pairs: Vec<(u32, u16)> = mapping.to_vec();
        pairs.sort_by_key(|p| p.0);
        let seg = pairs.len() + 1;
        let mut t = Vec::new();
        push_u16(&mut t, 4);
        let length_pos = t.len();
        push_u16(&mut t, 0); // length placeholder
        push_u16(&mut t, 0); // language
        push_u16(&mut t, (seg * 2) as u16);
        push_u16(&mut t, 0); // searchRange
        push_u16(&mut t, 0); // entrySelector
        push_u16(&mut t, 0); // rangeShift
        for &(cp, _) in &pairs {
            push_u16(&mut t, cp as u16);
        }
        push_u16(&mut t, 0xFFFF); // sentinel endCode
        push_u16(&mut t, 0); // reservedPad
        for &(cp, _) in &pairs {
            push_u16(&mut t, cp as u16);
        }
        push_u16(&mut t, 0xFFFF); // sentinel startCode
                                  // idDelta 占位，随后按 (gid - codepoint) 的 16 位回绕值逐个重写。
        for _ in 0..seg {
            push_u16(&mut t, 0);
        }
        let delta_start = 16 + 4 * seg;
        for (i, &(cp, gid)) in pairs.iter().enumerate() {
            put_u16(&mut t, delta_start + 2 * i, gid.wrapping_sub(cp as u16));
        }
        push_u16(&mut t, 1); // sentinel idDelta: 0xFFFF + 1 -> 0
        for _ in 0..seg {
            push_u16(&mut t, 0); // idRangeOffset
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

    fn cmap(mapping: &[(u32, u16)]) -> Vec<u8> {
        let f4 = cmap4(mapping);
        let f12 = cmap12(mapping);
        let mut t = vec![0u8; 4 + 8 * 2];
        put_u16(&mut t, 0, 0);
        put_u16(&mut t, 2, 2);
        // 记录 1: (3,1) -> format 4；记录 2: (3,10) -> format 12。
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

    fn synthetic_mapping() -> Vec<(u32, u16)> {
        vec![
            (0x41, 1),    // A
            (0x56, 2),    // V
            (0xFB01, 3),  // ﬁ
            (0x66, 4),    // f
            (0x69, 5),    // i
            (0x61, 6),    // a
            (0x62, 7),    // b
            (0x63, 8),    // c
            (0x20, 9),    // space
            (0x05E9, 10), // ש
            (0x05DC, 11), // ל
            (0x05D5, 12), // ו
            (0x05DD, 13), // ם
        ]
    }

    /// gid1 的 4 点矩形轮廓；其余字形为空。
    fn glyf_loca() -> (Vec<u8>, Vec<u8>) {
        let mut glyph = Vec::new();
        push_u16(&mut glyph, 1); // one contour
        push_i16(&mut glyph, 0);
        push_i16(&mut glyph, 0);
        push_i16(&mut glyph, 100);
        push_i16(&mut glyph, 100);
        push_u16(&mut glyph, 3); // endPt
        push_u16(&mut glyph, 0); // instructions
        glyph.extend_from_slice(&[0x31, 0x33, 0x35, 0x23]);
        glyph.extend_from_slice(&[100, 100, 100, 100]);
        let glyf = glyph.clone();
        let mut loca = Vec::new();
        push_u16(&mut loca, 0); // glyph 0 empty
        push_u16(&mut loca, 0); // glyph 1 starts at 0
        push_u16(&mut loca, (glyph.len() / 2) as u16);
        for _ in 2..14 {
            push_u16(&mut loca, (glyph.len() / 2) as u16);
        }
        (loca, glyf)
    }

    fn kern() -> Vec<u8> {
        let mut sub = Vec::new();
        push_u16(&mut sub, 0); // format 0
        push_u16(&mut sub, 18); // length
        push_u16(&mut sub, 1); // coverage: horizontal
        push_u16(&mut sub, 1); // nPairs
        push_u16(&mut sub, 6);
        push_u16(&mut sub, 0);
        push_u16(&mut sub, 6);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 2);
        push_i16(&mut sub, -80);
        let mut t = Vec::new();
        push_u16(&mut t, 0x0001);
        push_u16(&mut t, 1);
        push_u32(&mut t, 8); // subtableOffsets[0]，相对 kern 表起点
        t.extend_from_slice(&sub);
        t
    }

    /// GSUB：LigatureSubst (4,5) -> 3。
    fn gsub() -> Vec<u8> {
        // 布局：header(10) lookupList(10) lookup(8) ligSubst(?) coverage ligSet lig
        let mut lig = Vec::new();
        push_u16(&mut lig, 3); // ligGlyph
        push_u16(&mut lig, 2); // compCount
        push_u16(&mut lig, 5); // extra component
        let mut ligset = Vec::new();
        push_u16(&mut ligset, 1);
        push_u16(&mut ligset, 4); // ligatureOffset：紧跟 count + offset 两个 u16
        ligset.extend_from_slice(&lig);
        let mut coverage = Vec::new();
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 4);
        let mut sub = Vec::new();
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 8); // coverage offset（紧跟 8 字节子表头）
        push_u16(&mut sub, 1); // ligatureSetCount
        push_u16(&mut sub, 20); // ligatureSet offset
        sub.extend_from_slice(&coverage);
        while sub.len() < 20 {
            sub.push(0);
        }
        sub.extend_from_slice(&ligset);
        let mut lookup = Vec::new();
        push_u16(&mut lookup, 4);
        push_u16(&mut lookup, 0);
        push_u16(&mut lookup, 1);
        push_u16(&mut lookup, 8); // subtable offset
        lookup.extend_from_slice(&sub);
        let mut list = Vec::new();
        push_u16(&mut list, 1);
        push_u16(&mut list, 4); // lookup offset from list start
        list.extend_from_slice(&lookup);
        let mut t = vec![0u8; 10];
        put_u16(&mut t, 0, 1);
        put_u16(&mut t, 8, 10); // lookupListOffset
        t.extend_from_slice(&list);
        t
    }

    /// GPOS：PairPos format 1，(1,2) XAdvance = -80。
    fn gpos() -> Vec<u8> {
        let mut coverage = Vec::new();
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 1);
        let mut pairset = Vec::new();
        push_u16(&mut pairset, 1);
        push_u16(&mut pairset, 2); // secondGlyph
        push_i16(&mut pairset, -80); // XAdvance (valueFormat1 = 0x0004)
        let mut sub = Vec::new();
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 8); // coverage（紧跟 8 字节子表头）
        push_u16(&mut sub, 0x0004); // valueFormat1
        push_u16(&mut sub, 0); // valueFormat2
        push_u16(&mut sub, 1); // pairSetCount
        push_u16(&mut sub, 20); // pairSet offset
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

    fn os2() -> Vec<u8> {
        let mut t = vec![0u8; 90];
        put_u16(&mut t, 0, 2);
        put_i16(&mut t, 26, 50); // yStrikeoutSize
        put_i16(&mut t, 28, 300); // yStrikeoutPosition
        put_i16(&mut t, 86, 500); // sxHeight
        put_i16(&mut t, 88, 700); // sCapHeight
        t
    }

    fn post() -> Vec<u8> {
        let mut t = vec![0u8; 32];
        put_u32(&mut t, 0, 0x0003_0000);
        put_u32(&mut t, 8, (-100i32 << 16) as u32); // underlinePosition, Fixed
        put_u32(&mut t, 12, (50i32 << 16) as u32); // underlineThickness, Fixed
        t
    }

    fn synthetic_font() -> Vec<u8> {
        let mapping = synthetic_mapping();
        let (loca, glyf) = glyf_loca();
        sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::HHEA,
                data: hhea(),
            },
            TestTable {
                tag: TableTag::HMTX,
                data: hmtx(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(14),
            },
            TestTable {
                tag: TableTag::CMAP,
                data: cmap(&mapping),
            },
            TestTable {
                tag: TableTag::GLYF,
                data: glyf,
            },
            TestTable {
                tag: TableTag::LOCA,
                data: loca,
            },
            TestTable {
                tag: TableTag::KERN,
                data: kern(),
            },
            TestTable {
                tag: TableTag::GSUB,
                data: gsub(),
            },
            TestTable {
                tag: TableTag::GPOS,
                data: gpos(),
            },
            TestTable {
                tag: TableTag::OS2,
                data: os2(),
            },
            TestTable {
                tag: TableTag::POST,
                data: post(),
            },
        ])
    }

    // ---- V29–V33 / V38 ----

    #[test]
    fn v29_sfnt_tables_parse() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).expect("synthetic font parses");
        assert_eq!(font.units_per_em().unwrap(), 1000);
        assert_eq!(font.num_glyphs().unwrap(), 14);
        assert_eq!(font.tables().len(), 12);
        assert!(font.table(TableTag::HEAD).is_some());
        assert!(font.table(TableTag::GPOS).is_some());
        // 缺失码点 → 0
        assert_eq!(font.unichar_to_glyph(0x3A9), 0);
        // V29 cmap
        assert_eq!(font.unichar_to_glyph(0x41), 1);
        assert_eq!(font.unichar_to_glyph(0x56), 2);
        assert_eq!(font.unichar_to_glyph(0x66), 4);
        assert_eq!(font.unichar_to_glyph(0x69), 5);
        assert_eq!(font.unichar_to_glyph(0xFB01), 3);
        // V29 advances
        let advances: Vec<i32> = [1u16, 2, 3, 4, 5]
            .iter()
            .map(|&g| font.advance(g).unwrap())
            .collect();
        assert_eq!(advances, vec![600, 500, 900, 400, 400]);
        // V29 kern delta = -80（kern 表；GPOS 也为 -80）
        assert_eq!(font.kern(1, 2), -80);
        assert_eq!(font.gpos_pair_adjustment(1, 2).unwrap().x_advance, -80);
        assert_eq!(font.pair_delta(1, 2), -80);
        // V29 GSUB ligature
        let ligs = font.gsub_ligatures().unwrap();
        assert_eq!(ligs.len(), 1);
        assert_eq!(ligs[0].components, vec![4, 5]);
        assert_eq!(ligs[0].ligature, 3);
    }

    #[test]
    fn v30_missing_codepoint_is_zero() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.unichar_to_glyph('Ω' as u32), 0);
        assert_eq!(font.text_to_glyphs("Ω".as_bytes()), vec![0]);
    }

    #[test]
    fn v31_utf8_decode() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.text_to_glyphs(b"AV"), vec![1, 2]);
        assert_eq!(font.text_to_glyphs(&[0xE4, 0xB8]), vec![0]);
        assert_eq!(font.text_to_glyphs(b""), Vec::<GlyphId>::new());
    }

    #[test]
    fn v32_kern_and_positions() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        let gids = font.text_to_glyphs(b"AV");
        let advances: Vec<f32> = gids
            .iter()
            .map(|&g| font.advance_px(g, 10.0, 1.0).unwrap())
            .collect();
        assert_eq!(advances, vec![6.0, 5.0]);
        let kern_px = font.kern_px(1, 2, 10.0).unwrap();
        assert!((kern_px - -0.8).abs() <= 1e-6);
        let pos = font.pen_positions(&gids, 10.0, 1.0, 0.0, 0.0).unwrap();
        assert_eq!(pos.len(), 2);
        assert!((pos[0].x - 0.0).abs() <= 1e-6);
        assert!((pos[1].x - 5.2).abs() <= 1e-6, "got {:?}", pos);
        let total = font.measure_width(&gids, 10.0, 1.0).unwrap();
        assert!((total - 10.2).abs() <= 1e-6, "got {}", total);
    }

    #[test]
    fn v33_ligature_fi() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        let gids = font.text_to_glyphs(b"fi");
        assert_eq!(gids, vec![4, 5]);
        let shaped = font.apply_ligatures(&gids);
        assert_eq!(shaped, vec![3]);
        let advance = font.advance_px(3, 10.0, 1.0).unwrap();
        assert!((advance - 9.0).abs() <= 1e-6);
        let pos = font.pen_positions(&shaped, 10.0, 1.0, 0.0, 0.0).unwrap();
        assert_eq!(pos.len(), 1);
        assert!((pos[0].x - 0.0).abs() <= 1e-6);
    }

    #[test]
    fn v38_metrics_line_height() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        let m = font.metrics(10.0).unwrap();
        assert!((m.ascent - 8.0).abs() <= 1e-6);
        assert!((m.descent - -2.0).abs() <= 1e-6);
        assert!((m.leading - 1.0).abs() <= 1e-6);
        assert!((m.x_height - 5.0).abs() <= 1e-6);
        assert!((m.cap_height - 7.0).abs() <= 1e-6);
        assert!((m.underline_thickness - 0.5).abs() <= 1e-6);
        assert!((m.underline_position - -1.0).abs() <= 1e-6);
        assert!((m.strikeout_thickness - 0.5).abs() <= 1e-6);
        assert!((m.strikeout_position - 3.0).abs() <= 1e-6);
        assert!((m.line_height() - 11.0).abs() <= 1e-6);
        assert!((m.skia_ascent() - -8.0).abs() <= 1e-6);
        assert!((m.skia_descent() - 2.0).abs() <= 1e-6);
    }

    // ---- 轮廓 / 组合字形 / 子表选择 ----

    #[test]
    fn simple_glyph_outline() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        let outline = font.glyph_outline(1).unwrap();
        assert_eq!(outline.contours.len(), 1);
        assert_eq!(outline.point_count(), 4);
        assert_eq!(
            outline.contours[0].points,
            vec![
                OutlinePoint {
                    x: 0.0,
                    y: 0.0,
                    on_curve: true
                },
                OutlinePoint {
                    x: 100.0,
                    y: 0.0,
                    on_curve: true
                },
                OutlinePoint {
                    x: 100.0,
                    y: 100.0,
                    on_curve: true
                },
                OutlinePoint {
                    x: 0.0,
                    y: 100.0,
                    on_curve: true
                },
            ]
        );
        assert!(font.glyph_outline(0).unwrap().is_empty());
    }

    #[test]
    fn composite_glyph_applies_scale_and_offset() {
        let mut glyph = Vec::new();
        push_u16(&mut glyph, 1);
        push_i16(&mut glyph, 0);
        push_i16(&mut glyph, 0);
        push_i16(&mut glyph, 10);
        push_i16(&mut glyph, 10);
        push_u16(&mut glyph, 3);
        push_u16(&mut glyph, 0);
        glyph.extend_from_slice(&[0x31, 0x33, 0x35, 0x23]);
        glyph.extend_from_slice(&[10, 10, 10, 10]);

        let mut composite = Vec::new();
        push_i16(&mut composite, -1); // composite：numberOfContours < 0
        push_i16(&mut composite, 0);
        push_i16(&mut composite, 0);
        push_i16(&mut composite, 30);
        push_i16(&mut composite, 30);
        push_u16(&mut composite, 0x0002 | 0x0008); // ARGS_ARE_XY_VALUES | WE_HAVE_A_SCALE
        push_u16(&mut composite, 1);
        push_i16(&mut composite, 10); // dx
        push_i16(&mut composite, 20); // dy
        push_i16(&mut composite, (1.5f32 * 16384.0) as i16); // 1.5 scale

        let mut glyf = glyph.clone();
        glyf.extend_from_slice(&composite);
        let mut loca = Vec::new();
        push_u16(&mut loca, 0); // glyph 0 空
        push_u16(&mut loca, 0); // glyph 1 起点
        push_u16(&mut loca, (glyph.len() / 2) as u16); // glyph 2 起点
        push_u16(&mut loca, (glyf.len() / 2) as u16); // 结束

        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(3),
            },
            TestTable {
                tag: TableTag::GLYF,
                data: glyf,
            },
            TestTable {
                tag: TableTag::LOCA,
                data: loca,
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        // gid 1 = 简单字形，gid 2 = 引用它的组合字形。
        assert_eq!(font.glyph_outline(1).unwrap().point_count(), 4);
        let outline = font.glyph_outline(2).unwrap();
        assert_eq!(outline.contours.len(), 1);
        // (0,0)->(10,20), (10,0)->(25,20), (10,10)->(25,35), (0,10)->(10,35)
        let pts = &outline.contours[0].points;
        assert_eq!((pts[0].x, pts[0].y), (10.0, 20.0));
        assert_eq!((pts[1].x, pts[1].y), (25.0, 20.0));
        assert_eq!((pts[2].x, pts[2].y), (25.0, 35.0));
        assert_eq!((pts[3].x, pts[3].y), (10.0, 35.0));
    }

    #[test]
    fn cmap_priority_prefers_3_10_and_supplementary_codepoint() {
        // (3,10) 子表把 U+1F600 映射到 20；(3,1) 格式 4 无法表示它。
        let mapping = vec![(0x41u32, 1u16)];
        let f4 = cmap4(&mapping);
        let mut f12 = cmap12(&[(0x1F600, 20)]);
        // cmap12 生成的 length 正确；直接拼接。
        let mut table = vec![0u8; 4 + 8 * 2];
        put_u16(&mut table, 0, 0);
        put_u16(&mut table, 2, 2);
        put_u16(&mut table, 4, 3);
        put_u16(&mut table, 6, 1);
        put_u32(&mut table, 8, 20);
        put_u16(&mut table, 12, 3);
        put_u16(&mut table, 14, 10);
        put_u32(&mut table, 16, 20 + f4.len() as u32);
        table.extend_from_slice(&f4);
        table.append(&mut f12);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::CMAP,
                data: table,
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(21),
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.unichar_to_glyph(0x41), 0); // 选择的格式 12 子表没有 'A'
        assert_eq!(font.unichar_to_glyph(0x1F600), 20);
    }

    #[test]
    fn kern_first_duplicate_wins() {
        let mut sub = Vec::new();
        push_u16(&mut sub, 0);
        push_u16(&mut sub, 0); // length (not validated)
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 2);
        push_u16(&mut sub, 6);
        push_u16(&mut sub, 0);
        push_u16(&mut sub, 6);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 2);
        push_i16(&mut sub, -10);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 2);
        push_i16(&mut sub, -20);
        let mut table = Vec::new();
        push_u16(&mut table, 0x0001);
        push_u16(&mut table, 1);
        push_u32(&mut table, 8);
        table.extend_from_slice(&sub);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::KERN,
                data: table,
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(3),
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.kern(1, 2), -10);
    }

    #[test]
    fn gpos_pairpos_format2_lookup() {
        // Coverage: glyph 1；ClassDef1: {1->1}；ClassDef2: {2->2}；
        // XAdvance = -33 for class pair (1,2)。
        let mut coverage = Vec::new();
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 1);
        push_u16(&mut coverage, 1);
        let mut cd1 = Vec::new();
        push_u16(&mut cd1, 1);
        push_u16(&mut cd1, 1);
        push_u16(&mut cd1, 1);
        push_u16(&mut cd1, 1); // glyph1 -> class1
        let mut cd2 = Vec::new();
        push_u16(&mut cd2, 1); // format 1
        push_u16(&mut cd2, 2); // startGlyph
        push_u16(&mut cd2, 1); // glyphCount
        push_u16(&mut cd2, 2); // glyph2 -> class2
        let mut sub = Vec::new();
        push_u16(&mut sub, 2); // format 2
        push_u16(&mut sub, 28); // coverage（在 records 之后）
        push_u16(&mut sub, 0x0004); // valueFormat1
        push_u16(&mut sub, 0); // valueFormat2
        push_u16(&mut sub, 34); // classDef1
        push_u16(&mut sub, 42); // classDef2
        push_u16(&mut sub, 2); // class1Count
        push_u16(&mut sub, 3); // class2Count
                               // Class1Record 从 offset 16 开始，共 class1Count*class2Count 条，
                               // 每条 2 字节（valueFormat1=0x0004）。
        let record_start = 16 + (3 + 2) * 2;
        while sub.len() < record_start {
            sub.push(0);
        }
        push_i16(&mut sub, -33); // class1=1, class2=2 的记录
        while sub.len() < 28 {
            sub.push(0);
        }
        sub.extend_from_slice(&coverage); // 28..34
        sub.extend_from_slice(&cd1); // 34..42
        sub.extend_from_slice(&cd2); // 42..54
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
        let mut table = vec![0u8; 10];
        put_u16(&mut table, 0, 1);
        put_u16(&mut table, 8, 10);
        table.extend_from_slice(&list);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(3),
            },
            TestTable {
                tag: TableTag::GPOS,
                data: table,
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.gpos_pair_adjustment(1, 2).unwrap().x_advance, -33);
    }

    // ---- 畸形 / 截断输入 ----

    #[test]
    fn malformed_container_errors() {
        assert!(FontRef::new(&[]).is_err());
        assert!(FontRef::new(&[0, 1, 0]).is_err());
        let mut bytes = synthetic_font();
        bytes[0] = 0xDE;
        assert!(FontRef::new(&bytes).is_err()); // 非法版本
        let bytes = synthetic_font();
        assert!(FontRef::with_ttc_index(&bytes, 3).is_err());
        let mut ttc = vec![0u8; 16];
        put_u32(&mut ttc, 0, 0x7474_6366);
        put_u32(&mut ttc, 8, 1);
        put_u32(&mut ttc, 12, 16);
        let inner = synthetic_font();
        ttc.extend_from_slice(&inner);
        assert!(FontRef::with_ttc_index(&ttc, 0).is_ok()); // TTC 子字体目录定位成功
    }

    #[test]
    fn malformed_tables_never_panic() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        // 缺失表查询返回默认值 / Err
        let bare = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(1),
            },
        ]);
        let f = FontRef::new(&bare).unwrap();
        assert_eq!(f.unichar_to_glyph(0x41), 0);
        assert_eq!(f.kern(1, 2), 0);
        assert!(f.advance(1).is_err());
        assert!(f.glyph_outline(1).is_err());
        assert!(f.glyph_outline(50).is_err());
        assert!(f.metrics(10.0).is_err()); // hhea 缺失 → MissingTable
        assert!(font.table(TableTag::GLYF).is_some());
    }

    #[test]
    fn truncated_cmap_returns_missing_glyph() {
        let mut broken = synthetic_font();
        // 找到 cmap 表并把 format 改成未知值。
        let font0 = FontRef::new(&broken).unwrap();
        let record = font0
            .tables()
            .iter()
            .find(|r| r.tag == TableTag::CMAP)
            .unwrap();
        let off = record.offset;
        put_u16(&mut broken, off + 4 + 8, 0x00FF); // (3,1) 子表的 format
        put_u16(&mut broken, off + 4 + 16, 0x00FF); // (3,10) 子表的 format
        let font = FontRef::new(&broken).unwrap();
        assert_eq!(font.unichar_to_glyph(0x41), 0);
    }

    #[test]
    fn truncated_glyf_and_recursion_limits() {
        // loca 指向超出 glyf 的范围
        let mut loca = vec![0u8; 6];
        put_u16(&mut loca, 0, 0);
        put_u16(&mut loca, 2, 0);
        put_u16(&mut loca, 4, 100);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(2),
            },
            TestTable {
                tag: TableTag::GLYF,
                data: vec![0, 0],
            },
            TestTable {
                tag: TableTag::LOCA,
                data: loca,
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        assert!(font.glyph_outline(1).is_err());

        // 组合字形自引用：递归深度上限必须触发错误而不是栈溢出/panic。
        let mut composite = Vec::new();
        push_i16(&mut composite, -1);
        for _ in 0..4 {
            push_i16(&mut composite, 0);
        }
        push_u16(&mut composite, 0x0002);
        push_u16(&mut composite, 1); // 自引用
        push_i16(&mut composite, 0);
        push_i16(&mut composite, 0);
        let mut loca2 = vec![0u8; 6];
        put_u16(&mut loca2, 0, 0);
        put_u16(&mut loca2, 2, 0);
        put_u16(&mut loca2, 4, (composite.len() / 2) as u16);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(2),
            },
            TestTable {
                tag: TableTag::GLYF,
                data: composite,
            },
            TestTable {
                tag: TableTag::LOCA,
                data: loca2,
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.glyph_outline(1), Err(ParseError::RecursionLimit));
    }

    #[test]
    fn truncated_hmtx_and_bad_loca_format() {
        let mut h = hhea();
        put_u16(&mut h, 34, 14);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::HHEA,
                data: h,
            },
            TestTable {
                tag: TableTag::HMTX,
                data: vec![0, 1],
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(14),
            },
        ]);
        let f = FontRef::new(&bytes).unwrap();
        assert!(f.advance(13).is_err());

        let mut bad_head = head();
        put_i16(&mut bad_head, 50, 7);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: bad_head,
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(2),
            },
            TestTable {
                tag: TableTag::LOCA,
                data: vec![0; 8],
            },
            TestTable {
                tag: TableTag::GLYF,
                data: vec![],
            },
        ]);
        let f = FontRef::new(&bytes).unwrap();
        assert_eq!(f.glyph_outline(0), Err(ParseError::InvalidFormat));
    }

    #[test]
    fn malformed_gsub_gpos_are_ignored() {
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(3),
            },
            TestTable {
                tag: TableTag::GSUB,
                data: vec![0, 1, 0xFF, 0xFF],
            },
            TestTable {
                tag: TableTag::GPOS,
                data: vec![0, 1, 0xFF, 0xFF],
            },
        ]);
        let f = FontRef::new(&bytes).unwrap();
        assert!(f.gsub_ligatures().is_err());
        assert!(f.gpos_pair_adjustment(1, 2).is_none());
        assert_eq!(f.apply_ligatures(&[1, 2]), vec![1, 2]);
    }

    #[test]
    fn v36_hebrew_and_space_cmap_inputs() {
        // V36 的 BiDi 向量由 Wave 2 的 shaper 完成；本模块钉死它消费的字形输入。
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.text_to_glyphs(b"abc "), vec![6, 7, 8, 9]);
        assert_eq!(font.text_to_glyphs("שלום".as_bytes()), vec![10, 11, 12, 13]);
        for gid in 6u16..=13 {
            assert_eq!(font.advance(gid).unwrap(), 500);
        }
    }

    #[test]
    fn v39_canonical_path_size_metrics_scale() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        let at16 = font.metrics(16.0).unwrap();
        let at64 = font.metrics(64.0).unwrap();
        let scale = 16.0 / 64.0;
        assert!((at16.ascent - at64.ascent * scale).abs() <= 1e-5);
        assert!((at16.line_height() - at64.line_height() * scale).abs() <= 1e-5);
        assert!((at16.ascent - 12.8).abs() <= 1e-6);
    }

    #[test]
    fn cmap_format4_only_id_delta_and_id_range_offset() {
        // 强制走 format 4：cmap 只放 (3,1) 记录，没有 (3,10) format 12 子表掩盖。
        // 布局逐字段按 OpenType cmap format 4 规范：
        //   header 14 字节 → endCode[seg] → reservedPad → startCode[seg]
        //   → idDelta[seg] @16+4*seg → idRangeOffset[seg] @16+6*seg → glyphIdArray
        let seg = 4usize;
        let mut sub = Vec::new();
        push_u16(&mut sub, 4);
        let length_pos = sub.len();
        push_u16(&mut sub, 0); // length 占位
        push_u16(&mut sub, 0); // language
        push_u16(&mut sub, (seg * 2) as u16);
        push_u16(&mut sub, 8); // searchRange（由 segCount 推导，不依赖字体值）
        push_u16(&mut sub, 2); // entrySelector
        push_u16(&mut sub, 0); // rangeShift
        for end in [0x0043u16, 0x0063, 0x05EA, 0xFFFF] {
            push_u16(&mut sub, end);
        }
        push_u16(&mut sub, 0); // reservedPad：idDelta / idRangeOffset 偏移的关键 2 字节
        for start in [0x0041u16, 0x0061, 0x05E9, 0xFFFF] {
            push_u16(&mut sub, start);
        }
        // idDelta：段 0 用 -64 把 U+0041..43 映成 1..3；段 2 用 +3 叠加 glyphIdArray。
        for delta in [-64i16, 0, 3, 1] {
            push_i16(&mut sub, delta);
        }
        // idRangeOffset：段 1 从 &idRangeOffset[1] 跨 6 字节到 glyphIdArray[0]；
        // 段 2 从 &idRangeOffset[2] 跨 10 字节到 glyphIdArray[3]。
        for offset in [0u16, 6, 10, 0] {
            push_u16(&mut sub, offset);
        }
        for glyph in [4u16, 5, 6, 7, 8] {
            push_u16(&mut sub, glyph);
        }
        let length = sub.len() as u16;
        put_u16(&mut sub, length_pos, length);

        // 直接钉死字段位置，防止未来把 reservedPad 漏算导致整体偏移错位。
        assert_eq!(u16_at(&sub, 32).unwrap(), -64i16 as u16); // idDelta[0] @16+4*seg
        assert_eq!(u16_at(&sub, 42).unwrap(), 6); // idRangeOffset[1] @16+6*seg+2
        assert_eq!(u16_at(&sub, 44).unwrap(), 10); // idRangeOffset[2] @16+6*seg+4

        let mut cmap = vec![0u8; 12];
        put_u16(&mut cmap, 0, 0);
        put_u16(&mut cmap, 2, 1);
        put_u16(&mut cmap, 4, 3); // (3,1) Unicode BMP —— 只有这一条
        put_u16(&mut cmap, 6, 1);
        put_u32(&mut cmap, 8, 12);
        cmap.extend_from_slice(&sub);

        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(12),
            },
            TestTable {
                tag: TableTag::CMAP,
                data: cmap,
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        // idDelta 段
        assert_eq!(font.unichar_to_glyph(0x41), 1);
        assert_eq!(font.unichar_to_glyph(0x42), 2);
        assert_eq!(font.unichar_to_glyph(0x43), 3);
        // idRangeOffset 段（idDelta = 0）
        assert_eq!(font.unichar_to_glyph(0x61), 4);
        assert_eq!(font.unichar_to_glyph(0x62), 5);
        assert_eq!(font.unichar_to_glyph(0x63), 6);
        // idRangeOffset 段 + 非零 idDelta：7+3=10, 8+3=11
        assert_eq!(font.unichar_to_glyph(0x5E9), 10);
        assert_eq!(font.unichar_to_glyph(0x5EA), 11);
        // 段间空洞与 BMP 外码点落到 .notdef
        assert_eq!(font.unichar_to_glyph(0x44), 0);
        assert_eq!(font.unichar_to_glyph(0x60), 0);
        assert_eq!(font.unichar_to_glyph(0x1F600), 0);
    }

    #[test]
    fn cmap_formats_0_6_13() {
        // format 0：单字节直接索引。
        let mut sub0 = vec![0u8; 6 + 256];
        put_u16(&mut sub0, 0, 0);
        put_u16(&mut sub0, 2, 262);
        sub0[6 + 0x41] = 1;
        sub0[6 + 0x56] = 2;
        let mut cmap = vec![0u8; 12];
        put_u16(&mut cmap, 2, 1);
        put_u16(&mut cmap, 4, 1);
        put_u16(&mut cmap, 6, 0);
        put_u32(&mut cmap, 8, 12);
        cmap.extend_from_slice(&sub0);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(3),
            },
            TestTable {
                tag: TableTag::CMAP,
                data: cmap,
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.unichar_to_glyph(0x41), 1);
        assert_eq!(font.unichar_to_glyph(0x56), 2);
        assert_eq!(font.unichar_to_glyph(0x100), 0);

        // format 6：一页连续的 BMP 码点。
        let mut sub6 = vec![0u8; 14];
        put_u16(&mut sub6, 0, 6);
        put_u16(&mut sub6, 2, 14);
        put_u16(&mut sub6, 6, 0x41);
        put_u16(&mut sub6, 8, 2);
        put_u16(&mut sub6, 10, 1);
        put_u16(&mut sub6, 12, 2);
        let mut cmap6 = vec![0u8; 12];
        put_u16(&mut cmap6, 2, 1);
        put_u16(&mut cmap6, 4, 0);
        put_u16(&mut cmap6, 6, 6);
        put_u32(&mut cmap6, 8, 12);
        cmap6.extend_from_slice(&sub6);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(3),
            },
            TestTable {
                tag: TableTag::CMAP,
                data: cmap6,
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.unichar_to_glyph(0x42), 2);
        assert_eq!(font.unichar_to_glyph(0x43), 0);

        // format 13：many-to-one 补充平面映射。
        let mut sub13 = vec![0u8; 28];
        put_u16(&mut sub13, 0, 13);
        put_u16(&mut sub13, 2, 0);
        put_u32(&mut sub13, 4, 28);
        put_u32(&mut sub13, 12, 1);
        put_u32(&mut sub13, 16, 0x1F600);
        put_u32(&mut sub13, 20, 0x1F601);
        put_u32(&mut sub13, 24, 14);
        let mut cmap13 = vec![0u8; 12];
        put_u16(&mut cmap13, 2, 1);
        put_u16(&mut cmap13, 4, 3);
        put_u16(&mut cmap13, 6, 10);
        put_u32(&mut cmap13, 8, 12);
        cmap13.extend_from_slice(&sub13);
        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head(),
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(15),
            },
            TestTable {
                tag: TableTag::CMAP,
                data: cmap13,
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.unichar_to_glyph(0x1F600), 14);
        assert_eq!(font.unichar_to_glyph(0x1F601), 14);
        assert_eq!(font.unichar_to_glyph(0x1F602), 0);
    }

    #[test]
    fn hmtx_last_metric_fallback_and_long_loca() {
        let mut h = hhea();
        put_u16(&mut h, 34, 2); // 只有两个显式 advance，其余回退最后一个
        let mut hm = Vec::new();
        push_u16(&mut hm, 600);
        push_i16(&mut hm, 10);
        push_u16(&mut hm, 500);
        push_i16(&mut hm, 20);
        push_i16(&mut hm, 30); // gid2 的 lsb
        let mut head_long = head();
        put_i16(&mut head_long, 50, 1);

        let mut glyph = Vec::new();
        push_u16(&mut glyph, 1);
        push_i16(&mut glyph, 0);
        push_i16(&mut glyph, 0);
        push_i16(&mut glyph, 10);
        push_i16(&mut glyph, 10);
        push_u16(&mut glyph, 3);
        push_u16(&mut glyph, 0);
        glyph.extend_from_slice(&[0x31, 0x33, 0x35, 0x23]);
        glyph.extend_from_slice(&[10, 10, 10, 10]);

        let mut loca = Vec::new();
        push_u32(&mut loca, 0);
        push_u32(&mut loca, 0);
        push_u32(&mut loca, glyph.len() as u32);
        push_u32(&mut loca, glyph.len() as u32);

        let bytes = sfnt(&[
            TestTable {
                tag: TableTag::HEAD,
                data: head_long,
            },
            TestTable {
                tag: TableTag::HHEA,
                data: h,
            },
            TestTable {
                tag: TableTag::HMTX,
                data: hm,
            },
            TestTable {
                tag: TableTag::MAXP,
                data: maxp(3),
            },
            TestTable {
                tag: TableTag::GLYF,
                data: glyph.clone(),
            },
            TestTable {
                tag: TableTag::LOCA,
                data: loca,
            },
        ]);
        let font = FontRef::new(&bytes).unwrap();
        assert_eq!(font.advance(0).unwrap(), 600);
        assert_eq!(font.advance(1).unwrap(), 500);
        assert_eq!(font.advance(2).unwrap(), 500);
        assert_eq!(font.left_side_bearing(2).unwrap(), 30);
        assert_eq!(font.glyph_outline(1).unwrap().point_count(), 4);
    }
}
