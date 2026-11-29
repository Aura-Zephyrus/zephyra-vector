#![forbid(unsafe_code)]
#![allow(dead_code)]
// isolated module: API is intentionally wider than one harness uses
// §5 pins decimal values (e.g. 12.2998046875) verbatim; keep them as written.
#![allow(clippy::excessive_precision)]
//! Pure-Rust, hinting-equivalent metrics / outline adjustment (WAVE 2 PACKAGE F).
//!
//! This is a **new, isolated** file. It is intentionally not wired into `mod.rs` /
//! `lib.rs` by this package; the integrator owns the one-line `pub mod hinting;`
//! hook. It changes no shader, no DXBC, no manifest and no Wave-1 file. It
//! consumes two Wave-1 modules **without duplicating them**:
//!
//! - `super::sfnt::{FontRef, BBox, FontMetrics, Outline, ...}` (Wave 1 Package B,
//!   `src/text/sfnt.rs`) for immutable font bytes, `advance`, `left_side_bearing`,
//!   `glyph_outline` and `metrics`;
//! - `super::gpu_oracle::{RoundingSpec, AxisAlignment, MaskMode,
//!   sk_relax, compute_mask_mode, pack_id_sk_point, position_path, ...}`
//!   (Wave 1 Package D, `src/text/gpu_oracle.rs`) for the 2-bit phase /
//!   half-axis rounding spec and the LCD size-cap decision.
//!
//! Both modules are declared as siblings by the isolated harness
//! (`tests/hinting_harness.rs`) because neither is in `src/text/mod.rs`.
//!
//! # The kNone-vs-bytecode decision (evidence, not a blanket BOUNDARY)
//!
//! **Decision: the TrueType bytecode interpreter is NOT NEEDED.** The reference
//! configuration pins `SkFontHinting::kNone`
//! (`docs/SKIA_PORT_FEASIBILITY.md:126-128,289`; `SKIA_TEXT_1TO1_SPEC.md` §3.0),
//! so no `fpgm`/`cvt`/glyph instructions are ever executed. Supporting evidence:
//!
//! 1. `E:\example\skia\src\core\SkFont.cpp:148-166` — `setupForAsPaths` sets
//!    `hinting = kNone`, forces subpixel, drops LCD to AA, clears embedded
//!    bitmaps / force-autohint, sizes the strike to 64 and returns `old/64`;
//!    `src/core/SkFontPriv.h:37` pins `kCanonicalTextSizeForPaths = 64`.
//! 2. `E:\example\skia\src\core\SkGlyph.h:69-70,141-210` and
//!    `src/core/SkGlyph.cpp:693-731` — Skia's "no hint" treatment *is* the
//!    2-bit phase / `kSubpixelRound = 1/8` grid-fitting reproduced here by
//!    Wave-1 D's [`RoundingSpec`] (`src/text/gpu_oracle.rs:569-643`).
//! 3. `E:\example\skia\src\core\SkScalerContext.cpp:211-223,225-254` — glyph
//!    bounds are `roundOut` + `int16`/`uint16` saturation, with a 1 px outset
//!    on the active LCD/hairline axis; this is [`round_out_bbox`] /
//!    [`saturate_bbox`] / [`adjust_outline`].
//! 4. `E:\example\skia\src\core\SkScalerContext.cpp:915-922` — path mode applies
//!    the packed phase as `subToFixed(field) << 14` = `phase/4` px, so the
//!    phase offsets in [`adjust_outline`] are byte-exact to Skia.
//! 5. `E:\example\skia\src\core\SkScalerContext.cpp:1167-1202,1266-1298` —
//!    `sk_relax`, the 48 px LCD cap and the descriptor flags are implemented
//!    by [`post2x2_from_device_matrix`] / [`mask_options_for_size`] /
//!    [`descriptor_flags`].
//! 6. There are **no instructions to interpret**: `fpgm` and `cvt ` are absent,
//!    `prep` is 8 bytes, and 0/29601 glyphs are instructed in the corpus font
//!    (`docs/TEXT_CLARITY_HARD_LIMIT.md:121-128`, `docs/OUR_TEXT_STATE.md:302-304`).
//!    A bytecode interpreter would execute zero instructions. `Skia`'s bytecode
//!    executor is `//third_party/freetype2` (`E:\example\skia\BUILD.gn:1369`),
//!    which is absent from the sparse checkout (`SKIA_TEXT_1TO1_SPEC.md` §0)
//!    and forbidden by our six-dependency, `unsafe_code="forbid"` gate.
//!    `src/sfnt/**` does not exist in the checkout.
//!
//! If a future reference fixture switches to GDI/DirectWrite/CoreText hinting,
//! that is a *different reference configuration* requiring a separate
//! 5k-8k LoC interpreter work package (`SKIA_PORT_FEASIBILITY.md:127-128,278`);
//! it is not silently waived here.
//!
//! Spec anchors: §2 P05/P06/P21, §3 S01, §5 V14-V18/V32/V38/V39.

use super::gpu_oracle::{
    compute_mask_mode, packed_sub_x, packed_sub_y, position_path, rounding_spec, sk_relax,
    AxisAlignment, MaskMode, PositionResult, RoundingSpec, GEN_A8_FROM_LCD_FLAG,
    SK_MAX_SIZE_FOR_LCDTEXT,
};
#[cfg(test)]
use super::gpu_oracle::{pack_id_sk_point, SUB_Y_SHIFT};
use super::sfnt::{BBox, FontMetrics, FontRef, GlyphId, Outline, ParseError};

// ---------------------------------------------------------------------------
// 1. Flags and enums (SkScalerContext.h:261-292)
// ---------------------------------------------------------------------------

/// Skia `SkFontHinting` (`SkScalerContext.h:269-273`, two bits at shift 7).
/// The two-bit value matches the `kHintingBit1/2_Flag` encoding.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Hinting {
    /// `SkFontHinting::kNone` — the reference configuration.
    None = 0,
    /// `SkFontHinting::kSlight`.
    Slight = 1,
    /// `SkFontHinting::kNormal` — Skia's built-in default (`SkPaintDefaults.h:23-24`).
    Normal = 2,
    /// `SkFontHinting::kFull`.
    Full = 3,
}

impl Hinting {
    /// The two-bit descriptor field (`SkScalerContext.h:271-273,291`).
    #[inline]
    pub const fn bits(self) -> u16 {
        (self as u16) << HINTING_SHIFT
    }
}

/// `SkPaint::Style` subset needed by `ShouldDrawAsPath` (`SkStrikeSpec.cpp:101-127`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PaintStyle {
    /// `kFill_Style`.
    Fill,
    /// `kStroke_Style` — zero width is a hairline.
    Stroke,
    /// `kStrokeAndFill_Style`.
    StrokeAndFill,
}

/// `SkPixelGeometry` (`SkScalerContext.cpp:1275-1296`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PixelGeometry {
    /// `kUnknown_SkPixelGeometry` — LCD is unsupported, falls back to A8.
    Unknown,
    /// `kRGB_H_SkPixelGeometry` — Skia's default, no flag.
    RgbH,
    /// `kBGR_H_SkPixelGeometry` — `kLCD_BGROrder_Flag`.
    BgrH,
    /// `kRGB_V_SkPixelGeometry` — `kLCD_Vertical_Flag`.
    RgbV,
    /// `kBGR_V_SkPixelGeometry` — both LCD flags.
    BgrV,
}

impl PixelGeometry {
    /// True when an LCD mask can be produced (`SkScalerContext.cpp:1278-1285`).
    #[inline]
    pub const fn is_known(self) -> bool {
        !matches!(self, Self::Unknown)
    }
}

/// `SkScalerContext::Flags` (`src/core/SkScalerContext.h:261-287`).
pub const FLAG_FRAME_AND_FILL: u16 = 0x0001;
pub const FLAG_EMBEDDED_BITMAP: u16 = 0x0004;
pub const FLAG_EMBOLDEN: u16 = 0x0008;
pub const FLAG_SUBPIXEL_POSITIONING: u16 = 0x0010;
pub const FLAG_FORCE_AUTOHINT: u16 = 0x0020;
pub const HINTING_SHIFT: u32 = 7;
pub const HINTING_MASK: u16 = 0x0180;
pub const FLAG_LCD_VERTICAL: u16 = 0x0200;
pub const FLAG_LCD_BGR_ORDER: u16 = 0x0400;
pub const FLAG_LINEAR_METRICS: u16 = 0x1000;
pub const FLAG_BASELINE_SNAP: u16 = 0x2000;
pub const FLAG_NEEDS_FOREGROUND: u16 = 0x4000;

/// Pack the descriptor flags exactly as `MakeRecAndEffects`
/// (`SkScalerContext.cpp:1244-1319`, header `SkScalerContext.h:261-287`).
/// `setHinting` runs *after* `fFlags` is assigned (`:1322`).
#[allow(clippy::too_many_arguments)]
pub fn descriptor_flags(
    hinting: Hinting,
    subpixel: bool,
    baseline_snap: bool,
    linear_metrics: bool,
    force_autohint: bool,
    embedded_bitmaps: bool,
    embolden: bool,
    frame_and_fill: bool,
) -> u16 {
    let mut f = 0u16;
    if frame_and_fill {
        f |= FLAG_FRAME_AND_FILL;
    }
    if embedded_bitmaps {
        f |= FLAG_EMBEDDED_BITMAP;
    }
    if embolden {
        f |= FLAG_EMBOLDEN;
    }
    if subpixel {
        f |= FLAG_SUBPIXEL_POSITIONING;
    }
    if force_autohint {
        f |= FLAG_FORCE_AUTOHINT;
    }
    if linear_metrics {
        f |= FLAG_LINEAR_METRICS;
    }
    if baseline_snap {
        f |= FLAG_BASELINE_SNAP;
    }
    f | hinting.bits()
}

// ---------------------------------------------------------------------------
// 2. Integer / bbox grid fitting (SkScalerContext.cpp:205-254)
// ---------------------------------------------------------------------------

/// Skia's `round` for non-negative device values: `floor(x + 0.5)`
/// (spec §2 notation, `SkScalarRoundToInt` at `SkScalar.h:37`).
#[inline]
pub fn skia_round(x: f32) -> i32 {
    (x + 0.5).floor() as i32
}

/// `SkRect::roundOut` (`include/core/SkRect.h:1285-1289`):
/// `floor(left)`, `floor(top)`, `ceil(right)`, `ceil(bottom)`.
#[inline]
pub fn round_out_bbox(b: &BBox) -> DeviceBBox {
    DeviceBBox {
        left: b.x_min.floor() as i32,
        top: b.y_min.floor() as i32,
        right: b.x_max.ceil() as i32,
        bottom: b.y_max.ceil() as i32,
    }
}

/// Integer device rectangle from `SkRect::roundOut` (`SkIRect`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceBBox {
    /// Left edge, inclusive.
    pub left: i32,
    /// Top edge, inclusive (y-up in this module).
    pub top: i32,
    /// Right edge, exclusive.
    pub right: i32,
    /// Bottom edge, exclusive (y-up in this module).
    pub bottom: i32,
}

impl DeviceBBox {
    /// `SkIRect::width()`.
    #[inline]
    pub const fn width(self) -> i32 {
        self.right - self.left
    }

    /// `SkIRect::height()`.
    #[inline]
    pub const fn height(self) -> i32 {
        self.bottom - self.top
    }

    /// `SkIRect::width64()` — no i32 overflow on extreme bounds
    /// (`SkScalerContext.cpp:221`).
    #[inline]
    pub const fn width64(self) -> i64 {
        self.right as i64 - self.left as i64
    }

    /// `SkIRect::height64()` (`SkScalerContext.cpp:222`).
    #[inline]
    pub const fn height64(self) -> i64 {
        self.bottom as i64 - self.top as i64
    }

    /// Convert the y-up rectangle to Skia's y-down device convention.
    #[inline]
    pub const fn to_skia_y_down(self) -> Self {
        Self {
            left: self.left,
            top: -self.bottom,
            right: self.right,
            bottom: -self.top,
        }
    }
}

/// `SkGlyph::fLeft/fTop/fWidth/fHeight` after `SaturateGlyphBounds`
/// (`SkScalerContext.cpp:211-223`). Width and height are `uint16_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaturatedBBox {
    /// `int16_t` left.
    pub left: i16,
    /// `int16_t` top.
    pub top: i16,
    /// `uint16_t` width.
    pub width: u16,
    /// `uint16_t` height.
    pub height: u16,
}

#[inline]
fn saturate_i16(v: i64) -> i16 {
    v.clamp(i16::MIN as i64, i16::MAX as i64) as i16
}

#[inline]
fn saturate_u16(v: i64) -> u16 {
    v.clamp(0, u16::MAX as i64) as u16
}

/// `sk_saturate_cast` + `SaturateGlyphBounds` (`SkScalerContext.cpp:205-223`).
pub fn saturate_bbox(b: DeviceBBox) -> SaturatedBBox {
    SaturatedBBox {
        left: saturate_i16(b.left as i64),
        top: saturate_i16(b.top as i64),
        width: saturate_u16(b.width64()),
        height: saturate_u16(b.height64()),
    }
}

/// `GenerateMetricsFromPath` outset (`SkScalerContext.cpp:237-252`): LCD on the
/// active axis and hairline add one device pixel after `roundOut`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BBoxOutset {
    /// `needExtraWidth = (fromLCD && !verticalLCD) || hairline`.
    pub x: bool,
    /// `needExtraHeight = (fromLCD && verticalLCD) || hairline`.
    pub y: bool,
}

/// Compute the metric outset for a mask format (`SkScalerContext.cpp:239-251`).
#[inline]
pub fn bbox_outset(from_lcd: bool, vertical_lcd: bool, hairline: bool) -> BBoxOutset {
    BBoxOutset {
        x: (from_lcd && !vertical_lcd) || hairline,
        y: (from_lcd && vertical_lcd) || hairline,
    }
}

/// Apply the outset to a rounded-out rectangle (`SkScalerContext.cpp:244-251`).
#[inline]
pub fn outset_bbox(b: DeviceBBox, o: BBoxOutset) -> DeviceBBox {
    DeviceBBox {
        left: b.left - i32::from(o.x),
        top: b.top - i32::from(o.y),
        right: b.right + i32::from(o.x),
        bottom: b.bottom + i32::from(o.y),
    }
}

// ---------------------------------------------------------------------------
// 3. Phase / outline adjustment (SkGlyph.h:44-210, SkGlyph.cpp:693-731,
//    SkScalerContext.cpp:915-922)
// ---------------------------------------------------------------------------

/// One outline point after the kNone scale + phase translation, in **device
/// pixels, y-up**, relative to the rounded-down mask origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdjustedPoint {
    /// Device x in px (font units × `size / upem × scale_x` + phase).
    pub x: f32,
    /// Device y in px (y-up).
    pub y: f32,
    /// `false` for a quadratic control point (unchanged from Wave 1 B).
    pub on_curve: bool,
}

/// The kNone-equivalent outline adjustment for one glyph occurrence.
#[derive(Debug, Clone, PartialEq)]
pub struct AdjustedOutline {
    /// Glyph id consumed.
    pub glyph: GlyphId,
    /// `size / upem × scale_x` applied to font units.
    pub scale: f32,
    /// 2-bit packed subpixel phase from Wave 1 D.
    pub packed: u32,
    /// X phase 0..3 (`packed & 3`).
    pub phase_x: u32,
    /// Y phase 0..3 (`(packed >> 18) & 3`).
    pub phase_y: u32,
    /// Phase translation in device px (`phase / 4`, `SkScalerContext.cpp:917-921`).
    pub phase_offset: (f32, f32),
    /// Integer device placement (`floor(mapped)`), the blit origin.
    pub device_origin: (i32, i32),
    /// Points in mask-local device px (y-up), phase already applied.
    pub points: Vec<AdjustedPoint>,
    /// `roundOut` bounds of the scaled + phased font bbox.
    pub bbox: DeviceBBox,
    /// `SaturateGlyphBounds` result.
    pub saturated: SaturatedBBox,
}

/// Map a glyph outline to kNone device-space geometry for one occurrence.
///
/// `spec` is Wave-1 D's [`RoundingSpec`]; it supplies the half-axis sample
/// frequency and the 2-bit ignore masks. For the reference configuration
/// (`is_subpixel = false`) the phase is zero and the only adjustment is the
/// `roundOut` bbox — that is exactly Skia's `kNone` path output.
///
/// The outline points stay fractional (no stem snapping): Skia rasterizes the
/// path with subpixel positioning (`SkScalerContext.cpp:915-922`). The
/// *bounds* are grid-fit with `roundOut` + `int16`/`uint16` saturation
/// (`SkScalerContext.cpp:211-223`).
pub fn adjust_outline<'a>(
    font: &FontRef<'a>,
    gid: GlyphId,
    size: f32,
    scale_x: f32,
    origin_x: f32,
    origin_y: f32,
    spec: RoundingSpec,
) -> Result<AdjustedOutline, ParseError> {
    let outline: Outline = font.glyph_outline(gid)?;
    let upem = font.units_per_em()? as f32;
    let scale = size / upem * scale_x;
    let place: PositionResult = position_path(gid as u32, origin_x, origin_y, spec);
    let phase_x = packed_sub_x(place.packed);
    let phase_y = packed_sub_y(place.packed);
    let phase_offset = (phase_x as f32 / 4.0, phase_y as f32 / 4.0);

    let points = outline
        .contours
        .iter()
        .flat_map(|c| c.points.iter())
        .map(|p| AdjustedPoint {
            x: p.x * scale + phase_offset.0,
            y: p.y * scale + phase_offset.1,
            on_curve: p.on_curve,
        })
        .collect();

    let fb = outline.bbox;
    let device_bbox = BBox {
        x_min: fb.x_min * scale + phase_offset.0,
        y_min: fb.y_min * scale + phase_offset.1,
        x_max: fb.x_max * scale + phase_offset.0,
        y_max: fb.y_max * scale + phase_offset.1,
    };
    let bbox = round_out_bbox(&device_bbox);

    Ok(AdjustedOutline {
        glyph: gid,
        scale,
        packed: place.packed,
        phase_x,
        phase_y,
        phase_offset,
        device_origin: (place.floor_x, place.floor_y),
        points,
        bbox,
        saturated: saturate_bbox(bbox),
    })
}

/// Convenience: reference configuration's rounding spec (no subpixel, no
/// phase) — `rounding_spec(false, AxisAlignment::None)` from Wave 1 D.
#[inline]
pub fn reference_rounding_spec() -> RoundingSpec {
    rounding_spec(false, AxisAlignment::None)
}

// ---------------------------------------------------------------------------
// 4. Advance / LSB grid fitting (spec §2 P19/P21)
// ---------------------------------------------------------------------------

/// Advance result with both the exact unhinted value and the 1-px grid fit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HintedAdvance {
    /// Glyph id consumed.
    pub glyph: GlyphId,
    /// Raw `hmtx` advance in font units.
    pub font_units: i32,
    /// `advance × size / upem × scale_x` (the kNone output).
    pub px_unhinted: f32,
    /// Value actually used: `px_unhinted` for [`Hinting::None`] or when
    /// `linear_metrics` is set, otherwise `grid_fitted as f32`.
    pub px: f32,
    /// `round(px_unhinted)` — the hinted-mode grid fit.
    pub grid_fitted: i32,
}

/// `SkFont::getWidths` / P19 advance grid fitting.
///
/// kNone (the reference config) never snaps: `px == px_unhinted` exactly.
/// With hinting enabled and `linear_metrics == false`, FreeType grid-fits the
/// advance to integer device pixels (`SkScalerContext.h:283`,
/// spec §2 P21). This function does not execute bytecode; on the corpus font
/// the two values are identical because there are no instructions.
pub fn hint_advance<'a>(
    font: &FontRef<'a>,
    gid: GlyphId,
    size: f32,
    scale_x: f32,
    hinting: Hinting,
    linear_metrics: bool,
) -> Result<HintedAdvance, ParseError> {
    let font_units = font.advance(gid)?;
    let px_unhinted = font.advance_px(gid, size, scale_x)?;
    let grid_fitted = skia_round(px_unhinted);
    let snap = hinting != Hinting::None && !linear_metrics;
    Ok(HintedAdvance {
        glyph: gid,
        font_units,
        px_unhinted,
        px: if snap {
            grid_fitted as f32
        } else {
            px_unhinted
        },
        grid_fitted,
    })
}

/// `hmtx` left side bearing scaled to device px (P21).
#[inline]
pub fn lsb_px<'a>(
    font: &FontRef<'a>,
    gid: GlyphId,
    size: f32,
    scale_x: f32,
) -> Result<f32, ParseError> {
    let upem = font.units_per_em()? as f32;
    Ok(font.left_side_bearing(gid)? as f32 * size / upem * scale_x)
}

/// Grid-fit a left side bearing: `round(lsb × size / upem × scale_x)`.
#[inline]
pub fn grid_fit_lsb<'a>(
    font: &FontRef<'a>,
    gid: GlyphId,
    size: f32,
    scale_x: f32,
) -> Result<i32, ParseError> {
    Ok(skia_round(lsb_px(font, gid, size, scale_x)?))
}

/// LSB used by the reference config: unrounded for kNone, integer when hinted.
#[inline]
pub fn hint_lsb<'a>(
    font: &FontRef<'a>,
    gid: GlyphId,
    size: f32,
    scale_x: f32,
    hinting: Hinting,
) -> Result<f32, ParseError> {
    let raw = lsb_px(font, gid, size, scale_x)?;
    Ok(if hinting == Hinting::None {
        raw
    } else {
        skia_round(raw) as f32
    })
}

// ---------------------------------------------------------------------------
// 5. Descriptor / LCD decisions (SkScalerContext.cpp:1162-1202,1266-1298)
// ---------------------------------------------------------------------------

/// Relaxed `fPost2x2` descriptor field (`SkScalerContext.cpp:1225-1239`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Post2x2 {
    /// Column 0, row 0 (scale X when present).
    pub m00: f32,
    /// Column 0, row 1 (skew X).
    pub m01: f32,
    /// Column 1, row 0 (skew Y).
    pub m10: f32,
    /// Column 1, row 1 (scale Y when present).
    pub m11: f32,
    /// `checkPost2x2` — true when the device matrix had scale or affine bits.
    pub check: bool,
}

impl Post2x2 {
    /// Identity matrix: `{1,0,0,1}`, `check = false` (`:1231,1238`).
    #[inline]
    pub const fn identity() -> Self {
        Self {
            m00: 1.0,
            m01: 0.0,
            m10: 0.0,
            m11: 1.0,
            check: false,
        }
    }

    /// `area = (m00 × m11 − m10 × m01) × size²` (`SkScalerContext.cpp:1195-1197`).
    #[inline]
    pub fn area(self, size: f32) -> f32 {
        (self.m00 * self.m11 - self.m10 * self.m01) * size * size
    }
}

/// Build the relaxed matrix components (`SkScalerContext.cpp:1225-1239`).
/// The four components are passed with the matrix type flags already resolved.
pub fn post2x2_from_device_matrix(
    scale_x: f32,
    scale_y: f32,
    skew_x: f32,
    skew_y: f32,
    has_scale: bool,
    has_affine: bool,
) -> Post2x2 {
    let mut p = Post2x2::identity();
    if has_scale {
        p.m00 = sk_relax(scale_x);
        p.m11 = sk_relax(scale_y);
        p.check = true;
    }
    if has_affine {
        p.m01 = sk_relax(skew_x);
        p.m10 = sk_relax(skew_y);
        p.check = true;
    }
    p
}

/// `too_big_for_lcd` (`SkScalerContext.cpp:1193-1202`), vector V17.
#[inline]
pub fn too_big_for_lcd(post: Post2x2, size: f32) -> bool {
    if post.check {
        post.area(size) > SK_MAX_SIZE_FOR_LCDTEXT * SK_MAX_SIZE_FOR_LCDTEXT
    } else {
        size > SK_MAX_SIZE_FOR_LCDTEXT
    }
}

/// Resolved mask format + descriptor flags for one text size (`P06`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaskOptions {
    /// Effective mask format after the LCD cap and pixel geometry.
    pub mode: MaskMode,
    /// Descriptor flags touched by the decision (BGR / vertical / A8-from-LCD).
    pub flags: u16,
    /// `too_big_for_lcd` result.
    pub too_big: bool,
    /// `post2x2 × size²` (0 for an identity matrix).
    pub area: f32,
}

/// `compute_mask_format` + `too_big_for_lcd` + pixel-geometry switch
/// (`SkScalerContext.cpp:1172-1202,1266-1298`, O11/O12/O13, V17).
///
/// Reuses Wave-1 D's `compute_mask_mode` for the identity-matrix branch; the
/// `checkPost2x2` branch applies the same A8 fallback using the relaxed area.
pub fn mask_options_for_size(
    requested: MaskMode,
    size: f32,
    geometry: PixelGeometry,
    post: Post2x2,
) -> MaskOptions {
    let area = if post.check { post.area(size) } else { 0.0 };
    let too_big = too_big_for_lcd(post, size);
    if !post.check {
        // Delegate to Wave-1 Package D; do not duplicate the LCD cap logic.
        let (mode, flag) = compute_mask_mode(requested, size, geometry.is_known());
        return MaskOptions {
            mode,
            flags: flag,
            too_big,
            area: 0.0,
        };
    }
    let lcd = matches!(requested, MaskMode::LcdRgb | MaskMode::LcdBgr);
    if lcd && (too_big || !geometry.is_known()) {
        return MaskOptions {
            mode: MaskMode::Coverage,
            flags: GEN_A8_FROM_LCD_FLAG,
            too_big,
            area,
        };
    }
    let flags = match geometry {
        PixelGeometry::BgrH => FLAG_LCD_BGR_ORDER,
        PixelGeometry::RgbV => FLAG_LCD_VERTICAL,
        PixelGeometry::BgrV => FLAG_LCD_BGR_ORDER | FLAG_LCD_VERTICAL,
        PixelGeometry::RgbH | PixelGeometry::Unknown => 0,
    };
    MaskOptions {
        mode: requested,
        flags,
        too_big,
        area,
    }
}

/// `ShouldDrawAsPath` (`SkStrikeSpec.cpp:101-127`), vector V18.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMatrix {
    /// `[MScaleX]` — `size × scaleX`.
    pub scale_x: f32,
    /// `[MSkewX]` — `size × skewX`.
    pub skew_x: f32,
    /// `[MSkewY]`.
    pub skew_y: f32,
    /// `[MScaleY]` — `size`.
    pub scale_y: f32,
}

/// `SkStrikeSpec::ShouldDrawAsPath`: hairline, perspective, or
/// `max(d(ScaleX,SkewY), d(SkewX,ScaleY)) > 256²`.
pub fn should_draw_as_path(
    style: PaintStyle,
    stroke_width: f32,
    perspective: bool,
    m: TextMatrix,
) -> bool {
    if style == PaintStyle::Stroke && stroke_width == 0.0 {
        return true;
    }
    if perspective {
        return true;
    }
    const MAX_SIZE_SQUARED: f32 = 256.0 * 256.0;
    let d_x = m.scale_x * m.scale_x + m.skew_y * m.skew_y;
    let d_y = m.skew_x * m.skew_x + m.scale_y * m.scale_y;
    d_x > MAX_SIZE_SQUARED || d_y > MAX_SIZE_SQUARED
}

/// `SkFont::setupForAsPaths` (`SkFont.cpp:148-166`, V39).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathSetup {
    /// `SkFontPriv::kCanonicalTextSizeForPaths = 64` (`SkFontPriv.h:37`).
    pub canonical_size: u16,
    /// `old_size / canonical_size`, the strike-to-source scale.
    pub scale: f32,
    /// Always [`Hinting::None`] (`:153`).
    pub hinting: Hinting,
    /// Always `true` (`:152`).
    pub subpixel: bool,
    /// True when LCD edging was downgraded to AA (`:155-157`).
    pub lcd_downgraded: bool,
}

/// Canonicalize a font for path-mode rasterization.
pub fn setup_for_as_paths(size: f32, lcd_edging: bool) -> PathSetup {
    const CANONICAL: u16 = 64;
    PathSetup {
        canonical_size: CANONICAL,
        scale: size / CANONICAL as f32,
        hinting: Hinting::None,
        subpixel: true,
        lcd_downgraded: lcd_edging,
    }
}

// ---------------------------------------------------------------------------
// 6. Font metrics (spec §2 P21, V38)
// ---------------------------------------------------------------------------

/// Font-level metrics with `SkFont::getMetrics` line height (`SkFont.cpp:337`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HintedMetrics {
    /// Unmodified Wave-1 B metrics (our y-up convention).
    pub metrics: FontMetrics,
    /// `fDescent − fAscent + fLeading` (`SkFont.cpp:337`).
    pub line_height: f32,
    /// The hinting mode used; kNone does not snap font-level metrics.
    pub hinting: Hinting,
}

/// `font.metrics(size)` with the kNone guarantee: no snapping at font level.
///
/// Font metrics are *not* grid-fit by `SkFont::getMetrics` — they come from the
/// strike and are only scaled by `strikeToSourceScale`
/// (`SkFont.cpp:322-338`, `SkFontPriv.cpp:342-358`). Glyph bboxes/advances are
/// the grid-fit quantities (§3 above). For kNone we therefore return Wave-1 B's
/// metrics byte-for-byte, which is V38's exact expectation.
pub fn hint_metrics<'a>(
    font: &FontRef<'a>,
    size: f32,
    hinting: Hinting,
) -> Result<HintedMetrics, ParseError> {
    let metrics = font.metrics(size)?;
    Ok(HintedMetrics {
        metrics,
        line_height: metrics.line_height(),
        hinting,
    })
}

// ---------------------------------------------------------------------------
// 7. Vectors (spec §5.1) — exact fixed inputs / expected outputs
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::gpu_oracle::packed_glyph_id;
    use super::super::sfnt::{BBox, TableTag};
    use super::*;

    // ---- minimal synthetic SFNT (spec §3.0; mirrors Wave-1 B's fixture) ----

    #[derive(Clone)]
    struct Table {
        tag: TableTag,
        data: Vec<u8>,
    }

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

    fn sfnt(tables: &[Table]) -> Vec<u8> {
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
        put_u16(&mut t, 18, 1000); // unitsPerEm
        put_i16(&mut t, 50, 0); // short loca
        t
    }

    fn hhea() -> Vec<u8> {
        let mut t = vec![0u8; 36];
        put_u32(&mut t, 0, 0x0001_0000);
        put_i16(&mut t, 4, 800);
        put_i16(&mut t, 6, -200);
        put_i16(&mut t, 8, 100);
        put_u16(&mut t, 34, 14); // numberOfHMetrics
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

    /// gid 1 = one 4-point rectangle from (0,0) to (100,100); others empty.
    fn glyf_loca() -> (Vec<u8>, Vec<u8>) {
        let mut glyph = Vec::new();
        push_u16(&mut glyph, 1); // one contour
        push_i16(&mut glyph, 0); // xMin
        push_i16(&mut glyph, 0); // yMin
        push_i16(&mut glyph, 100); // xMax
        push_i16(&mut glyph, 100); // yMax
        push_u16(&mut glyph, 3); // endPt
        push_u16(&mut glyph, 0); // instruction length: zero
        glyph.extend_from_slice(&[0x31, 0x33, 0x35, 0x23]); // on-curve flags
        glyph.extend_from_slice(&[100, 100, 100, 100]); // x deltas
        glyph.extend_from_slice(&[0, 0, 0, 0]); // y deltas
        let glyf = glyph.clone();
        let mut loca = Vec::new();
        push_u16(&mut loca, 0);
        push_u16(&mut loca, 0);
        push_u16(&mut loca, (glyph.len() / 2) as u16);
        for _ in 2..14 {
            push_u16(&mut loca, (glyph.len() / 2) as u16);
        }
        (loca, glyf)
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
        put_u32(&mut t, 8, (-100i32 << 16) as u32); // underlinePosition
        put_u32(&mut t, 12, (50i32 << 16) as u32); // underlineThickness
        t
    }

    fn synthetic_font() -> Vec<u8> {
        let (loca, glyf) = glyf_loca();
        sfnt(&[
            Table {
                tag: TableTag::HEAD,
                data: head(),
            },
            Table {
                tag: TableTag::HHEA,
                data: hhea(),
            },
            Table {
                tag: TableTag::HMTX,
                data: hmtx(),
            },
            Table {
                tag: TableTag::MAXP,
                data: maxp(),
            },
            Table {
                tag: TableTag::GLYF,
                data: glyf,
            },
            Table {
                tag: TableTag::LOCA,
                data: loca,
            },
            Table {
                tag: TableTag::OS2,
                data: os2(),
            },
            Table {
                tag: TableTag::POST,
                data: post(),
            },
        ])
    }

    // ---- V14 / V15 / V16 (2-bit phase + rounding spec) ----

    #[test]
    fn v14_phase_pack() {
        let packed = pack_id_sk_point(0x1234, 1.25, 2.75, 3, 3 << SUB_Y_SHIFT);
        assert_eq!(packed, 0x0C_48_D1);
        assert_eq!(packed_sub_x(packed), 1);
        assert_eq!(packed_sub_y(packed), 3);
        assert_eq!(packed_glyph_id(packed), 0x1234);
    }

    #[test]
    fn v15_rounding_spec() {
        let n = rounding_spec(false, AxisAlignment::None);
        assert_eq!((n.half_x, n.half_y), (0.5, 0.5));
        assert_eq!((n.ignore_x, n.ignore_y), (0, 0));
        let x = rounding_spec(true, AxisAlignment::X);
        assert_eq!((x.half_x, x.half_y), (0.125, 0.5));
        assert_eq!((x.ignore_x, x.ignore_y), (3, 0));
        let y = rounding_spec(true, AxisAlignment::Y);
        assert_eq!((y.half_x, y.half_y), (0.5, 0.125));
        assert_eq!((y.ignore_x, y.ignore_y), (0, 3 << SUB_Y_SHIFT));
        let s = rounding_spec(true, AxisAlignment::None);
        assert_eq!((s.half_x, s.half_y), (0.125, 0.125));
        assert_eq!((s.ignore_x, s.ignore_y), (3, 3 << SUB_Y_SHIFT));
    }

    #[test]
    fn v16_position_path() {
        let a = position_path(0, 1.25, 2.75, rounding_spec(false, AxisAlignment::None));
        assert_eq!((a.floor_x, a.floor_y), (1, 3));
        assert_eq!((packed_sub_x(a.packed), packed_sub_y(a.packed)), (0, 0));
        let b = position_path(0, 1.25, 2.75, rounding_spec(true, AxisAlignment::None));
        assert_eq!((b.floor_x, b.floor_y), (1, 2));
        assert_eq!(b.packed, 0x0C_00_01);
        assert_eq!((packed_sub_x(b.packed), packed_sub_y(b.packed)), (1, 3));
    }

    // ---- V17 (sk_relax + LCD cap) ----

    #[test]
    fn v17_relax_and_lcd_cap() {
        assert_eq!(sk_relax(12.3), 12.2998046875);
        let ident = Post2x2::identity();
        assert!(!too_big_for_lcd(ident, 48.0));
        assert!(too_big_for_lcd(ident, 49.0));
        let ok = mask_options_for_size(MaskMode::LcdRgb, 48.0, PixelGeometry::RgbH, ident);
        assert_eq!(ok.mode, MaskMode::LcdRgb);
        assert_eq!(ok.flags, 0);
        let capped = mask_options_for_size(MaskMode::LcdRgb, 49.0, PixelGeometry::RgbH, ident);
        assert_eq!(capped.mode, MaskMode::Coverage);
        assert_eq!(capped.flags, GEN_A8_FROM_LCD_FLAG);
        assert_eq!(capped.flags, 0x0800);
        let unknown = mask_options_for_size(MaskMode::LcdRgb, 16.0, PixelGeometry::Unknown, ident);
        assert_eq!(unknown.mode, MaskMode::Coverage);
        assert_eq!(unknown.flags, GEN_A8_FROM_LCD_FLAG);
    }

    #[test]
    fn v17b_relaxed_post2x2_area_cap() {
        // A 2× scale at 25 px: area = 4 × 625 = 2500 > 48² = 2304.
        let p = post2x2_from_device_matrix(2.0, 2.0, 0.0, 0.0, true, false);
        assert_eq!(p.m00, 2.0);
        assert_eq!(p.m11, 2.0);
        assert!(p.check);
        assert_eq!(p.area(25.0), 2500.0);
        let capped = mask_options_for_size(MaskMode::LcdRgb, 25.0, PixelGeometry::RgbH, p);
        assert!(capped.too_big);
        assert_eq!(capped.mode, MaskMode::Coverage);
        assert_eq!(capped.flags, GEN_A8_FROM_LCD_FLAG);
        // Same scale at 20 px: area = 1600 <= 2304 → LCD kept, BGR_V flags.
        let p2 = post2x2_from_device_matrix(2.0, 2.0, 0.0, 0.0, true, false);
        let ok = mask_options_for_size(MaskMode::LcdRgb, 20.0, PixelGeometry::BgrV, p2);
        assert!(!ok.too_big);
        assert_eq!(ok.mode, MaskMode::LcdRgb);
        assert_eq!(ok.flags, FLAG_LCD_BGR_ORDER | FLAG_LCD_VERTICAL);
    }

    // ---- V18 (path fallback) ----

    #[test]
    fn v18_path_fallback() {
        let m = TextMatrix {
            scale_x: 17.0 * 1.0,
            skew_x: 0.0,
            skew_y: 0.0,
            scale_y: 17.0,
        };
        assert!(!should_draw_as_path(PaintStyle::Fill, -1.0, false, m)); // 289 < 65536
        assert!(should_draw_as_path(PaintStyle::Fill, -1.0, true, m)); // perspective
        assert!(should_draw_as_path(PaintStyle::Stroke, 0.0, false, m)); // hairline
        let huge = TextMatrix {
            scale_x: 257.0,
            skew_x: 0.0,
            skew_y: 0.0,
            scale_y: 257.0,
        };
        assert!(should_draw_as_path(PaintStyle::Fill, -1.0, false, huge)); // 66049 > 65536
    }

    // ---- V32 / hinted+unhinted advance and LSB ----

    #[test]
    fn advance_unhinted_and_grid_fit() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        let a1 = hint_advance(&font, 1, 10.0, 1.0, Hinting::None, false).unwrap();
        assert_eq!(a1.font_units, 600);
        assert_eq!(a1.px_unhinted, 6.0);
        assert_eq!(a1.px, 6.0);
        assert_eq!(a1.grid_fitted, 6);
        let a2 = hint_advance(&font, 2, 10.0, 1.0, Hinting::None, false).unwrap();
        assert_eq!(a2.px_unhinted, 5.0);
        assert_eq!(a2.px, 5.0);
        // 500 units at 15 px = 7.5 px: kNone keeps 7.5; hinted grid-fits to 8.
        let fraction = hint_advance(&font, 2, 15.0, 1.0, Hinting::None, false).unwrap();
        assert_eq!(fraction.px, 7.5);
        let snapped = hint_advance(&font, 2, 15.0, 1.0, Hinting::Normal, false).unwrap();
        assert_eq!(snapped.grid_fitted, 8);
        assert_eq!(snapped.px, 8.0);
        let linear = hint_advance(&font, 2, 15.0, 1.0, Hinting::Normal, true).unwrap();
        assert_eq!(linear.px, 7.5); // linearMetrics keeps fractional advance
                                    // LSB is zero in this fixture, both unhinted and grid-fit.
        assert_eq!(lsb_px(&font, 1, 10.0, 1.0).unwrap(), 0.0);
        assert_eq!(grid_fit_lsb(&font, 1, 10.0, 1.0).unwrap(), 0);
        assert_eq!(hint_lsb(&font, 1, 10.0, 1.0, Hinting::None).unwrap(), 0.0);
    }

    // ---- bbox grid-fit + 2-bit phase ----

    #[test]
    fn bbox_round_out_and_saturation() {
        let b = BBox {
            x_min: -3.2,
            y_min: 1.1,
            x_max: 9.9,
            y_max: 12.0,
        };
        let r = round_out_bbox(&b);
        assert_eq!(
            r,
            DeviceBBox {
                left: -4,
                top: 1,
                right: 10,
                bottom: 12
            }
        );
        assert_eq!(r.width(), 14);
        assert_eq!(r.height(), 11);
        let s = saturate_bbox(r);
        assert_eq!(
            s,
            SaturatedBBox {
                left: -4,
                top: 1,
                width: 14,
                height: 11
            }
        );
        let huge = saturate_bbox(DeviceBBox {
            left: i32::MIN,
            top: i32::MAX,
            right: i32::MAX,
            bottom: i32::MIN,
        });
        assert_eq!(huge.left, i16::MIN);
        assert_eq!(huge.top, i16::MAX);
        assert_eq!(huge.width, u16::MAX); // i32::MAX - i32::MIN saturates
        assert_eq!(huge.height, 0); // negative height saturates to u16 0
        let out = outset_bbox(round_out_bbox(&b), bbox_outset(true, false, false));
        assert_eq!(out.left, -5);
        assert_eq!(out.right, 11);
        assert_eq!(out.top, 1);
        assert_eq!(out.bottom, 12);
        let y_down = r.to_skia_y_down();
        assert_eq!(
            y_down,
            DeviceBBox {
                left: -4,
                top: -12,
                right: 10,
                bottom: -1
            }
        );
    }

    #[test]
    fn outline_bbox_without_phase() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        let spec = reference_rounding_spec();
        assert_eq!((spec.half_x, spec.half_y), (0.5, 0.5));
        let a = adjust_outline(&font, 1, 10.0, 1.0, 0.25, 0.75, spec).unwrap();
        assert_eq!(a.scale, 0.01);
        assert_eq!(a.phase_x, 0);
        assert_eq!(a.phase_y, 0);
        assert_eq!(a.phase_offset, (0.0, 0.0));
        assert_eq!(a.device_origin, (0, 1)); // (0.25+0.5, 0.75+0.5) floored
        assert_eq!(
            a.bbox,
            DeviceBBox {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1
            }
        );
        assert_eq!(
            a.saturated,
            SaturatedBBox {
                left: 0,
                top: 0,
                width: 1,
                height: 1
            }
        );
        assert_eq!(a.points.len(), 4); // rectangle's four on-curve points
    }

    #[test]
    fn outline_bbox_with_2bit_phase() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        let spec = rounding_spec(true, AxisAlignment::None);
        let a = adjust_outline(&font, 1, 10.0, 1.0, 0.25, 0.75, spec).unwrap();
        assert_eq!(a.phase_x, 1);
        assert_eq!(a.phase_y, 3);
        assert_eq!(a.phase_offset, (0.25, 0.75));
        // (0,0)..(100,100) × 0.01 + (0.25,0.75) = (0.25,0.75)..(1.25,1.75)
        // roundOut → (0,0)..(2,2).
        assert_eq!(
            a.bbox,
            DeviceBBox {
                left: 0,
                top: 0,
                right: 2,
                bottom: 2
            }
        );
        assert_eq!(a.saturated.width, 2);
        assert_eq!(a.saturated.height, 2);
    }

    // ---- V38 / V39 (metrics + canonical path size) ----

    #[test]
    fn v38_metrics_exact() {
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        let h = hint_metrics(&font, 10.0, Hinting::None).unwrap();
        // Skia (y-down): fAscent=-8, fDescent=+2, fLeading=1,
        // fXHeight=-5, fCapHeight=-7, underline=-1/0.5, strikeout=+3/0.5.
        assert_eq!(h.metrics.skia_ascent(), -8.0);
        assert_eq!(h.metrics.skia_descent(), 2.0);
        assert_eq!(h.metrics.leading, 1.0);
        assert_eq!(h.metrics.x_height, 5.0);
        assert_eq!(h.metrics.cap_height, 7.0);
        assert_eq!(h.metrics.underline_position, -1.0);
        assert_eq!(h.metrics.underline_thickness, 0.5);
        assert_eq!(h.metrics.strikeout_position, 3.0);
        assert_eq!(h.metrics.strikeout_thickness, 0.5);
        assert_eq!(h.line_height, 11.0); // 2 - (-8) + 1
        assert_eq!(h.hinting, Hinting::None);
    }

    #[test]
    fn v39_canonical_path_size() {
        let p = setup_for_as_paths(16.0, true);
        assert_eq!(p.canonical_size, 64);
        assert_eq!(p.scale, 0.25);
        assert_eq!(p.hinting, Hinting::None);
        assert!(p.subpixel);
        assert!(p.lcd_downgraded);
        let bytes = synthetic_font();
        let font = FontRef::new(&bytes).unwrap();
        // Metrics at 64 px scaled by 0.25 are identical to metrics at 16 px.
        let at_16 = hint_metrics(&font, 16.0, Hinting::None).unwrap();
        let at_64 = hint_metrics(&font, 64.0, Hinting::None).unwrap();
        assert!((at_64.metrics.ascent * p.scale - at_16.metrics.ascent).abs() <= 1e-4);
        assert!((at_64.metrics.descent * p.scale - at_16.metrics.descent).abs() <= 1e-4);
        assert_eq!(at_64.hinting, Hinting::None);
    }

    // ---- descriptor flags ----

    #[test]
    fn descriptor_flag_packing() {
        let f = descriptor_flags(
            Hinting::None,
            false,
            true,
            false,
            false,
            false,
            false,
            false,
        );
        assert_eq!(f, FLAG_BASELINE_SNAP);
        let f = descriptor_flags(Hinting::Normal, true, true, true, true, true, true, true);
        assert_eq!(f & HINTING_MASK, Hinting::Normal.bits());
        assert_eq!(
            f & (FLAG_SUBPIXEL_POSITIONING | FLAG_LINEAR_METRICS | FLAG_FORCE_AUTOHINT),
            FLAG_SUBPIXEL_POSITIONING | FLAG_LINEAR_METRICS | FLAG_FORCE_AUTOHINT
        );
        assert_eq!(Hinting::Full.bits(), 0x0180);
    }
}
