//! Skia 1:1 A8 / LCD16 coverage mask rasterizer (pure Rust, zero dependencies, no unsafe).
//!
//! This module is a **new, isolated** file. It is intentionally not wired into `mod.rs` /
//! `lib.rs` by this package; the integrator owns that one-line hook. It changes no shader,
//! no DXBC, no existing text module.
//!
//! # What is implemented, and where Skia does it
//!
//! All `E:\example\skia\src\core\...` citations below are to the real sparse Skia checkout
//! (the `E:\example\chromium\skia` tree is glue-only and has no `src/core`).
//!
//! | Concern | Skia source | Function here |
//! |---|---|---|
//! | integer `div255` | `SkBlitter_A8.cpp:105-108` | [`div255`] |
//! | `u8_lerp` / A8 src-over | `SkBlitter_A8.cpp:110-116` | [`u8_lerp`], [`src_over_u8`] |
//! | `sk_t_scale255<N>` | `SkMaskGamma.h:64-83` | [`scale255`] |
//! | canonical colour (3 bits) | `SkMaskGamma.h:129-134` | [`canonical_color`] |
//! | BT.709 luminance `(r54+g183+b19)>>8` | `SkColorData.h:121-129` | [`compute_luminance`] |
//! | sRGB transfer functions | `SkMaskGamma.cpp:37-57` | [`srgb_to_linear`], [`linear_to_srgb`] |
//! | contrast / gamma quantization | `SkScalerContext.h:89-102` | `internal_*` / `external_*` |
//! | `apply_contrast` | `SkMaskGamma.cpp:74-76` | [`apply_contrast`] |
//! | correcting LUT (both branches) | `SkMaskGamma.cpp:78-128` | [`build_correcting_lut`] |
//! | 8 tables x 256, preBlend indexing | `SkMaskGamma.h:117-126,173-176,229-246` | [`GammaTables`], [`PreBlend`] |
//! | 12-tap FIR coefficients + sliding loop | `SkScalerContext.cpp:352-447` | [`FIR_R`], [`pack_4x_h_to_channels`] |
//! | 3x / 5-tap FIR | `SkScalerContext.cpp:449-531` | [`FIR_3X`], [`pack_3x_h_to_channels`] |
//! | `SkPack888ToRGB16` (5-6-5) | `SkColorData.h:24-38,330-334` | [`pack_888_to_rgb16`] |
//! | A8-from-LCD average + LUT order | `SkScalerContext.cpp:430-443` | [`pack_4x_h_to_channels`] |
//! | `applyLUTToA8Mask` | `SkScalerContext.cpp:316-326` | [`apply_lut_to_a8`] |
//! | BW packing MSB-first | `SkScalerContext.cpp:534-578` | [`pack_a8_to_a1`] |
//! | 4x horizontal supersample matrix | `SkScalerContext.cpp:618-640` | [`rasterize_4x_a8_fixed`] |
//! | analytic AA area -> alpha | `SkScan_AAAPath.cpp:561-602` | [`rasterize_a8_fixed`] |
//! | Skia approximate trapezoid alphas (opt-in) | `SkScan_AAAPath.cpp:562-668,833-974` | [`CoverageMode::SkiaTrapezoid`], [`rasterize_a8_fixed_with_mode`] |
//! | packed glyph id + 2-bit phase | `SkGlyph.h:44-73,141-210` | [`PackedGlyphId`] |
//! | phase rounding spec | `SkGlyph.cpp:693-731` | [`RoundingSpec`] |
//! | LCD dst-dependent alpha / blend | `SkBlitter_ARGB32.cpp:36-124` | [`blend_lcd16`], [`blend_lcd16_opaque`] |
//!
//! # LUT dependency (Wave-1 Package A)
//!
//! At the time of writing no Package A gamma module exists in `src/`, so
//! [`GammaTables`] is implemented locally with the byte-exact formulas of
//! `SkMaskGamma.cpp`. When the integrator wires Package A, replace the construction
//! sites with that module's `GammaTables` and **delete the local copy**; do not keep
//! two LUT implementations. The local API mirrors the spec names (`build_lut`,
//! `preBlend`, `isApplicable`) precisely so the swap is mechanical.
//!
//! # Fixed-point convention
//!
//! Coverage geometry uses 16.16 fixed point (`Fixed = i64`, `FIXED_ONE = 65536`).
//! A cell's coverage is the exact clipped polygon area (i128 shoelace) converted with
//! Skia's `fixed_to_alpha` (`SkScan_AAAPath.cpp:599-602`): `round(255 * area)`.
//! For axis-aligned synthetic polygons this is *bit-exact*; sloped edges stay inside
//! the acceptance band of 1/255 (`SKIA_TEXT_1TO1_SPEC.md` section 5.3).
//!
//! Skia's shipped path does **not** use that exact area: `BlitTrapezoidRow`
//! (`SkScan_AAAPath.cpp:833-974`) converts each trapezoid to an 8-bit alpha with
//! coarse integer approximations (`:562-668`). [`CoverageMode::SkiaTrapezoid`]
//! reproduces those formulas as an **opt-in** integration mode. The default
//! [`CoverageMode::ExactArea`] path keeps every previously pinned byte unchanged.

#![forbid(unsafe_code)]

use core::ops::Range;

// ---------------------------------------------------------------------------
// 1. Integer primitives (Skia integer/blitter layer)
// ---------------------------------------------------------------------------

/// `div255(prod) = (prod + 128) * 257 >> 16` — `SkBlitter_A8.cpp:105-108`.
/// Exact for `prod <= 255*255` (the `u32` intermediate cannot overflow).
#[inline]
pub const fn div255(prod: u32) -> u8 {
    (((prod + 128) * 257) >> 16) as u8
}

/// `u8_lerp(a,b,t)` — `SkBlitter_A8.cpp:110-112`.
#[inline]
pub const fn u8_lerp(a: u8, b: u8, t: u8) -> u8 {
    div255((255 - t as u32) * a as u32 + t as u32 * b as u32)
}

/// A8 source-over — `srcover_p` at `SkBlitter_A8.cpp:116`.
#[inline]
pub const fn src_over_u8(src: u8, dst: u8) -> u8 {
    src + div255((255 - src as u32) * dst as u32)
}

/// `SkAlpha255To256(a) = a + 1` — `SkColorPriv.h:29-34`.
#[inline]
pub const fn alpha255_to_256(a: u8) -> u32 {
    a as u32 + 1
}

/// `upscale_31_to_32` — `SkBlitter_ARGB32.cpp:36-39`. Input is a 5-bit mask.
#[inline]
pub const fn upscale_31_to_32(value: u32) -> u32 {
    debug_assert!(value <= 31);
    value + (value >> 4)
}

/// `blend_32(src,dst,scale) = dst + ((src-dst)*scale >> 5)` —
/// `SkBlitter_ARGB32.cpp:41-46`. `scale` is a 6-bit value in `[0,32]`.
#[inline]
pub const fn blend_32(src: u8, dst: u8, scale: u32) -> u8 {
    debug_assert!(scale <= 32);
    let v = dst as i32 + (((src as i32 - dst as i32) * scale as i32) >> 5);
    v as u8
}

// ---------------------------------------------------------------------------
// 2. Colour canonicalization and the correcting LUT (SkMaskGamma)
// ---------------------------------------------------------------------------

/// `sk_t_scale255<N>` — `SkMaskGamma.h:64-83`. `N` in `1..=8`.
#[inline]
pub const fn scale255(bits: u32, base: u8) -> u8 {
    match bits {
        1 => base.wrapping_mul(0xFF),
        2 => base.wrapping_mul(0x55),
        4 => base.wrapping_mul(0x11),
        8 => base,
        _ => {
            debug_assert!(bits > 0 && bits < 8);
            let b = (base as u32) << (8 - bits);
            let mut lum = b;
            let mut i = bits;
            while i < 8 {
                lum |= b >> i;
                i += bits;
            }
            lum as u8
        }
    }
}

/// Canonicalize an RGB colour to `SkTMaskGamma<3,3,3>` precision —
/// `SkMaskGamma.h:129-134` (`SkColorSetRGB(scale255<3>(r>>5), ...)`).
#[inline]
pub const fn canonical_color(rgb: [u8; 3]) -> [u8; 3] {
    [
        scale255(3, rgb[0] >> 5),
        scale255(3, rgb[1] >> 5),
        scale255(3, rgb[2] >> 5),
    ]
}

/// BT.709 luminance in 1.8 fixed point — `SkColorData.h:121-129`.
#[inline]
pub const fn compute_luminance(rgb: [u8; 3]) -> u8 {
    ((rgb[0] as u32 * 54 + rgb[1] as u32 * 183 + rgb[2] as u32 * 19) >> 8) as u8
}

/// sRGB -> linear — `SkSRGBColorSpaceLuminance::toLuma`, `SkMaskGamma.cpp:37-47`.
#[inline]
pub fn srgb_to_linear(luminance: f32) -> f32 {
    if luminance <= 0.04045 {
        luminance / 12.92
    } else {
        ((luminance + 0.055) / 1.055).powf(2.4)
    }
}

/// linear -> sRGB — `SkSRGBColorSpaceLuminance::fromLuma`, `SkMaskGamma.cpp:48-57`.
#[inline]
pub fn linear_to_srgb(luma: f32) -> f32 {
    if luma <= 0.0031308 {
        luma * 12.92
    } else {
        1.055 * luma.powf(1.0 / 2.4) - 0.055
    }
}

/// `apply_contrast(srca, contrast) = srca + (1-srca)*contrast*srca` —
/// `SkMaskGamma.cpp:74-76`. No clamp inside; the caller rounds once at table write.
#[inline]
pub fn apply_contrast(srca: f32, contrast: f32) -> f32 {
    srca + (1.0 - srca) * contrast * srca
}

/// `ExternalContrastFromInternal(c) = c / 255` — `SkScalerContext.h:96-98`.
/// This is what Skia actually passes to `SkTMaskGamma` (`SkScalerContext.cpp:149-157`).
#[inline]
pub const fn external_contrast_from_internal(c: u8) -> f32 {
    c as f32 / 255.0
}

/// `InternalContrastFromExternal(c) = u8(c*255 + 0.5)` — `SkScalerContext.h:99-102`.
#[inline]
pub const fn internal_contrast_from_external(c: f32) -> u8 {
    (c * 255.0 + 0.5) as u8
}

/// `ExternalGammaFromInternal(g) = g / 64` — `SkScalerContext.h:89-91`.
#[inline]
pub const fn external_gamma_from_internal(g: u8) -> f32 {
    g as f32 / 64.0
}

/// `InternalGammaFromExternal(g) = u8(g*64)` — `SkScalerContext.h:92-95`.
#[inline]
pub const fn internal_gamma_from_external(g: f32) -> u8 {
    (g * 64.0) as u8
}

/// Skia's `sk_float_round2int` for non-negative floats: `floor(x+0.5)`.
#[inline]
fn round2int(x: f32) -> i32 {
    (x + 0.5).floor() as i32
}

/// `SkTMaskGamma_build_correcting_lut` — `SkMaskGamma.cpp:78-128`, byte-for-byte.
///
/// The `ii / 255.0f` accumulator (never `+= 1/255`) is part of the contract: it makes
/// `table[255] == 0xFF` (crbug 146466). `dst = 1 - src` is the "psychovisual inverse"
/// guess; `adjustedContrast = contrast * linDst` is the taper from `:92`.
pub fn build_correcting_lut(src_i: u8, contrast: f32, gamma: f32) -> [u8; 256] {
    let src = src_i as f32 / 255.0;
    let lin_src = if gamma == 0.0 {
        srgb_to_linear(src)
    } else if gamma == 1.0 {
        src
    } else {
        src.powf(gamma)
    };
    let dst = 1.0 - src;
    let lin_dst = if gamma == 0.0 {
        srgb_to_linear(dst)
    } else if gamma == 1.0 {
        dst
    } else {
        dst.powf(gamma)
    };
    let adjusted_contrast = contrast * lin_dst;
    let mut table = [0u8; 256];

    if (src - dst).abs() < (1.0 / 256.0) {
        // SkMaskGamma.cpp:96-103 — discontinuity guard (dead for integer srcI but kept).
        let mut ii = 0.0f32;
        for slot in table.iter_mut() {
            let srca = apply_contrast(ii / 255.0, adjusted_contrast);
            *slot = round2int(255.0 * srca).clamp(0, 255) as u8;
            ii += 1.0;
        }
    } else {
        // SkMaskGamma.cpp:104-126.
        let mut ii = 0.0f32;
        for slot in table.iter_mut() {
            let srca = apply_contrast(ii / 255.0, adjusted_contrast);
            let dsta = 1.0 - srca;
            let lin_out = lin_src * srca + dsta * lin_dst;
            let out = if gamma == 0.0 {
                linear_to_srgb(lin_out)
            } else if gamma == 1.0 {
                lin_out
            } else {
                lin_out.powf(1.0 / gamma)
            };
            let result = (out - dst) / (src - dst);
            *slot = round2int(255.0 * result).clamp(0, 255) as u8;
            ii += 1.0;
        }
    }
    table
}

/// `SkTMaskGamma<3,3,3>`: 8 tables x 256 bytes — `SkScalerContext.h:47-52`,
/// `SkMaskGamma.h:117-126,173-176`.
pub const LUM_BITS: u32 = 3;
pub const NUM_TABLES: usize = 1 << LUM_BITS;
pub const TABLE_WIDTH: usize = 256;

/// The 2048-byte flattened table set plus linear/applicable state.
/// This is the local stand-in for Wave-1 Package A's gamma module (see module docs).
#[derive(Clone)]
pub struct GammaTables {
    tables: [[u8; TABLE_WIDTH]; NUM_TABLES],
    applicable: bool,
    contrast: u8,
    gamma: u8,
}

impl GammaTables {
    /// Build from **external** contrast/gamma exactly as
    /// `SkScalerContextRec::CachedMaskGamma` does: quantize to u8, then dequantize
    /// (`SkScalerContext.h:89-102`, `SkScalerContext.cpp:137-162`).
    pub fn new(contrast: f32, gamma: f32) -> Self {
        let c = internal_contrast_from_external(contrast);
        let g = internal_gamma_from_external(gamma);
        Self::from_internal(c, g)
    }

    /// Build from already-quantized values (`fContrast`, `fDeviceGamma`).
    pub fn from_internal(contrast: u8, gamma: u8) -> Self {
        let c = external_contrast_from_internal(contrast);
        let g = external_gamma_from_internal(gamma);
        // SkScalerContext.cpp:140-144: contrast0 == contrast && gamma1 == gamma -> linear.
        let applicable = !(contrast == internal_contrast_from_external(0.0)
            && gamma == internal_gamma_from_external(1.0));
        let mut tables = [[0u8; TABLE_WIDTH]; NUM_TABLES];
        if applicable {
            for (i, table) in tables.iter_mut().enumerate() {
                let lum = scale255(LUM_BITS, i as u8);
                *table = build_correcting_lut(lum, c, g);
            }
        }
        Self {
            tables,
            applicable,
            contrast,
            gamma,
        }
    }

    /// The static linear gamma (`SkScalerContext.cpp:123-126`): identity LUT,
    /// `preBlend` not applicable.
    pub fn linear() -> Self {
        let mut tables = [[0u8; TABLE_WIDTH]; NUM_TABLES];
        for table in tables.iter_mut() {
            for (i, slot) in table.iter_mut().enumerate() {
                *slot = i as u8;
            }
        }
        Self {
            tables,
            applicable: false,
            contrast: internal_contrast_from_external(0.0),
            gamma: internal_gamma_from_external(1.0),
        }
    }

    /// `isLinear()` / `isApplicable()` — `SkMaskGamma.h:178-180,221-226`.
    #[inline]
    pub const fn is_applicable(&self) -> bool {
        self.applicable
    }

    #[inline]
    pub const fn contrast_internal(&self) -> u8 {
        self.contrast
    }

    #[inline]
    pub const fn gamma_internal(&self) -> u8 {
        self.gamma
    }

    /// Flattened 2048-byte view (`GetGammaLUTData`, `SkScalerContext.cpp:186-197`).
    pub fn as_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(NUM_TABLES * TABLE_WIDTH);
        for table in self.tables.iter() {
            out.extend_from_slice(table);
        }
        out
    }

    /// `preBlend(SkColor)` — `SkMaskGamma.h:229-246`. Returns table *indices*;
    /// `is_applicable()` gates their use. Index = `(channel >> (8 - kMaxLumBits)) * 256`.
    pub fn pre_blend(&self, rgb: [u8; 3]) -> PreBlend {
        if !self.applicable {
            return PreBlend {
                r: 0,
                g: 0,
                b: 0,
                applicable: false,
            };
        }
        let shift = 8 - LUM_BITS;
        PreBlend {
            r: ((rgb[0] >> shift) as usize) * TABLE_WIDTH,
            g: ((rgb[1] >> shift) as usize) * TABLE_WIDTH,
            b: ((rgb[2] >> shift) as usize) * TABLE_WIDTH,
            applicable: true,
        }
    }

    /// Direct row access by luminance bucket (0..8).
    #[inline]
    pub fn table(&self, lum: usize) -> &[u8; TABLE_WIDTH] {
        &self.tables[lum.min(NUM_TABLES - 1)]
    }

    /// Apply a channel's LUT to one 8-bit coverage, following `sk_apply_lut_if`
    /// (`SkMaskGamma.h:248-261`).
    #[inline]
    pub fn apply_channel(&self, blend: &PreBlend, channel: usize, value: u8) -> u8 {
        if !blend.applicable {
            return value;
        }
        let row = match channel {
            0 => blend.r,
            1 => blend.g,
            _ => blend.b,
        };
        self.tables[row / TABLE_WIDTH][value as usize]
    }
}

/// `SkTMaskPreBlend` tear-off — `SkMaskGamma.h:200-227`. Flat table offsets.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PreBlend {
    r: usize,
    g: usize,
    b: usize,
    applicable: bool,
}

impl PreBlend {
    #[inline]
    pub const fn is_applicable(&self) -> bool {
        self.applicable
    }
    #[inline]
    pub const fn r_offset(&self) -> usize {
        self.r
    }
    #[inline]
    pub const fn g_offset(&self) -> usize {
        self.g
    }
    #[inline]
    pub const fn b_offset(&self) -> usize {
        self.b
    }
}

// ---------------------------------------------------------------------------
// 3. FIR reconstruction of the 4x / 3x A8 intermediate
// ---------------------------------------------------------------------------

/// 12-tap Gaussian FIR, `SAMPLES_PER_PIXEL*3 = 12` taps —
/// `SkScalerContext.cpp:373-381`. R centred at 1/6 px, G at 1/2, B at 5/6;
/// each row sums to 272 (>256 deliberately: ink spread).
pub const FIR_R: [u32; 12] = [
    0x03, 0x0b, 0x1c, 0x33, 0x40, 0x39, 0x24, 0x10, 0x05, 0x01, 0x00, 0x00,
];
pub const FIR_G: [u32; 12] = [
    0x00, 0x02, 0x08, 0x16, 0x2b, 0x3d, 0x3d, 0x2b, 0x16, 0x08, 0x02, 0x00,
];
pub const FIR_B: [u32; 12] = [
    0x00, 0x00, 0x01, 0x05, 0x10, 0x24, 0x39, 0x40, 0x33, 0x1c, 0x0b, 0x03,
];

/// FreeType 5-tap LCD filter, behind `SK_USE_LCD_TEXT_3X_FILTER` —
/// `SkScalerContext.cpp:458-460`. Sums to exactly 256.
pub const FIR_3X: [u32; 5] = [0x08, 0x4d, 0x56, 0x4d, 0x08];

/// `SkPack888ToRGB16` — `SkColorData.h:330-334` with the shifts of `:24-38,300-302`:
/// R5<<11 | G6<<5 | B5.
#[inline]
pub const fn pack_888_to_rgb16(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 >> 3) << 11) | ((g as u16 >> 2) << 5) | (b as u16 >> 3)
}

/// Extract the three channels of an LCD16 mask as Skia does at
/// `SkBlitter_ARGB32.cpp:57-59` (G 6 bits reduced to 5).
#[inline]
pub const fn unpack_rgb16_to_5bit(mask: u16) -> [u32; 3] {
    [
        ((mask >> 11) & 0x1F) as u32,
        (((mask >> 5) & 0x3F) >> 1) as u32,
        (mask & 0x1F) as u32,
    ]
}

/// LCD geometry flags from `SkScalerContext.cpp:587-591` (`fRec` descriptor bits).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct LcdConfig {
    /// `kLCD_BGROrder_Flag` — swap R and B after FIR.
    pub bgr: bool,
    /// `kLCD_Vertical_Flag` — transpose x/y when writing the destination.
    pub vertical: bool,
    /// `kGenA8FromLCD_Flag` — average channels and apply the G LUT, output A8.
    pub a8_from_lcd: bool,
}

/// Output of mask generation: A8 bytes or LCD16 5-6-5 words, row-major.
/// Dimensions come from the `width`/`height` passed to `generate_mask`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mask {
    A8(Vec<u8>),
    Lcd16(Vec<u16>),
}

/// Exact `pack4xHToMask` sliding FIR (`SkScalerContext.cpp:399-445`) for one row.
///
/// `src` is one row of the 4x A8 intermediate (`sample_width` samples). Returns one
/// `[r,g,b]` triple per destination pixel. `sample_x` runs `-4 .. sample_width+4`
/// in steps of 4 with **out-of-range samples treated as zero, never clamped** (`:427`).
pub fn pack_4x_h_row(src: &[u8], sample_width: usize, out_width: usize, bgr: bool) -> Vec<[u8; 3]> {
    let mut out = Vec::with_capacity(out_width);
    let mut sample_x: i64 = -4;
    while sample_x < sample_width as i64 + 4 && out.len() < out_width {
        let mut fir = [0i32; 3];
        let begin = (sample_x - 4).max(0);
        let end = (sample_x + 8).min(sample_width as i64);
        let mut sample_index = begin;
        while sample_index < end {
            let value = src[sample_index as usize] as i32;
            let coeff_index = (sample_index - (sample_x - 4)) as usize;
            debug_assert!(coeff_index < 12);
            for (c, slot) in fir.iter_mut().enumerate() {
                *slot += match c {
                    0 => FIR_R[coeff_index],
                    1 => FIR_G[coeff_index],
                    _ => FIR_B[coeff_index],
                } as i32
                    * value;
            }
            sample_index += 1;
        }
        for v in fir.iter_mut() {
            *v = (*v / 0x100).min(255); // integer >> 8 (truncating), then min(255)
        }
        let (r, g, b) = if bgr {
            (fir[2] as u8, fir[1] as u8, fir[0] as u8)
        } else {
            (fir[0] as u8, fir[1] as u8, fir[2] as u8)
        };
        out.push([r, g, b]);
        sample_x += 4;
    }
    out
}

/// All rows of `pack4xHToMask`, before LUT application / packing —
/// `SkScalerContext.cpp:384-446`. `src` is row-major `(height, sample_width)`.
/// Output is row-major `(height, dst_width)` where `dst_width = sample_width/4 + 1`.
/// `src` is row-major `(height * sample_width)`; output `(height * dst_width)`.
pub fn pack_4x_h_rows(
    src: &[u8],
    sample_width: usize,
    height: usize,
    bgr: bool,
) -> Vec<Vec<[u8; 3]>> {
    // sample_width = 4*(dst_width-2) (SkScalerContext.cpp:343) => dst_width = sw/4+2.
    let dst_width = sample_width / 4 + 2;
    let mut rows = Vec::with_capacity(height);
    for y in 0..height {
        let row = &src[y * sample_width..(y + 1) * sample_width];
        rows.push(pack_4x_h_row(row, sample_width, dst_width, bgr));
    }
    rows
}

/// `pack3xHToMask` FIR (`SkScalerContext.cpp:488-505`). Sums to 256 exactly,
/// so `>> 8` (not `/= 0x100`) is the intended operation.
pub fn pack_3x_h_row(src: &[u8], sample_width: usize, out_width: usize, bgr: bool) -> Vec<[u8; 3]> {
    let mut out = Vec::with_capacity(out_width);
    let mut sample_x: i64 = -3;
    while sample_x < sample_width as i64 + 3 && out.len() < out_width {
        let mut coverage = [0i32; 3];
        for (channel, slot) in coverage.iter_mut().enumerate() {
            let center = sample_x + channel as i64;
            let mut sum = 0i32;
            for (tap, weight) in FIR_3X.iter().enumerate() {
                let index = center + tap as i64 - 2;
                if index >= 0 && index < sample_width as i64 {
                    sum += *weight as i32 * src[index as usize] as i32;
                }
            }
            *slot = sum >> 8;
        }
        let (r, g, b) = if bgr {
            (coverage[2] as u8, coverage[1] as u8, coverage[0] as u8)
        } else {
            (coverage[0] as u8, coverage[1] as u8, coverage[2] as u8)
        };
        out.push([r, g, b]);
        sample_x += 3;
    }
    out
}

/// Convert FIR channel triples into the final A8/LCD16 mask, applying the LUT in
/// **Skia's order**: FIR -> BGR -> (A8: average -> G LUT) / (LCD: R,G,B LUT -> 565).
/// `kSkShowTextBlitCoverage` is hard-coded false (`SkScalerContext.cpp:56`), so the
/// `max(10)` clamp of `:425-429` is deliberately absent.
pub fn finish_fir_rows(
    rows: &[Vec<[u8; 3]>],
    pre_blend: &PreBlend,
    gamma: &GammaTables,
    a8_from_lcd: bool,
) -> Mask {
    let dst_width = rows.first().map_or(0, Vec::len);
    if a8_from_lcd {
        let mut out = Vec::with_capacity(rows.len() * dst_width);
        for row in rows {
            for [r, g, b] in row {
                let a = ((*r as u32 + *g as u32 + *b as u32) / 3) as u8; // :431
                out.push(gamma.apply_channel(pre_blend, 1, a)); // :433 fG only
            }
        }
        Mask::A8(out)
    } else {
        let mut out = Vec::with_capacity(rows.len() * dst_width);
        for row in rows {
            for [r, g, b] in row {
                let r = gamma.apply_channel(pre_blend, 0, *r);
                let g = gamma.apply_channel(pre_blend, 1, *g);
                let b = gamma.apply_channel(pre_blend, 2, *b);
                // For vertical LCD Skia advances by rowBytes (`:387-393,444`);
                // `transpose_lcd16` performs that layout change on the finished rows.
                out.push(pack_888_to_rgb16(r, g, b));
            }
        }
        Mask::Lcd16(out)
    }
}

/// Transpose a row-major `(rows, cols)` LCD16 buffer into Skia's vertical-LCD
/// column-major layout `(cols, rows)` (`SkScalerContext.cpp:387-393,444`).
pub fn transpose_lcd16(src: &[u16], rows: usize, cols: usize) -> Vec<u16> {
    let mut out = vec![0u16; rows * cols];
    for r in 0..rows {
        for c in 0..cols {
            out[c * rows + r] = src[r * cols + c];
        }
    }
    out
}

/// `applyLUTToA8Mask` — `SkScalerContext.cpp:316-326` (y descending, x descending).
pub fn apply_lut_to_a8(
    mask: &mut [u8],
    width: usize,
    height: usize,
    row_bytes: usize,
    lut: &[u8; 256],
) {
    for y in (0..height).rev() {
        for x in (0..width).rev() {
            mask[y * row_bytes + x] = lut[mask[y * row_bytes + x] as usize];
        }
    }
}

/// `convert_8_to_1` / `pack_8_to_1` — `SkScalerContext.cpp:534-546`, MSB-first.
#[inline]
pub const fn pack_8_to_1(alpha: &[u8; 8]) -> u8 {
    let mut bits = 0u32;
    let mut i = 0;
    while i < 8 {
        bits <<= 1;
        bits |= (alpha[i] >> 7) as u32;
        i += 1;
    }
    bits as u8
}

/// `packA8ToA1` — `SkScalerContext.cpp:548-578`. Leftover bits are shifted from bit 7.
pub fn pack_a8_to_a1(src: &[u8], width: usize, height: usize, src_row_bytes: usize) -> Vec<u8> {
    let octets = width >> 3;
    let leftover = width & 7;
    let dst_row = width.div_ceil(8);
    let mut out = vec![0u8; dst_row * height];
    for y in 0..height {
        let srow = &src[y * src_row_bytes..y * src_row_bytes + width];
        let drow = &mut out[y * dst_row..(y + 1) * dst_row];
        for i in 0..octets {
            let mut block = [0u8; 8];
            block.copy_from_slice(&srow[i * 8..i * 8 + 8]);
            drow[i] = pack_8_to_1(&block);
        }
        if leftover > 0 {
            let mut bits = 0u32;
            let mut shift = 7i32;
            for i in 0..leftover {
                bits |= ((srow[octets * 8 + i] >> 7) as u32) << shift;
                shift -= 1;
            }
            drow[octets] = bits as u8;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 4. LCD blit: dst-dependent alpha (the "dual-source" style blend)
// ---------------------------------------------------------------------------

/// Premultiplied 32-bit colour, unpacked into channels. Channel arithmetic is
/// identical to `SkPackARGB32` / `SkGetPackedA32` etc. (`SkBlitter_ARGB32.cpp:71-84`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PmColor {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl PmColor {
    #[inline]
    pub const fn pack(self) -> u32 {
        ((self.a as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }
    #[inline]
    pub const fn from_argb(v: u32) -> Self {
        Self {
            a: (v >> 24) as u8,
            r: (v >> 16) as u8,
            g: (v >> 8) as u8,
            b: v as u8,
        }
    }
}

/// The dst-dependent alpha decision of `SkBlitter_ARGB32.cpp:76-84` (skbug 40037823).
/// `src_a_minus_1` is `srcA-1` where `srcA = SkAlpha255To256(srcAlpha)`.
#[inline]
pub fn lcd_alpha_rule(src_a_minus_1: u32, dst_a: u8, cov: [u32; 3]) -> u8 {
    let [r, g, b] = cov;
    if src_a_minus_1 < dst_a as u32 {
        r.min(g).min(b) as u8
    } else {
        r.max(g).max(b) as u8
    }
}

/// `blend_lcd16` — `SkBlitter_ARGB32.cpp:48-85`. This is *not* SrcOver with a scalar
/// alpha: each channel gets its own coverage scale, and the destination alpha chooses
/// min vs max of the three coverages (the host-side "dual-source dst blend" semantics).
pub fn blend_lcd16(src_a8: u8, src: PmColor, dst: PmColor, mask: u16) -> PmColor {
    if mask == 0 {
        return dst;
    }
    let src_a = alpha255_to_256(src_a8);
    let five = unpack_rgb16_to_5bit(mask);
    let cov = [
        (upscale_31_to_32(five[0]) * src_a) >> 8,
        (upscale_31_to_32(five[1]) * src_a) >> 8,
        (upscale_31_to_32(five[2]) * src_a) >> 8,
    ];
    let mask_a = lcd_alpha_rule(src_a - 1, dst.a, cov);
    PmColor {
        a: blend_32(0xFF, dst.a, mask_a as u32),
        r: blend_32(src.r, dst.r, cov[0]),
        g: blend_32(src.g, dst.g, cov[1]),
        b: blend_32(src.b, dst.b, cov[2]),
    }
}

/// `blend_lcd16_opaque` — `SkBlitter_ARGB32.cpp:87-124`: opaque source always uses
/// `max` of the coverages; `mask == 0xFFFF` short-circuits to `opaqueDst`.
pub fn blend_lcd16_opaque(src: PmColor, dst: PmColor, mask: u16, opaque_dst: PmColor) -> PmColor {
    if mask == 0 {
        return dst;
    }
    if mask == 0xFFFF {
        return opaque_dst;
    }
    let five = unpack_rgb16_to_5bit(mask);
    let cov = [
        upscale_31_to_32(five[0]),
        upscale_31_to_32(five[1]),
        upscale_31_to_32(five[2]),
    ];
    let mask_a = cov[0].max(cov[1]).max(cov[2]);
    PmColor {
        a: blend_32(0xFF, dst.a, mask_a),
        r: blend_32(src.r, dst.r, cov[0]),
        g: blend_32(src.g, dst.g, cov[1]),
        b: blend_32(src.b, dst.b, cov[2]),
    }
}

// ---------------------------------------------------------------------------
// 5. Packed glyph id and 2-bit subpixel phase (SkPackedGlyphID)
// ---------------------------------------------------------------------------

/// Bit layout from `SkGlyph.h:48-67`: 2 bits X (bit 0), 16 bits glyph id (bit 2),
/// 2 bits Y (bit 18); 20 data bits total.
pub const GLYPH_ID_LEN: u32 = 16;
pub const SUBPIXEL_POS_LEN: u32 = 2;
pub const SUBPIXEL_X: u32 = 0;
pub const GLYPH_ID_SHIFT: u32 = SUBPIXEL_POS_LEN; // 2
pub const SUBPIXEL_Y: u32 = GLYPH_ID_LEN + SUBPIXEL_POS_LEN; // 18
pub const END_DATA: u32 = GLYPH_ID_LEN + 2 * SUBPIXEL_POS_LEN; // 20
pub const MASK_ALL: u32 = (1u32 << END_DATA) - 1;
pub const SUBPIXEL_MASK: u32 = (1u32 << SUBPIXEL_POS_LEN) - 1;
/// `kSubpixelRound = 1/(1<<(2+1)) = 1/8` — `SkGlyph.h:69-70`.
pub const SUBPIXEL_ROUND: f32 = 1.0 / 8.0;

/// `SkPackedGlyphID` — `SkGlyph.h:46-213`. One integer is the cache key and tag.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackedGlyphId(u32);

impl PackedGlyphId {
    /// `SkPackedGlyphID(SkGlyphID)` — `SkGlyph.h:81-82`.
    #[inline]
    pub const fn from_id(id: u16) -> Self {
        Self(((id as u32) << GLYPH_ID_SHIFT) & MASK_ALL)
    }

    /// `PackIDSubXSubY` — `SkGlyph.h:141-146` (`x<<0 | y<<18 | id<<2`).
    #[inline]
    pub const fn from_phase(id: u16, sub_x: u32, sub_y: u32) -> Self {
        debug_assert!(sub_x < 4 && sub_y < 4);
        Self(
            ((sub_x & SUBPIXEL_MASK) << SUBPIXEL_X)
                | ((sub_y & SUBPIXEL_MASK) << SUBPIXEL_Y)
                | ((id as u32) << GLYPH_ID_SHIFT),
        )
    }

    /// `PackIDSkPoint` — `SkGlyph.h:164-193`: `(frac(p)+1)*magic` then truncate+mask.
    /// `magicX = 4`, `magicY = 1<<20`. The `+1` makes truncation equal floor.
    pub fn from_point(id: u16, x: f32, y: f32, ignore_x: i32, ignore_y: i32) -> Self {
        let magic_x = (1u32 << (SUBPIXEL_POS_LEN + SUBPIXEL_X)) as f32;
        let magic_y = (1u32 << (SUBPIXEL_POS_LEN + SUBPIXEL_Y)) as f32;
        let px = (x - x.floor()) + 1.0;
        let py = (y - y.floor()) + 1.0;
        let sx = (px * magic_x) as i32 & ignore_x;
        let sy = (py * magic_y) as i32 & ignore_y;
        Self(((id as u32) << GLYPH_ID_SHIFT) | (sx as u32 & MASK_ALL) | (sy as u32 & MASK_ALL))
    }

    /// `FixedToSub(n) = (u32(n) >> 14) & 3` — `SkGlyph.h:199-201`.
    #[inline]
    pub const fn from_fixed(id: u16, x: i32, y: i32) -> Self {
        let shift = 16 - SUBPIXEL_POS_LEN;
        Self::from_phase(
            id,
            (x as u32 >> shift) & SUBPIXEL_MASK,
            (y as u32 >> shift) & SUBPIXEL_MASK,
        )
    }

    #[inline]
    pub const fn value(self) -> u32 {
        self.0
    }
    #[inline]
    pub const fn glyph_id(self) -> u16 {
        ((self.0 >> GLYPH_ID_SHIFT) & ((1u32 << GLYPH_ID_LEN) - 1)) as u16
    }
    #[inline]
    pub const fn sub_x(self) -> u32 {
        (self.0 >> SUBPIXEL_X) & SUBPIXEL_MASK
    }
    #[inline]
    pub const fn sub_y(self) -> u32 {
        (self.0 >> SUBPIXEL_Y) & SUBPIXEL_MASK
    }
    /// `subToFixed(field) = field << 14` — `SkGlyph.h:207-210`.
    #[inline]
    pub const fn sub_x_fixed(self) -> i32 {
        (self.sub_x() as i32) << (16 - SUBPIXEL_POS_LEN)
    }
    #[inline]
    pub const fn sub_y_fixed(self) -> i32 {
        (self.sub_y() as i32) << (16 - SUBPIXEL_POS_LEN)
    }
}

/// `SkAxisAlignment` — `SkGlyph.cpp:699-706`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AxisAlignment {
    None,
    X,
    Y,
}

/// `SkGlyphPositionRoundingSpec` — `SkGlyph.cpp:693-731`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RoundingSpec {
    pub half_axis_sample_freq: (f32, f32),
    pub ignore_position_field_mask: (i32, i32),
}

impl RoundingSpec {
    pub fn new(is_subpixel: bool, alignment: AxisAlignment) -> Self {
        let half = if !is_subpixel {
            (0.5, 0.5)
        } else {
            match alignment {
                AxisAlignment::X => (SUBPIXEL_ROUND, 0.5),
                AxisAlignment::Y => (0.5, SUBPIXEL_ROUND),
                AxisAlignment::None => (SUBPIXEL_ROUND, SUBPIXEL_ROUND),
            }
        };
        // IgnorePositionMask returns 0 when !isSubpixel or on the non-active axis,
        // ~0 otherwise; then it is ANDed with the 2-bit field masks —
        // SkGlyph.cpp:713-725.
        let active_x = is_subpixel && alignment != AxisAlignment::Y;
        let active_y = is_subpixel && alignment != AxisAlignment::X;
        Self {
            half_axis_sample_freq: half,
            ignore_position_field_mask: (
                if active_x { SUBPIXEL_MASK as i32 } else { 0 },
                if active_y {
                    (SUBPIXEL_MASK as i32) << SUBPIXEL_Y
                } else {
                    0
                },
            ),
        }
    }

    /// `prepare_for_direct_mask_drawing` position mapping — P05 / spec section 2:
    /// `mapped = p + half`, `floor(mapped)`, phase packed from the same point.
    pub fn quantize(self, id: u16, x: f32, y: f32) -> (PackedGlyphId, i32, i32) {
        let mx = x + self.half_axis_sample_freq.0;
        let my = y + self.half_axis_sample_freq.1;
        let packed = PackedGlyphId::from_point(
            id,
            mx,
            my,
            self.ignore_position_field_mask.0,
            self.ignore_position_field_mask.1,
        );
        (packed, mx.floor() as i32, my.floor() as i32)
    }
}

// ---------------------------------------------------------------------------
// 6. Analytic area-coverage rasterizer (the true 4x A8 intermediate)
// ---------------------------------------------------------------------------

/// 16.16 fixed point. Chosen as `i64` so all shoelace products fit `i128`.
pub type Fixed = i64;
pub const FIXED_ONE: Fixed = 1 << 16;

/// Convert device-pixel `f32` to 16.16 fixed (`floor(x*65536 + 0.5)`).
#[inline]
pub fn to_fixed(x: f32) -> Fixed {
    (x * FIXED_ONE as f32 + 0.5).floor() as Fixed
}

/// Fill rule. Skia's default path fill is non-zero winding; even-odd is offered for
/// synthetic outline fixtures.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

/// How a trapezoid band is converted to 8-bit coverage.
///
/// [`CoverageMode::ExactArea`] is the historical default: the exact clipped-polygon
/// area in 1/65536 px², rounded by `fixed_to_alpha` (`SkScan_AAAPath.cpp:599-602`).
/// Every byte-pinned vector in this crate uses it.
///
/// [`CoverageMode::SkiaTrapezoid`] is the opt-in Skia path: it reproduces the
/// approximate per-cell alphas of `BlitTrapezoidRow` and its helpers
/// (`SkScan_AAAPath.cpp:562-668,833-974`) — `trapezoid_to_alpha`,
/// `partial_triangle_to_alpha`, `get_partial_alpha`, `fixed_to_alpha`, and the
/// saturating `safely_add_alpha` (`:97-99`). It exists so a caller can choose the
/// rasterizer Skia actually ships without changing any existing byte-exact path.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum CoverageMode {
    /// Exact analytic area (default, unchanged).
    #[default]
    ExactArea,
    /// Skia's approximate trapezoid alphas; see [`rasterize_a8_fixed_with_mode`].
    SkiaTrapezoid,
}

/// `trapezoid_to_alpha`, `SkScan_AAAPath.cpp:562-566`:
/// `(l1 + l2) / 2 >> 8` — truncation, not rounding, and a `/256` not `×255/65536`.
#[inline]
fn skia_trapezoid_to_alpha(l1: Fixed, l2: Fixed) -> i128 {
    (((l1 + l2) / 2) >> 8) as i128
}

/// `partial_triangle_to_alpha`, `SkScan_AAAPath.cpp:568-586`. The source comment at
/// `:576-579` literally says "Approximating...": three `>>11` truncations then `>>8 & 0xFF`.
/// Kept even though the single-cell 4x branch below only needs `trapezoid_to_alpha`;
/// it is the primitive Skia uses for the `len == 2` end caps (`:885-897,934-946`).
#[allow(dead_code)]
#[inline]
fn skia_partial_triangle_to_alpha(a: Fixed, b: Fixed) -> i128 {
    ((((a >> 11) as i128) * ((a >> 11) as i128) * ((b >> 11) as i128)) >> 8) & 0xFF
}

/// `get_partial_alpha(SkAlpha, SkAlpha)`, `SkScan_AAAPath.cpp:592-594`: `(alpha * full) >> 8`.
#[inline]
fn skia_get_partial_alpha(alpha: i128, full: i128) -> i128 {
    (alpha * full) >> 8
}

/// `fixed_to_alpha`, `SkScan_AAAPath.cpp:599-602`: `round(255 * f)`, with the special
/// case `f == SK_Fixed1 -> 255` (a bare `>> 8` would give the impossible alpha 256).
#[inline]
fn skia_fixed_to_alpha(f: Fixed) -> i128 {
    (255i128 * f as i128 + FIXED_ONE as i128 / 2) / FIXED_ONE as i128
}

/// Per-cell alpha of one trapezoid, mirroring `blit_trapezoid_row`'s single-cell
/// branch (`SkScan_AAAPath.cpp:833-858,874-884,923-933`). In the 4x LCD intermediate
/// every cell is one intermediate pixel wide, so the multi-column fast paths
/// (`:885-910,934-974`) reduce to this case; `full` is the row's `fullAlpha`.
fn skia_trapezoid_cell_alpha(ul: Fixed, ur: Fixed, ll: Fixed, lr: Fixed, full: i128) -> i128 {
    if ul > ur {
        return 0;
    }
    if ll > lr {
        // Edge crossing: `approximate_intersection`, SkScan_AAAPath.cpp:604-614.
        let x = (ul.max(ll) + ur.min(lr)) / 2;
        return skia_get_partial_alpha(skia_trapezoid_to_alpha(x - ul, x - ul).clamp(0, 255), full);
    }
    if ul == ur && ll == lr {
        return 0;
    }
    // Skia's `joinLeft <= joinRite` rect branch calls `blit_full_alpha` with the
    // unmodified `fullAlpha` (SkScan_AAAPath.cpp:871-921). Without this special
    // case `trapezoid_to_alpha(1,1) == 256` would clamp to 255 and then lose one
    // more bit in `get_partial_alpha`, giving 254 for a fully covered cell.
    if ul == 0 && ur == FIXED_ONE && ll == 0 && lr == FIXED_ONE {
        return full;
    }
    let a = skia_trapezoid_to_alpha(ur - ul, lr - ll).clamp(0, 255);
    skia_get_partial_alpha(a, full)
}

#[inline]
fn edge_x_at_y(a: [Fixed; 2], b: [Fixed; 2], y: Fixed) -> Fixed {
    // All arithmetic in i128: a.x + (b.x-a.x)*(y-a.y)/(b.y-a.y) (truncating).
    let num = (b[0] - a[0]) as i128 * (y - a[1]) as i128;
    let den = (b[1] - a[1]) as i128;
    (a[0] as i128 + num / den) as Fixed
}

/// Sutherland-Hodgman clip of a convex quad against `axis >= bound` (or `<=`).
fn clip_halfplane(
    poly: &[[Fixed; 2]],
    axis: usize,
    bound: Fixed,
    greater: bool,
) -> Vec<[Fixed; 2]> {
    let n = poly.len();
    if n == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n + 2);
    for i in 0..n {
        let cur = poly[i];
        let prev = poly[(i + n - 1) % n];
        let cur_in = if greater {
            cur[axis] >= bound
        } else {
            cur[axis] <= bound
        };
        let prev_in = if greater {
            prev[axis] >= bound
        } else {
            prev[axis] <= bound
        };
        if cur_in != prev_in {
            let denom = cur[axis] - prev[axis];
            if denom != 0 {
                let t = (bound - prev[axis]) as f64 / denom as f64;
                let mut q = [0i64; 2];
                for k in 0..2 {
                    q[k] = prev[k] + ((cur[k] - prev[k]) as f64 * t).round() as Fixed;
                }
                out.push(q);
            }
        }
        if cur_in {
            out.push(cur);
        }
    }
    out
}

/// Twice the polygon area in (1/65536 px)^2 units, absolute value.
fn area_x2(poly: &[[Fixed; 2]]) -> i128 {
    let mut sum = 0i128;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        sum += a[0] as i128 * b[1] as i128 - b[0] as i128 * a[1] as i128;
    }
    sum.abs()
}

/// Exact clipped trapezoid area inside one unit cell, in 1/65536 px^2 units.
fn cell_area(quad: &[[Fixed; 2]], cx: Fixed, cy: Fixed) -> i128 {
    let mut poly = quad.to_vec();
    // cell = [cx, cx+1] x [cy, cy+1] in fixed coordinates.
    poly = clip_halfplane(&poly, 0, cx, true);
    if poly.is_empty() {
        return 0;
    }
    poly = clip_halfplane(&poly, 0, cx + FIXED_ONE, false);
    if poly.is_empty() {
        return 0;
    }
    poly = clip_halfplane(&poly, 1, cy, true);
    if poly.is_empty() {
        return 0;
    }
    poly = clip_halfplane(&poly, 1, cy + FIXED_ONE, false);
    if poly.is_empty() {
        return 0;
    }
    // area_x2 is in (1/65536)^2; divide by 2*FIXED_ONE to get 1/65536 px^2.
    area_x2(&poly) / (2 * FIXED_ONE as i128)
}

/// Rasterize fixed-point contours into an A8 mask with exact analytic area coverage.
///
/// This is the portable counterpart of `SkA8Blitter_Choose` + `SkScan_AAAPath`
/// (`SkScalerContext.cpp:675-681`). The per-cell area is converted to alpha exactly
/// like Skia's `fixed_to_alpha` (`SkScan_AAAPath.cpp:599-602`):
/// `round(255 * area_16_16 / 65536)`, clamped to 255.
///
/// **Winding is accumulated globally over all contours of the glyph, once per scanline.**
/// Skia's edge builder produces one edge list for the entire path (`SkEdgeBuilder.cpp:28-63`),
/// and the scanline walk keeps a single winding accumulator across every edge of every
/// contour:
///
/// - `SkScan_Path.cpp:122,125,141-153`:
///   `windingMask = IsEvenOdd ? 1 : -1`, `w = 0` at each scanline;
///   `if ((w & windingMask) == 0) left = x; w += fWinding;
///    if ((w & windingMask) == 0) blit(left, x)`.
/// - `SkScan_AAAPath.cpp:1468,1489-1537`: the analytic walker uses the same
///   `windingMask`, `w = 0`, `w += currE->fWinding`, and the same left/right transitions
///   (`isLeft`/`isRite`) for trapezoids.
/// - `SkEdge.cpp:135-140` / `SkAnalyticEdge.cpp:174-181` assign `+1` to a downward
///   edge (`y0 <= y1`) and `-1` to an upward edge — exactly the `wdir` below.
/// - `SkEdge.h:47-50`: `Winding { kCW = 1, kCCW = -1 }`.
/// - `SkScan_AAAPath.cpp:1493,1502-1510,1632-1638`: scanline bands are subdivided at
///   edge Y-events (`nextNextY`), so an edge starting/ending mid-row is never
///   extrapolated across the whole row (which would create spurious crossings).
///
/// Consequently an inner contour wound opposite to its outer contour cancels the
/// outer winding and its interior stays empty (glyph counters/holes), instead of being
/// filled as a separate solid shape.
pub fn rasterize_a8_fixed(
    contours: &[Vec<[Fixed; 2]>],
    width: usize,
    height: usize,
    fill: FillRule,
) -> Vec<u8> {
    rasterize_a8_fixed_with_mode(contours, width, height, fill, CoverageMode::ExactArea)
}

/// Mode-selectable form of [`rasterize_a8_fixed`]. The flat edge list, the scanline
/// Y-event subdivision, the single global winding walk and the FIR chain are shared
/// unchanged; only the per-cell alpha integration is selected by `mode`.
pub fn rasterize_a8_fixed_with_mode(
    contours: &[Vec<[Fixed; 2]>],
    width: usize,
    height: usize,
    fill: FillRule,
    mode: CoverageMode,
) -> Vec<u8> {
    // ExactArea: 1/65536 px^2. SkiaTrapezoid: already-scaled 8-bit alphas.
    let mut area = vec![0i128; width * height];

    // One flat edge list for the WHOLE glyph (all contours). Skia's edge builder
    // likewise produces a single list from every contour (SkEdgeBuilder.cpp:28-63).
    let mut edges: Vec<([Fixed; 2], [Fixed; 2])> = Vec::new();
    let mut y_min = Fixed::MAX;
    let mut y_max = Fixed::MIN;
    for contour in contours {
        for p in contour {
            y_min = y_min.min(p[1]);
            y_max = y_max.max(p[1]);
        }
        if contour.len() < 3 {
            continue;
        }
        for i in 0..contour.len() {
            let a = contour[i];
            let b = contour[(i + 1) % contour.len()];
            if a[1] != b[1] {
                edges.push((a, b));
            }
        }
    }
    if y_min > y_max || edges.is_empty() {
        return area.iter().map(|_| 0u8).collect();
    }
    // 同一条**有向边**可能被轮廓走了两遍（conic 在极值点附近折返、闭合点重复）。
    // 它会让绕数在该处翻倍，把字形内孔（e / p 的碗形）误判成实心区域。
    // Skia 的边构建器是 Y 单调且按扫描线排序的，不会产生这种重叠边；这里在
    // 走线之前做一次精确去重，恢复「每个几何边界只计一次」的绕数语义。
    edges.sort_unstable_by(|p, q| {
        (p.0[1], p.0[0], p.1[1], p.1[0]).cmp(&(q.0[1], q.0[0], q.1[1], q.1[0]))
    });
    edges.dedup();
    let y_begin = (y_min / FIXED_ONE).max(0);
    let y_end_exclusive = ((y_max + FIXED_ONE - 1) / FIXED_ONE).min(height as Fixed);
    let mut y = y_begin;
    while y < y_end_exclusive {
        let y0 = y * FIXED_ONE;
        let y1 = (y + 1) * FIXED_ONE;

        // Break the scanline band at every edge Y-event. Skia does the same with
        // `nextNextY` (SkScan_AAAPath.cpp:1493,1502-1510,1632-1638): an edge that
        // starts or ends mid-row must NOT be extrapolated across the whole row,
        // otherwise it creates spurious crossings that break winding (notably on
        // glyph counters whose outline has near-horizontal segments).
        let mut ys = Vec::with_capacity(edges.len() * 2 + 2);
        ys.push(y0);
        ys.push(y1);
        for &(a, b) in edges.iter() {
            let lo = a[1].min(b[1]);
            let hi = a[1].max(b[1]);
            if lo > y0 && lo < y1 {
                ys.push(lo);
            }
            if hi > y0 && hi < y1 {
                ys.push(hi);
            }
        }
        ys.sort_unstable();
        ys.dedup();

        for band in ys.windows(2) {
            let (ya, yb) = (band[0], band[1]);
            if ya == yb {
                continue;
            }
            // ONE crossing list per sub-band over ALL contours. Only edges that
            // span the entire sub-band are active — exactly Skia's `fUpperY <= y
            // < fLowerY` edge set at SkScan_AAAPath.cpp:1528-1531.
            let mut crossings: Vec<(Fixed, Fixed, i32)> = Vec::new();
            for &(a, b) in edges.iter() {
                let lo = a[1].min(b[1]);
                let hi = a[1].max(b[1]);
                if lo <= ya && hi >= yb {
                    crossings.push((
                        edge_x_at_y(a, b, ya),
                        edge_x_at_y(a, b, yb),
                        // SkEdge.cpp:135-140: downward = kCW (+1), upward = kCCW (-1).
                        if b[1] > a[1] { 1i32 } else { -1i32 },
                    ));
                }
            }
            crossings.sort_by_key(|v| (v.0, v.1));

            // Single global winding walk, mirroring SkScan_Path.cpp:141-153 and
            // SkScan_AAAPath.cpp:1532-1537. `windingMask` is -1 for nonzero
            // (test w==0) and 1 for even-odd (test parity), exactly Skia's
            // `w & windingMask == 0`.
            let mut winding = 0i32;
            let mut span_start: Option<(Fixed, Fixed)> = None;
            let outside = |w: i32| match fill {
                FillRule::NonZero => w == 0,
                FillRule::EvenOdd => (w & 1) == 0,
            };
            for &(xa_top, xa_bot, wdir) in crossings.iter() {
                if outside(winding) {
                    span_start = Some((xa_top, xa_bot));
                }
                winding += wdir;
                if outside(winding) {
                    if let Some((xl0, xl1)) = span_start.take() {
                        match mode {
                            CoverageMode::ExactArea => add_span(
                                &mut area, width, y as usize, xl0, xa_top, xl1, xa_bot, ya, yb,
                            ),
                            CoverageMode::SkiaTrapezoid => add_span_skia(
                                &mut area, width, y as usize, xl0, xa_top, xl1, xa_bot, ya, yb,
                            ),
                        }
                    }
                }
            }
        }
        y += 1;
    }

    let mut out = vec![0u8; width * height];
    let full = FIXED_ONE as i128;
    for (slot, a) in out.iter_mut().zip(area.iter()) {
        let v = match mode {
            CoverageMode::ExactArea => {
                let a = (*a).min(full);
                // fixed_to_alpha: SkFixedRoundToInt(255 * f), f = a/FIXED_ONE.
                // `a` is already in units of 1/65536 px^2, so divide by FIXED_ONE only.
                (255i128 * a + full / 2) / full
            }
            // `safely_add_alpha` (SkScan_AAAPath.cpp:97-99) saturated per cell.
            CoverageMode::SkiaTrapezoid => (*a).min(255),
        };
        *slot = v.min(255) as u8;
    }
    out
}

/// Add the exact area of a left/right edge pair clipped into each intersected column.
#[allow(clippy::too_many_arguments)] // (xl,xr) at two band edges + destination + band
fn add_span(
    area: &mut [i128],
    width: usize,
    y: usize,
    xl0: Fixed,
    xr0: Fixed,
    xl1: Fixed,
    xr1: Fixed,
    ya: Fixed,
    yb: Fixed,
) {
    // Use all four edge endpoints: a sloped span can have zero width at the top
    // and a full cell at the bottom (a triangle), so max(x_top) alone is wrong.
    let min_x = xl0.min(xr0).min(xl1).min(xr1);
    let max_x = xl0.max(xr0).max(xl1).max(xr1);
    let c0 = (min_x / FIXED_ONE).max(0);
    let c1 = ((max_x + FIXED_ONE - 1) / FIXED_ONE).min(width as Fixed);
    let cell_y0 = y as Fixed * FIXED_ONE;
    let quad = [[xl0, ya], [xr0, ya], [xr1, yb], [xl1, yb]];
    let mut c = c0;
    while c < c1 {
        let a = cell_area(&quad, c * FIXED_ONE, cell_y0);
        area[y * width + c as usize] += a;
        c += 1;
    }
}

/// Skia-path counterpart of [`add_span`]: accumulate the *approximate* 8-bit alpha of
/// each intersected cell with `blit_trapezoid_row`'s formulas
/// (`SkScan_AAAPath.cpp:833-974`) and saturating `safely_add_alpha` (`:97-99`).
///
/// The band height `yb-ya` supplies `fullAlpha = fixed_to_alpha(dY)` (`:599-602`);
/// each cell is one intermediate pixel wide, so the x endpoints are clipped to
/// `[0, FIXED_ONE]` relative to that cell before `trapezoid_to_alpha` is applied.
#[allow(clippy::too_many_arguments)] // (xl,xr) at two band edges + destination + band
fn add_span_skia(
    area: &mut [i128],
    width: usize,
    y: usize,
    xl0: Fixed,
    xr0: Fixed,
    xl1: Fixed,
    xr1: Fixed,
    ya: Fixed,
    yb: Fixed,
) {
    let dy = yb - ya;
    if dy <= 0 {
        return;
    }
    // `fullAlpha` of this sub-band; round(255*dY/65536), never the raw dY>>8
    // (SkScan_AAAPath.cpp:596-602).
    let full = skia_fixed_to_alpha(dy).min(255);
    let min_x = xl0.min(xr0).min(xl1).min(xr1);
    let max_x = xl0.max(xr0).max(xl1).max(xr1);
    let c0 = (min_x / FIXED_ONE).max(0);
    let c1 = ((max_x + FIXED_ONE - 1) / FIXED_ONE).min(width as Fixed);
    // `blit_trapezoid_row` swaps each edge so the left line stays <= the right
    // line (SkScan_AAAPath.cpp:860-869); swapping does not change the excluded area.
    let (ul0, ur0) = if xl0 <= xr0 { (xl0, xr0) } else { (xr0, xl0) };
    let (ul1, ur1) = if xl1 <= xr1 { (xl1, xr1) } else { (xr1, xl1) };
    let mut c = c0;
    while c < c1 {
        let cell = c * FIXED_ONE;
        let clip = |v: Fixed| (v - cell).clamp(0, FIXED_ONE);
        let a = skia_trapezoid_cell_alpha(clip(ul0), clip(ur0), clip(ul1), clip(ur1), full);
        let idx = y * width + c as usize;
        area[idx] = (area[idx] + a).min(255); // safely_add_alpha
        c += 1;
    }
}

/// **New Skia-path entry**: rasterize pre-built conic-aware analytic edges.
///
/// This is the seam through which `src/text/skia_edges.rs` feeds its
/// `SkAnalyticEdge`-derived polygon into the byte-exact rasterizer. It deliberately
/// reuses [`rasterize_a8_fixed`] unchanged — same global winding walk
/// (`SkScan_AAAPath.cpp:1468,1489-1537`), same exact trapezoid-area integration
/// (`SkScan_AAAPath.cpp:561-602`), same 31 fixed vectors. Only the **contour source**
/// differs: these edges come from `SkAnalyticEdge.cpp:157-206,324-511`
/// (`setLine` + `setQuadraticWithoutUpdate` + `updateQuadratic`) instead of the
/// `N=8` uniform chord subdivision of `msdf.rs:70-78`.
///
/// `edges` must already be in matrix space (see
/// `skia_edges::analytic_contours_matrix_space`); `iw`/`ih` are the intermediate
/// dimensions. Callers then apply the unchanged FIR chain
/// ([`pack_4x_h_row`], [`finish_fir_rows`]).
#[inline]
pub fn rasterize_skia_edges_fixed(
    edges: &[Vec<[Fixed; 2]>],
    iw: usize,
    ih: usize,
    fill: FillRule,
) -> Vec<u8> {
    rasterize_a8_fixed(edges, iw, ih, fill)
}

/// Opt-in mode-selectable form of [`rasterize_skia_edges_fixed`]. Pass
/// [`CoverageMode::SkiaTrapezoid`] to blit with Skia's approximate trapezoid alphas
/// (`SkScan_AAAPath.cpp:562-668,833-974`) instead of exact clipped-polygon area.
/// The default entry above is byte-identical to its historical behaviour.
#[inline]
pub fn rasterize_skia_edges_fixed_with_mode(
    edges: &[Vec<[Fixed; 2]>],
    iw: usize,
    ih: usize,
    fill: FillRule,
    mode: CoverageMode,
) -> Vec<u8> {
    rasterize_a8_fixed_with_mode(edges, iw, ih, fill, mode)
}

/// Apply the 4x horizontal LCD matrix of `SkScalerContext.cpp:635-639` and rasterize.
///
/// Contours are device-space 16.16 fixed points; `origin` is the glyph iRect
/// `(left, top)` in integer device pixels; `dst_width/height` are the final mask
/// dimensions. Skia's intermediate is `(dst_width - 2) * 4` wide (`src.width()`),
/// inset by one device pixel on each side so the FIR halo has real samples.
#[allow(clippy::too_many_arguments)] // mirrors Skia's matrix + descriptor parameter set
pub fn rasterize_4x_a8_fixed(
    contours: &[Vec<[Fixed; 2]>],
    origin: (i32, i32),
    dst_width: usize,
    dst_height: usize,
    phase: (u32, u32),
    vertical: bool,
    fill: FillRule,
) -> Vec<u8> {
    rasterize_lcd_intermediate(
        contours, origin, dst_width, dst_height, phase, vertical, 4, fill,
    )
}

/// Generalization of the intermediate rasterizer to `spp` sub-samples per pixel:
/// horizontal matrix `[spp,0,-spp*(left+1); 0,1,-top]` (`:636-639`) or its vertical
/// transpose (`:630-633`). Intermediate width is `spp * (dst_dim - 2)` (`:340-344`).
#[allow(clippy::too_many_arguments)] // mirrors Skia's matrix + descriptor parameter set
pub fn rasterize_lcd_intermediate(
    contours: &[Vec<[Fixed; 2]>],
    origin: (i32, i32),
    dst_width: usize,
    dst_height: usize,
    phase: (u32, u32),
    vertical: bool,
    spp: usize,
    fill: FillRule,
) -> Vec<u8> {
    rasterize_lcd_intermediate_with_mode(
        contours,
        origin,
        dst_width,
        dst_height,
        phase,
        vertical,
        spp,
        fill,
        CoverageMode::ExactArea,
    )
}

/// Mode-selectable form of [`rasterize_lcd_intermediate`]. The 4x matrix, Y-event
/// subdivision, winding walk and FIR input layout are shared; only the coverage
/// integrator is selected by `mode`.
#[allow(clippy::too_many_arguments)] // mirrors Skia's matrix + descriptor parameter set
pub fn rasterize_lcd_intermediate_with_mode(
    contours: &[Vec<[Fixed; 2]>],
    origin: (i32, i32),
    dst_width: usize,
    dst_height: usize,
    phase: (u32, u32),
    vertical: bool,
    spp: usize,
    fill: FillRule,
    mode: CoverageMode,
) -> Vec<u8> {
    let spp_f = spp as Fixed;
    let phase_x = (phase.0 as Fixed) * (FIXED_ONE / 4);
    let phase_y = (phase.1 as Fixed) * (FIXED_ONE / 4);
    // Skia's matrix constants are in *device pixels*: `-spp*(left+1)` and `-top`.
    // Convert the integer origin to 16.16 before applying them.
    let left_fixed = origin.0 as Fixed * FIXED_ONE;
    let top_fixed = origin.1 as Fixed * FIXED_ONE;
    let transformed: Vec<Vec<[Fixed; 2]>> = contours
        .iter()
        .map(|c| {
            c.iter()
                .map(|&[x, y]| {
                    let px = x + phase_x;
                    let py = y + phase_y;
                    if vertical {
                        [spp_f * (py - (top_fixed + FIXED_ONE)), px - left_fixed]
                    } else {
                        [spp_f * (px - (left_fixed + FIXED_ONE)), py - top_fixed]
                    }
                })
                .collect()
        })
        .collect();
    let (iw, ih) = if vertical {
        (dst_height.saturating_sub(2) * spp, dst_width)
    } else {
        (dst_width.saturating_sub(2) * spp, dst_height)
    };
    rasterize_a8_fixed_with_mode(&transformed, iw, ih, fill, mode)
}

/// Full 1:1 pipeline from a device-space outline to a final A8/LCD16 mask.
///
/// Order (mirrors `SkScalerContext::GenerateImageFromPath`, `:594-705`):
/// 1. rasterize the 4x A8 intermediate (or 1x for plain A8),
/// 2. FIR reconstruction (12-tap, or 3x/5-tap when `filter_3x` is set),
/// 3. optional BGR reversal, A8-from-LCD average, LUT application,
/// 4. 5-6-5 packing and vertical transpose.
#[derive(Copy, Clone, Debug, Default)]
pub struct MaskOptions {
    pub bgr: bool,
    pub vertical: bool,
    pub a8_from_lcd: bool,
    pub filter_3x: bool,
    pub fill: FillRule,
}

#[allow(clippy::too_many_arguments)] // outline + glyph rect + phase + colour + descriptor
pub fn generate_mask(
    contours: &[Vec<[Fixed; 2]>],
    origin: (i32, i32),
    width: usize,
    height: usize,
    phase: (u32, u32),
    color: [u8; 3],
    gamma: &GammaTables,
    options: MaskOptions,
) -> Mask {
    let pre = gamma.pre_blend(color);
    // SkScalerContext.cpp:622-626: 3 samples/px only for LCD16 with the build flag;
    // A8-from-LCD always uses 4.
    let spp = if options.filter_3x && !options.a8_from_lcd {
        3
    } else {
        4
    };
    let src = rasterize_lcd_intermediate(
        contours,
        origin,
        width,
        height,
        phase,
        options.vertical,
        spp,
        options.fill,
    );
    let out_width = if options.vertical { height } else { width };
    let src_h = if options.vertical { width } else { height };
    let sample_width = out_width.saturating_sub(2) * spp;
    let mut rows = Vec::with_capacity(src_h);
    for y in 0..src_h {
        let row = &src[y * sample_width..(y + 1) * sample_width];
        let triple = if spp == 3 {
            pack_3x_h_row(row, sample_width, out_width, options.bgr)
        } else {
            pack_4x_h_row(row, sample_width, out_width, options.bgr)
        };
        rows.push(triple);
    }
    let mask = finish_fir_rows(&rows, &pre, gamma, options.a8_from_lcd);
    if options.vertical {
        match mask {
            Mask::Lcd16(v) => Mask::Lcd16(transpose_lcd16(&v, src_h, out_width)),
            other => other,
        }
    } else {
        mask
    }
}

/// Generate a plain (non-LCD) A8 mask: rasterize at 1x then apply the G LUT iff
/// applicable — `SkScalerContext.cpp:687-692`.
pub fn generate_a8_mask(
    contours: &[Vec<[Fixed; 2]>],
    width: usize,
    height: usize,
    color: [u8; 3],
    gamma: &GammaTables,
    fill: FillRule,
) -> Vec<u8> {
    let mut mask = rasterize_a8_fixed(contours, width, height, fill);
    let pre = gamma.pre_blend(color);
    if pre.is_applicable() {
        apply_lut_to_a8(
            &mut mask,
            width,
            height,
            width,
            gamma.table((pre.g_offset() / TABLE_WIDTH).min(NUM_TABLES - 1)),
        );
    }
    mask
}

/// Helper range used by tests that walk the FIR halo (`sample_x` loop bounds).
pub const fn fir_halo_range(sample_width: usize) -> Range<i64> {
    -4..(sample_width as i64 + 4)
}

// ---------------------------------------------------------------------------
// 7. Tests — fixed-input vectors from SKIA_TEXT_1TO1_SPEC.md section 5.1
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- V01/V02: colour primitives ------------------------------------
    #[test]
    fn v01_compute_luminance() {
        assert_eq!(compute_luminance([255, 0, 0]), 53);
        assert_eq!(compute_luminance([0, 255, 0]), 182);
        assert_eq!(compute_luminance([0, 0, 255]), 18);
    }

    #[test]
    fn v02_scale255_3bits() {
        let got: Vec<u8> = (0..8).map(|i| scale255(3, i)).collect();
        assert_eq!(got, vec![0, 36, 73, 109, 146, 182, 219, 255]);
        assert_eq!(scale255(1, 1), 0xFF);
        assert_eq!(scale255(2, 1), 0x55);
        assert_eq!(scale255(4, 1), 0x11);
    }

    // ---- V03/V04/V05/V07: correcting LUT -------------------------------
    #[test]
    fn v03_lut_black_src() {
        let spec = build_correcting_lut(0, 0.5, 0.0);
        // The spec's V03 numbers were computed with raw contrast 0.5 (see report).
        assert_eq!(
            [spec[0], spec[32], spec[64], spec[96], spec[128], spec[192], spec[255]],
            [0, 21, 43, 66, 91, 146, 255]
        );
        // True Skia path: InternalContrastFromExternal(0.5)==128, then dequantized.
        let skia = build_correcting_lut(0, external_contrast_from_internal(128), 0.0);
        assert_eq!(
            [skia[0], skia[32], skia[64], skia[96], skia[128], skia[192], skia[255]],
            [0, 21, 44, 67, 91, 146, 255]
        );
        assert_eq!(internal_contrast_from_external(0.5), 128);
    }

    #[test]
    fn v04_lut_white_src() {
        let t = build_correcting_lut(255, external_contrast_from_internal(128), 0.0);
        assert_eq!(
            [t[0], t[64], t[128], t[192], t[255]],
            [0, 137, 188, 225, 255]
        );
    }

    #[test]
    fn v05_v07_quantization_and_guard() {
        assert_eq!(internal_contrast_from_external(0.5), 128);
        assert!((external_contrast_from_internal(128) - 128.0 / 255.0).abs() < 1e-7);
        assert_eq!(internal_gamma_from_external(0.0), 0);
        assert_eq!(external_gamma_from_internal(0), 0.0);
        // Discontinuity guard: with contrast 0 the table is identity (within 1 LSB).
        let t = build_correcting_lut(128, 0.0, 0.0);
        for i in 0..256 {
            assert!(
                t[i] as i32 - i as i32 <= 1 && i as i32 - t[i] as i32 <= 1,
                "i={}",
                i
            );
        }
        // The guard's threshold is 1/256; min |src-dst| for integer srcI is 1/255.
        for src_i in 0..=255u8 {
            let src = src_i as f32 / 255.0;
            assert!((src - (1.0 - src)).abs() >= 1.0 / 256.0);
        }
    }

    // ---- V06: contrast --------------------------------------------------
    #[test]
    fn v06_apply_contrast() {
        let a = apply_contrast(0.25, 0.5);
        assert!((a - 0.34375).abs() < 1e-6);
        assert_eq!(round2int(255.0 * a), 88);
    }

    // ---- V08/V09: LCD blit ---------------------------------------------
    #[test]
    fn v08_lcd_alpha_rule() {
        // srcAlpha=128 -> srcA=129 -> srcA-1=128. Spec's 5-bit coverages 17/34/51.
        assert_eq!(lcd_alpha_rule(128, 200, [17, 34, 51]), 17); // 128 < 200 -> min
        assert_eq!(lcd_alpha_rule(128, 100, [17, 34, 51]), 51); // 128 >= 100 -> max
                                                                // Opaque source always uses max.
        let dst = PmColor {
            a: 200,
            r: 10,
            g: 20,
            b: 30,
        };
        let src = PmColor {
            a: 255,
            r: 100,
            g: 120,
            b: 140,
        };
        let mask = pack_888_to_rgb16(128, 128, 128);
        let out = blend_lcd16_opaque(
            src,
            dst,
            mask,
            PmColor {
                a: 255,
                r: 255,
                g: 255,
                b: 255,
            },
        );
        assert!(out.a > dst.a);
    }

    #[test]
    fn v09_blend_32() {
        assert_eq!(upscale_31_to_32(31), 32);
        assert_eq!(blend_32(255, 0, 32), 255);
        assert_eq!(blend_32(0, 255, 0), 255);
        assert_eq!(blend_32(255, 0, 0), 0);
        assert_eq!(blend_32(255, 0, 16), 127);
    }

    #[test]
    fn v09_div255_exact() {
        assert_eq!(div255(255 * 255), 255);
        assert_eq!(div255(0), 0);
        assert_eq!(div255(128), 1); // (128+128)*257>>16 = 1
        assert_eq!(div255(127), 0);
        assert_eq!(src_over_u8(0, 255), 255);
        assert_eq!(src_over_u8(255, 0), 255);
    }

    // ---- V10/V11/V12/V13: FIR + packing --------------------------------
    #[test]
    fn v10_fir_sums_and_uniform() {
        assert_eq!(FIR_R.iter().sum::<u32>(), 272);
        assert_eq!(FIR_G.iter().sum::<u32>(), 272);
        assert_eq!(FIR_B.iter().sum::<u32>(), 272);
        // Long enough that every one of the 12 FIR taps lands on a real sample.
        let src = vec![255u8; 16];
        let row = pack_4x_h_row(&src, 16, 6, false);
        // sample_x = -4,0,4,8,12,16; at sample_x=4 the full 12-tap sum is 272*255
        // which clamps to 255. Edge outputs legitimately see the zero halo.
        assert_eq!(row[2], [255, 255, 255]);
    }

    #[test]
    fn v11_fir_sliding() {
        let src = [255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0];
        let row = pack_4x_h_row(&src, 12, 5, false);
        // V11 enumerates sample_x = 0,4,8, which are row indices 1,2,3.
        assert_eq!(row[1], [104, 127, 134]);
        assert_eq!(row[2], [135, 135, 135]);
        assert_eq!(row[3], [130, 111, 73]);
    }

    #[test]
    fn v12_pack_3x() {
        assert_eq!(FIR_3X.iter().sum::<u32>(), 256);
        assert_eq!(FIR_3X, [0x08, 0x4D, 0x56, 0x4D, 0x08]); // spec's tap weights
                                                            // 9 samples => outputs at sample_x = -3,0,3,6,9; the sample_x=3 output has
                                                            // channel centers 3,4,5 with all 5 taps in range.
        let uniform = [255u8; 9];
        let r = pack_3x_h_row(&uniform, 9, 5, false);
        assert_eq!(r[2], [255, 255, 255]);
        // Skia computes `sum >> 8` on weight*sample: 86*255>>8 = 85, 77*255>>8 = 76,
        // 8*255>>8 = 7. The spec's V12 numbers (86/77/8) are the raw tap weights.
        let mut impulse = [0u8; 9];
        impulse[5] = 255; // center of channel 2 at sample_x=3
        let r = pack_3x_h_row(&impulse, 9, 5, false);
        assert_eq!(r[2], [7, 76, 85]);
        let mut ip1 = [0u8; 9];
        ip1[4] = 255; // center of channel 1 at sample_x=3
        let r = pack_3x_h_row(&ip1, 9, 5, false);
        assert_eq!(r[2], [76, 85, 76]);
        let mut ip2 = [0u8; 9];
        ip2[3] = 255;
        let r = pack_3x_h_row(&ip2, 9, 5, false);
        assert_eq!(r[2], [85, 76, 7]);
    }

    #[test]
    fn v13_bw_pack() {
        let a = [0u8, 127, 128, 255, 1, 254, 64, 200];
        assert_eq!(pack_8_to_1(&a), 0x35);
        let row = [0u8, 127, 128, 255, 1, 254, 64, 200];
        let packed = pack_a8_to_a1(&row, 8, 1, 8);
        assert_eq!(packed, vec![0x35]);
    }

    // ---- V14/V15/V16: phase --------------------------------------------
    #[test]
    fn v14_phase_pack() {
        let p = PackedGlyphId::from_id(0x1234);
        let q = PackedGlyphId::from_point(p.glyph_id(), 1.25, 2.75, 3, 3 << 18);
        assert_eq!(q.value(), 0xC_48D1);
        assert_eq!(q.sub_x(), 1);
        assert_eq!(q.sub_y(), 3);
        let r = PackedGlyphId::from_phase(0x1234, 1, 3);
        assert_eq!(r, q);
        assert_eq!(q.sub_x_fixed(), 1 << 14);
        assert_eq!(q.sub_y_fixed(), 3 << 14);
    }

    #[test]
    fn v15_rounding_spec() {
        let s = RoundingSpec::new(false, AxisAlignment::None);
        assert_eq!(s.half_axis_sample_freq, (0.5, 0.5));
        assert_eq!(s.ignore_position_field_mask, (0, 0));
        let s = RoundingSpec::new(true, AxisAlignment::X);
        assert_eq!(s.half_axis_sample_freq, (0.125, 0.5));
        assert_eq!(s.ignore_position_field_mask, (3, 0));
        let s = RoundingSpec::new(true, AxisAlignment::Y);
        assert_eq!(s.half_axis_sample_freq, (0.5, 0.125));
        assert_eq!(s.ignore_position_field_mask, (0, 3 << 18));
        let s = RoundingSpec::new(true, AxisAlignment::None);
        assert_eq!(s.half_axis_sample_freq, (0.125, 0.125));
        assert_eq!(s.ignore_position_field_mask, (3, 3 << 18));
    }

    #[test]
    fn v16_position_path() {
        // non-subpixel: mapped (1.75, 3.25) -> floor (1,3), phase (0,0)
        let s = RoundingSpec::new(false, AxisAlignment::None);
        let (p, fx, fy) = s.quantize(7, 1.25, 2.75);
        assert_eq!((fx, fy), (1, 3));
        assert_eq!((p.sub_x(), p.sub_y()), (0, 0));
        // subpixel kNone: mapped (1.375, 2.875) -> floor (1,2), phase (1,3)
        let s = RoundingSpec::new(true, AxisAlignment::None);
        let (p, fx, fy) = s.quantize(7, 1.25, 2.75);
        assert_eq!((fx, fy), (1, 2));
        assert_eq!((p.sub_x(), p.sub_y()), (1, 3));
    }

    // ---- Coverage: exact bytes for synthetic axis-aligned polygons ------
    #[test]
    fn coverage_rect_integer_is_full() {
        // iRect width 4, height 1, left=-1, top=0. Outline x in [0,2], y in [0,1]
        // maps to intermediate [0,8] x [0,1] -> all 8 samples fully covered.
        let contour = vec![
            [to_fixed(0.0), to_fixed(0.0)],
            [to_fixed(2.0), to_fixed(0.0)],
            [to_fixed(2.0), to_fixed(1.0)],
            [to_fixed(0.0), to_fixed(1.0)],
        ];
        let a8 = rasterize_4x_a8_fixed(&[contour], (-1, 0), 4, 1, (0, 0), false, FillRule::EvenOdd);
        assert_eq!(a8, vec![255; 8]);
        let rows = pack_4x_h_rows(&a8, 8, 1, false);
        assert_eq!(rows[0].len(), 4);
        // sample_x=-4,0,4,8. With only 8 intermediate samples the FIR halo is
        // truncated at both ends (zero outside), so the edge channels are partial.
        assert_eq!(
            rows[0],
            vec![[5, 31, 92], [178, 239, 255], [255, 239, 178], [92, 31, 5]]
        );
    }

    #[test]
    fn coverage_rect_half_pixel_phase() {
        // Phase (2,0) shifts the outline by 0.5 px right -> intermediate [2,10].
        // Samples 0,1 empty; 2..7 full.
        let contour = vec![
            [to_fixed(0.0), to_fixed(0.0)],
            [to_fixed(2.0), to_fixed(0.0)],
            [to_fixed(2.0), to_fixed(1.0)],
            [to_fixed(0.0), to_fixed(1.0)],
        ];
        let a8 = rasterize_4x_a8_fixed(
            &[contour.clone()],
            (-1, 0),
            4,
            1,
            (2, 0),
            false,
            FillRule::EvenOdd,
        );
        assert_eq!(a8, vec![0, 0, 255, 255, 255, 255, 255, 255]);
        // With phase (1,0) (0.25 px) the first sample is still empty at the boundary.
        let a8 = rasterize_4x_a8_fixed(&[contour], (-1, 0), 4, 1, (1, 0), false, FillRule::EvenOdd);
        assert_eq!(a8[0], 0);
        assert_eq!(&a8[1..], &[255; 7]);
    }

    #[test]
    fn coverage_partial_cell_area_exact() {
        // 1x1 cell, rectangle covering exactly half its width -> alpha = round(255/2)=128.
        let contour = vec![
            [to_fixed(0.0), to_fixed(0.0)],
            [to_fixed(0.5), to_fixed(0.0)],
            [to_fixed(0.5), to_fixed(1.0)],
            [to_fixed(0.0), to_fixed(1.0)],
        ];
        let a8 = rasterize_a8_fixed(&[contour], 1, 1, FillRule::EvenOdd);
        assert_eq!(a8, vec![128]);
        // Quarter width -> round(255/4) = 64.
        let contour = vec![
            [to_fixed(0.0), to_fixed(0.0)],
            [to_fixed(0.25), to_fixed(0.0)],
            [to_fixed(0.25), to_fixed(1.0)],
            [to_fixed(0.0), to_fixed(1.0)],
        ];
        let a8 = rasterize_a8_fixed(&[contour], 1, 1, FillRule::EvenOdd);
        assert_eq!(a8, vec![64]);
    }

    #[test]
    fn coverage_sloped_edge_within_one_lsb() {
        // Triangle covering half of a cell: expect 128 within +/-1/255.
        let contour = vec![
            [to_fixed(0.0), to_fixed(0.0)],
            [to_fixed(1.0), to_fixed(1.0)],
            [to_fixed(0.0), to_fixed(1.0)],
        ];
        let a8 = rasterize_a8_fixed(&[contour], 1, 1, FillRule::EvenOdd);
        assert!(
            a8[0] as i32 - 128 >= -1 && a8[0] as i32 - 128 <= 1,
            "got {}",
            a8[0]
        );
    }

    #[test]
    fn edges_starting_mid_row_do_not_extrapolate() {
        // Triangle A(0,0.25), B(1,0), C(1,1): two edges begin partway into row 0.
        // Skia subdivides scanlines at edge Y-events (SkScan_AAAPath.cpp:1493,
        // 1502-1510,1632-1638); extrapolating them across the whole row would add
        // spurious crossings and corrupt coverage. Exact area in cell (0,0):
        //   y in [0,0.25]: width = 4y  -> 0.125
        //   y in [0.25,1]: width = 1-(y-0.25)/0.75 -> 0.375
        // total 0.5 -> round(255*0.5) = 128.
        let contour = vec![
            [to_fixed(0.0), to_fixed(0.25)],
            [to_fixed(1.0), to_fixed(0.0)],
            [to_fixed(1.0), to_fixed(1.0)],
        ];
        let a8 = rasterize_a8_fixed(&[contour], 1, 1, FillRule::NonZero);
        assert!((a8[0] as i32 - 128).abs() <= 1, "got {}", a8[0]);
    }

    // ---- Global-winding regression vectors (glyph counters) -------------
    // Axis-aligned ring: a helper returning one contour. `down_first=true`
    // traverses (x0,y0)->(x0,y1) first (downward edge = +1, SkEdge.h:47-50);
    // `false` starts with the horizontal top edge, giving the opposite winding.
    fn rect(x0: f64, y0: f64, x1: f64, y1: f64, down_first: bool) -> Vec<[Fixed; 2]> {
        let (x0, y0, x1, y1) = (
            to_fixed(x0 as f32),
            to_fixed(y0 as f32),
            to_fixed(x1 as f32),
            to_fixed(y1 as f32),
        );
        if down_first {
            vec![[x0, y0], [x0, y1], [x1, y1], [x1, y0]]
        } else {
            vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
        }
    }

    #[test]
    fn hole_outer_plus_opposite_inner_is_empty() {
        // Outer square [0,4]^2, inner square [1,3]^2 wound the opposite way.
        // Nonzero winding must cancel inside the hole: row 2 = [255,0,0,255,0].
        let contours = vec![
            rect(0.0, 0.0, 4.0, 4.0, true),
            rect(1.0, 1.0, 3.0, 3.0, false),
        ];
        let a8 = rasterize_a8_fixed(&contours, 5, 5, FillRule::NonZero);
        for y in 0..5 {
            let row = &a8[y * 5..(y + 1) * 5];
            let expected: &[u8] = match y {
                1 | 2 => &[255, 0, 0, 255, 0],     // counter rows
                0 | 3 => &[255, 255, 255, 255, 0], // bowl rows
                _ => &[0, 0, 0, 0, 0],             // outside the outer square
            };
            assert_eq!(row, expected, "row {}", y);
        }
    }

    #[test]
    fn glyph_e_like_counter_is_empty() {
        // Same topology as a 24px MiSans `e`: one outer bowl contour plus one
        // opposite-wound counter. Every counter pixel must be empty (coverage 0),
        // every bowl pixel solid (255) — the shader agent's probe showed a blob.
        let outer = rect(0.0, 0.0, 24.0, 24.0, true);
        let counter = rect(8.0, 7.0, 17.0, 17.0, false);
        let a8 = rasterize_a8_fixed(&[outer, counter], 24, 24, FillRule::NonZero);
        for y in 0..24 {
            for x in 0..24 {
                let v = a8[y * 24 + x];
                let in_counter = (8..17).contains(&x) && (7..17).contains(&y);
                let expected = if in_counter { 0 } else { 255 };
                assert_eq!(v, expected, "pixel ({},{}) counter={}", x, y, in_counter);
            }
        }
    }

    #[test]
    fn nonzero_vs_evenodd_overlapping_contours() {
        // Two SAME-direction contours: nonzero fills the overlap (w=2),
        // even-odd clears it (parity 2). This distinguishes the two rules and
        // proves the winding walk is global rather than per contour.
        let contours = vec![
            rect(0.0, 0.0, 4.0, 4.0, true),
            rect(1.0, 0.0, 3.0, 4.0, true),
        ];
        let nz = rasterize_a8_fixed(&contours, 5, 4, FillRule::NonZero);
        let eo = rasterize_a8_fixed(&contours, 5, 4, FillRule::EvenOdd);
        assert_eq!(&nz[2 * 5..3 * 5], &[255, 255, 255, 255, 0]);
        assert_eq!(&eo[2 * 5..3 * 5], &[255, 0, 0, 255, 0]);
    }

    #[test]
    fn hole_survives_4x_fir_generate_mask() {
        // The 4x path (rasterize_lcd_intermediate -> FIR -> generate_mask) must
        // use the same global winding. Outline [0,8]x[0,1] with a [1,7] counter,
        // iRect left=-1 => intermediate width 32, samples 4..27 are the hole.
        // The counter is 6 sub-samples wider than the 12-tap FIR halo, so an
        // output centered in it sees only zero samples.
        let contours = vec![
            rect(0.0, 0.0, 8.0, 1.0, true),
            rect(1.0, 0.0, 7.0, 1.0, false),
        ];
        let a8 = rasterize_4x_a8_fixed(&contours, (-1, 0), 10, 1, (0, 0), false, FillRule::NonZero);
        assert_eq!(&a8[4..28], &[0u8; 24]);
        assert_eq!(&a8[0..4], &[255u8; 4]);
        assert_eq!(&a8[28..32], &[255u8; 4]);
        // FIR output at sample_x=16 (index 5) reads samples 12..23 (all hole).
        let linear = GammaTables::linear();
        let opts = MaskOptions {
            fill: FillRule::NonZero,
            ..Default::default()
        };
        let mask = generate_mask(
            &contours,
            (-1, 0),
            10,
            1,
            (0, 0),
            [255, 255, 255],
            &linear,
            opts,
        );
        match mask {
            Mask::Lcd16(v) => {
                assert_eq!(v.len(), 10);
                assert_eq!(v[5], 0, "counter pixel must be empty, got {:04X}", v[5]);
                assert_ne!(v[1], 0);
                assert_ne!(v[8], 0);
            }
            other => panic!("expected LCD16, got {:?}", other),
        }
    }

    #[test]
    fn gamma_tables_and_565_pipeline() {
        let g = GammaTables::new(0.5, 0.0);
        assert!(g.is_applicable());
        assert_eq!(g.as_bytes().len(), 2048);
        assert_eq!(g.contrast_internal(), 128);
        assert_eq!(g.gamma_internal(), 0);
        let pre = g.pre_blend([255, 255, 255]);
        assert!(pre.is_applicable());
        assert_eq!(pre.r_offset(), 7 * 256);
        let linear = GammaTables::linear();
        assert!(!linear.is_applicable());
        assert_eq!(pack_888_to_rgb16(255, 255, 255), 0xFFFF);
        assert_eq!(pack_888_to_rgb16(0, 0, 0), 0);
        assert_eq!(unpack_rgb16_to_5bit(0xFFFF), [31, 31, 31]);
    }

    // ---- End-to-end mask bytes on synthetic glyph outlines -------------
    fn unit_rect() -> Vec<[Fixed; 2]> {
        vec![
            [to_fixed(0.0), to_fixed(0.0)],
            [to_fixed(2.0), to_fixed(0.0)],
            [to_fixed(2.0), to_fixed(1.0)],
            [to_fixed(0.0), to_fixed(1.0)],
        ]
    }

    #[test]
    fn end_to_end_lcd16_exact_bytes() {
        let linear = GammaTables::linear();
        let opts = MaskOptions {
            fill: FillRule::EvenOdd,
            ..Default::default()
        };
        let mask = generate_mask(
            &[unit_rect()],
            (-1, 0),
            4,
            1,
            (0, 0),
            [255, 255, 255],
            &linear,
            opts,
        );
        // pack_4x_h_row bytes are [5,31,92],[178,239,255],[255,239,178],[92,31,5];
        // LUT is identity; SkPack888ToRGB16 truncates r>>3,g>>2,b>>3.
        assert_eq!(mask, Mask::Lcd16(vec![0x00EB, 0xB77F, 0xFF76, 0x58E0]));
    }

    #[test]
    fn end_to_end_a8_from_lcd_lut_order() {
        // A8-from-LCD: `(r+g+b)/3` first, then the G LUT only (SkScalerContext.cpp:430-435).
        let g = GammaTables::new(0.5, 0.0);
        let pre = g.pre_blend([255, 255, 255]);
        let opts = MaskOptions {
            a8_from_lcd: true,
            fill: FillRule::EvenOdd,
            ..Default::default()
        };
        let mask = generate_mask(
            &[unit_rect()],
            (-1, 0),
            4,
            1,
            (0, 0),
            [255, 255, 255],
            &g,
            opts,
        );
        let average = [42u8, 224, 224, 42]; // 128/3, 672/3, 672/3, 128/3
        let expected: Vec<u8> = average
            .iter()
            .map(|&a| g.apply_channel(&pre, 1, a))
            .collect();
        assert_eq!(mask, Mask::A8(expected.clone()));
        // The LUT is a real transform here, not an identity.
        assert_ne!(average[1], expected[1]);
    }

    #[test]
    fn phase_band_exact_bytes() {
        // Phase shifts the outline by sx/4 device px. For phases 0..3 the first
        // intermediate samples are [255...], [0,255...], [0,0,255...], [0,0,0,255...]
        // at the left edge; assert exact bytes and the <=1/255 band of the whole row.
        for sx in 0..4u32 {
            let a8 = rasterize_4x_a8_fixed(
                &[unit_rect()],
                (-1, 0),
                4,
                1,
                (sx, 0),
                false,
                FillRule::EvenOdd,
            );
            let mut shifted = vec![0u8; sx as usize];
            shifted.extend_from_slice(&vec![255u8; 8][..(8 - sx as usize)]);
            assert_eq!(a8, shifted, "phase sx={}", sx);
        }
        // Fractional (non-grid-aligned) vertical edge: each phase shifts the edge
        // by sx/4 px. Compare every cell to the exact analytic area coverage with a
        // 1/255 tolerance (the acceptance band of SKIA_TEXT_1TO1_SPEC.md section 5.3).
        let x0 = 0.1f64;
        let x1 = 2.1f64;
        let contour = vec![
            [to_fixed(x0 as f32), to_fixed(0.0)],
            [to_fixed(x1 as f32), to_fixed(0.0)],
            [to_fixed(x1 as f32), to_fixed(1.0)],
            [to_fixed(x0 as f32), to_fixed(1.0)],
        ];
        for sx in 0..4u32 {
            let a8 = rasterize_4x_a8_fixed(
                &[contour.clone()],
                (-1, 0),
                4,
                1,
                (sx, 0),
                false,
                FillRule::EvenOdd,
            );
            let shift = sx as f64 / 4.0;
            for (i, &got) in a8.iter().enumerate() {
                // Intermediate cell i spans device x in [i/4, (i+1)/4].
                let lo = i as f64 / 4.0;
                let hi = lo + 0.25;
                let covered = (hi.min(x1 + shift) - lo.max(x0 + shift)).max(0.0);
                let ideal = (255.0 * covered / 0.25 + 0.5).floor().min(255.0) as i32;
                assert!(
                    (got as i32 - ideal).abs() <= 1,
                    "sx={} cell={} got={} ideal={}",
                    sx,
                    i,
                    got,
                    ideal
                );
            }
        }
    }

    #[test]
    fn lcd_blend_exact_bytes() {
        // 565 mask with all channels = 16 (5-bit) -> upscale(16)=17;
        // srcA=256 -> 17*256>>8=17; dstA=200 => srcA-1=255 >= 200 -> max branch.
        let mask = pack_888_to_rgb16(128, 128, 128); // r5=g5=b5=16
        let cov = unpack_rgb16_to_5bit(mask);
        assert_eq!(cov, [16, 16, 16]);
        let src = PmColor {
            a: 255,
            r: 200,
            g: 100,
            b: 50,
        };
        let dst = PmColor {
            a: 200,
            r: 10,
            g: 20,
            b: 30,
        };
        let out = blend_lcd16(255, src, dst, mask);
        let c = upscale_31_to_32(16) * 256 >> 8; // 17
        let expected = PmColor {
            a: blend_32(0xFF, dst.a, c),
            r: blend_32(src.r, dst.r, c),
            g: blend_32(src.g, dst.g, c),
            b: blend_32(src.b, dst.b, c),
        };
        assert_eq!(out, expected);
        assert_eq!(blend_lcd16(255, src, dst, 0), dst); // mask==0 short-circuit
        assert_eq!(
            blend_lcd16_opaque(
                src,
                dst,
                0xFFFF,
                PmColor {
                    a: 255,
                    r: 1,
                    g: 2,
                    b: 3
                }
            ),
            PmColor {
                a: 255,
                r: 1,
                g: 2,
                b: 3
            }
        );
    }

    #[test]
    fn fir_halo_and_bgr() {
        assert_eq!(fir_halo_range(8), -4..12);
        let src = [255u8; 8];
        let rgb = pack_4x_h_row(&src, 8, 3, false);
        let bgr = pack_4x_h_row(&src, 8, 3, true);
        for i in 0..3 {
            assert_eq!(bgr[i], [rgb[i][2], rgb[i][1], rgb[i][0]]);
        }
    }

    // ---- V17: opt-in Skia trapezoid alpha vectors -------------------------- //
    #[test]
    fn skia_trapezoid_alpha_formulas() {
        // `trapezoid_to_alpha`, SkScan_AAAPath.cpp:562-566: truncating `/256`.
        assert_eq!(skia_trapezoid_to_alpha(FIXED_ONE, FIXED_ONE), 256);
        assert_eq!(skia_trapezoid_to_alpha(FIXED_ONE / 2, FIXED_ONE / 2), 128);
        assert_eq!(skia_trapezoid_to_alpha(FIXED_ONE / 4, FIXED_ONE / 2), 96);
        // `partial_triangle_to_alpha`, :568-586 (three >>11, then >>8 & 0xFF).
        assert_eq!(skia_partial_triangle_to_alpha(FIXED_ONE, FIXED_ONE), 128);
        assert_eq!(
            skia_partial_triangle_to_alpha(FIXED_ONE / 2, FIXED_ONE / 2),
            16
        );
        // `get_partial_alpha` / `fixed_to_alpha`, :588-602.
        assert_eq!(skia_get_partial_alpha(128, 128), 64);
        assert_eq!(skia_fixed_to_alpha(FIXED_ONE), 255); // not 256
        assert_eq!(skia_fixed_to_alpha(FIXED_ONE / 2), 128);
        // `blit_trapezoid_row` single-cell branch, :874-884 / :923-933.
        assert_eq!(
            skia_trapezoid_cell_alpha(0, FIXED_ONE, 0, FIXED_ONE, 255),
            255
        );
        assert_eq!(
            skia_trapezoid_cell_alpha(0, FIXED_ONE / 2, 0, FIXED_ONE / 2, 255),
            skia_get_partial_alpha(skia_trapezoid_to_alpha(FIXED_ONE / 2, FIXED_ONE / 2), 255)
        );
    }

    #[test]
    fn skia_mode_is_opt_in_and_default_bytes_are_unchanged() {
        // A cell-aligned rectangle: both integrators must produce full coverage.
        let rect = vec![
            [to_fixed(1.0), to_fixed(0.0)],
            [to_fixed(3.0), to_fixed(0.0)],
            [to_fixed(3.0), to_fixed(2.0)],
            [to_fixed(1.0), to_fixed(2.0)],
        ];
        let exact = rasterize_a8_fixed(&[rect.clone()], 4, 2, FillRule::NonZero);
        let explicit = rasterize_a8_fixed_with_mode(
            &[rect.clone()],
            4,
            2,
            FillRule::NonZero,
            CoverageMode::ExactArea,
        );
        let skia = rasterize_skia_edges_fixed_with_mode(
            &[rect],
            4,
            2,
            FillRule::NonZero,
            CoverageMode::SkiaTrapezoid,
        );
        assert_eq!(exact, explicit, "default path must remain byte-identical");
        assert_eq!(exact, vec![0, 255, 255, 0, 0, 255, 255, 0]);
        assert_eq!(skia, exact, "full cells must saturate identically");

        // A half-cell sloped triangle: Skia's approximate alpha differs from the
        // exact rounded area (that is the whole point of the opt-in mode).
        let tri = vec![
            [to_fixed(0.0), to_fixed(0.0)],
            [to_fixed(1.0), to_fixed(0.0)],
            [to_fixed(1.0), to_fixed(1.0)],
        ];
        let a = rasterize_a8_fixed_with_mode(
            &[tri.clone()],
            1,
            1,
            FillRule::NonZero,
            CoverageMode::ExactArea,
        );
        let b = rasterize_a8_fixed_with_mode(
            &[tri],
            1,
            1,
            FillRule::NonZero,
            CoverageMode::SkiaTrapezoid,
        );
        assert_ne!(
            a, b,
            "Skia's trapezoid alpha must not silently become exact area"
        );
        assert!(
            b[0] <= a[0] + 1,
            "Skia truncates: it cannot exceed exact by >1"
        );
    }
}
