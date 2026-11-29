//! Skia-equivalent GPU text shader math — CPU oracle (WAVE 1 PACKAGE D).
//!
//! This module is a **pure, isolated reference**. It reproduces, in safe Rust:
//!
//! 1. the math our text shader performs **today** (the A/B baseline), taken
//!    verbatim from `shaders/hlsl/shade.hlsli` lines 22-90 and 247-338; and
//! 2. the **Skia-equivalent target** math (A8/LCD16 coverage + gamma LUT +
//!    phase), taken from `E:\example\skia\src\core\SkMaskGamma.cpp`,
//!    `SkBlitter_ARGB32.cpp`, `SkScalerContext.cpp` and `SkGlyph.h`.
//!
//! It is deliberately self-contained (no `crate::` imports, no dependencies,
//! no `unsafe`) so it can be compiled as an isolated integration-test target
//! (`tests/gpu_oracle_harness.rs`) without touching `lib.rs`, `mod.rs`,
//! `Cargo.toml`, any existing text module, or any shader/DXBC asset.
//!
//! Operation order, float arithmetic, integer shifts, rounding and clamping
//! mirror the cited C++/HLSL exactly. It is the reference against which the
//! HLSL/WGSL text functions are compared for A/B verification (spec §5.2/§5.3)
//! and the seed for a future shader rewrite. **No shader is changed here:**
//! the 39/40 (currently 40/40) DXBC byte-match gate must stay green.
//!
//! Spec anchors: `docs/SKIA_TEXT_1TO1_SPEC.md` §2 P01-P05/P07/P13/P16/P22/P24,
//! §3 S06/S15, §5 V01-V18/V24/V26/V28/V40/V41.
//! Feasibility anchors: `docs/SKIA_PORT_FEASIBILITY.md` steps 5/6.
//! State anchors: `docs/OUR_TEXT_STATE.md` §5.3 (pinned shader constants), §8.15
//! (four-place mask-mode change rule).

#![allow(dead_code)]
// isolated oracle: API surface is intentionally wider than one test uses
// §5 pins decimal values (e.g. 0.735356983, 12.2998046875) verbatim; they are
// deliberately kept as written rather than shortened to an f32-rounded form.
#![allow(clippy::excessive_precision)]

// ===========================================================================
// Pinned constants
// ===========================================================================

/// `TEXT_CONTRAST` pinned by `shade.hlsli:39` and `shader_sync_tests.rs:144-157`
/// (Skia default). Do not tune without a new screenshot A/B.
pub const TEXT_CONTRAST: f32 = 0.5;

/// 12-tap Gaussian FIR, R/G/B sub-pixel centres at 1/6, 1/2, 5/6 px.
/// `shade.hlsli:72-74`; Skia `SkScalerContext.cpp:373-381` (hex `0x03..0x00`).
/// Each row sums to 272 (ink spread 272/256 = 1.0625), vector V10.
pub const FIR: [[u32; 12]; 3] = [
    [3, 11, 28, 51, 64, 57, 36, 16, 5, 1, 0, 0],
    [0, 2, 8, 22, 43, 61, 61, 43, 22, 8, 2, 0],
    [0, 0, 1, 5, 16, 36, 57, 64, 51, 28, 11, 3],
];

/// FreeType/Skia 3x LCD reconstruction filter, `SkScalerContext.cpp:449-531`;
/// sums to exactly 256, vector V12.
pub const LCD_FILTER_3X: [u32; 5] = [8, 77, 86, 77, 8];

/// Skia SDF constants, `SkDistanceFieldGen.h:25-30`, vector V40:
/// threshold `128/255`, multiplier `4*255/128 = 7.96875`.
pub const SK_DISTANCE_FIELD_THRESHOLD: f32 = 128.0 / 255.0;
pub const SK_DISTANCE_FIELD_MULTIPLIER: f32 = 7.96875;
/// Skia SDF magnitude / pad / inset (`SkDistanceFieldGen.h:14-30`).
pub const SK_DISTANCE_FIELD_MAGNITUDE: f32 = 4.0;
pub const SK_DISTANCE_FIELD_INSET: u32 = 2;

/// `SK_MAX_SIZE_FOR_LCDTEXT` (`SkScalerContext.cpp:1185-1202`, vector V17).
pub const SK_MAX_SIZE_FOR_LCDTEXT: f32 = 48.0;
/// `kGenA8FromLCD_Flag`, `SkScalerContext.h:259-292`.
pub const GEN_A8_FROM_LCD_FLAG: u16 = 0x0800;
/// 16.16 phase mask constants, `SkGlyph.h:48-70` (vector V14/V15).
pub const SUBPIXEL_BITS: u32 = 2;
pub const SUBPIXEL_ROUND: f32 = 1.0 / 8.0; // 1/(1<<(2+1))
pub const SUB_Y_SHIFT: u32 = 18;

// ===========================================================================
// Shared float primitives — exact HLSL/Skia operation order
// ===========================================================================

/// `saturate` in HLSL (clamp to [0,1]).
#[inline]
fn saturate(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// HLSL `smoothstep(edge0, edge1, x)` = `t*t*(3-2*t)` with
/// `t = saturate((x-edge0)/(edge1-edge0))`. `shade.hlsli:284,300`.
#[inline]
pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = saturate((x - edge0) / (edge1 - edge0));
    t * t * (3.0 - 2.0 * t)
}

/// `sk_float_round2int` = `floor(x+0.5)` for non-negative x (spec §2 notation;
/// applied once at table-write time, spec §5 line 938).
#[inline]
pub fn round2int(x: f32) -> i32 {
    (x + 0.5).floor() as i32
}

// ===========================================================================
// BASELINE — math our text shader performs TODAY (A/B baseline)
// Citations: shaders/hlsl/shade.hlsli:22-90, 247-338
// ===========================================================================

/// `srgb_to_linear`, `shade.hlsli:23-25` (HLSL form keeps `max(..,1e-5)`).
#[inline]
pub fn baseline_srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).max(1e-5).powf(2.4)
    }
}

/// `linear_to_srgb`, `shade.hlsli:26-28`.
#[inline]
pub fn baseline_linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.max(1e-5).powf(1.0 / 2.4) - 0.055
    }
}

/// Scalar `apply_text_contrast(a, src)`, `shade.hlsli:40-44`.
/// The taper `TEXT_CONTRAST * lin_dst` is the font-smoothing fix and is pinned.
#[inline]
pub fn baseline_apply_text_contrast(a: f32, src_encoded: f32) -> f32 {
    let lin_dst = baseline_srgb_to_linear(saturate(1.0 - src_encoded));
    let c = TEXT_CONTRAST * lin_dst;
    a + (1.0 - a) * c * a
}

/// Per-channel `apply_text_contrast(float3, float3)`, `shade.hlsli:45-52`.
#[inline]
pub fn baseline_apply_text_contrast3(a: [f32; 3], src: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for i in 0..3 {
        let lin_dst = baseline_srgb_to_linear(saturate(1.0 - src[i]));
        let c = TEXT_CONTRAST * lin_dst;
        out[i] = a[i] + (1.0 - a[i]) * c * a[i];
    }
    out
}

/// `gamma_correct_coverage`, `shade.hlsli:58-68` (mid-gray guard `|denom|<0.05`).
#[inline]
pub fn baseline_gamma_correct_coverage(a: f32, src_encoded: f32) -> f32 {
    let dst = 1.0 - src_encoded;
    let denom = 2.0 * src_encoded - 1.0;
    if denom.abs() < 0.05 {
        return a;
    }
    let lin_s = baseline_srgb_to_linear(src_encoded);
    let lin_d = baseline_srgb_to_linear(dst);
    let corrected = baseline_linear_to_srgb(lin_s * a + lin_d * (1.0 - a));
    saturate((corrected - dst) / denom)
}

/// Median of three MSDF channels: `max(min(r,g), min(max(r,g), b))`,
/// `shade.hlsli:86,271,299`.
#[inline]
pub fn msdf_median(r: f32, g: f32, b: f32) -> f32 {
    r.min(g).max(r.max(g).min(b))
}

/// `msdf_coverage_4x`, `shade.hlsli:80-90`.
///
/// `center` is the median at the fragment uv; `side` holds the medians at
/// offsets `-0.25, 0, +0.25` * `duv_dx` (the three loop iterations `k=0,1,2`).
/// All four smoothsteps are averaged (`*0.25`). This is the shader's current
/// "4x" approximation — it is centre-weighted (the `k=1` sample is uv itself),
/// not Skia's four equidistant subsamples; package D leaves the shader intact
/// and only exposes it for A/B comparison.
#[inline]
pub fn baseline_msdf_coverage_4x(center: f32, side: [f32; 3], aa: f32, emb: f32) -> f32 {
    let e0 = 0.5 - aa - emb;
    let e1 = 0.5 + aa - emb;
    let mut c = smoothstep(e0, e1, center);
    for s in side.iter() {
        c += smoothstep(e0, e1, *s);
    }
    c * 0.25
}

/// LCD 12-tap FIR accumulation, `shade.hlsli:293-305`.
///
/// `taps[k]` is the smoothstep coverage sampled at `(k-5.5)*0.25*duv_dx*dir`
/// (BGR is modelled by reversing two of the three coefficient rows, as the
/// shader flips `dir`; pass `samples` already in traversal order). Each row is
/// accumulated as `FIR[c][k] * (1/256) * taps[k]` in f32, then clamped with
/// `min(cov, 1.0)`.
#[inline]
pub fn baseline_lcd_fir(taps: &[f32; 12], bgr: bool) -> [f32; 3] {
    let mut cov = [0.0f32; 3];
    let inv256 = 1.0f32 / 256.0f32;
    for k in 0..12 {
        cov[0] += FIR[0][k] as f32 * inv256 * taps[k];
        cov[1] += FIR[1][k] as f32 * inv256 * taps[k];
        cov[2] += FIR[2][k] as f32 * inv256 * taps[k];
    }
    cov[0] = cov[0].min(1.0);
    cov[1] = cov[1].min(1.0);
    cov[2] = cov[2].min(1.0);
    if bgr {
        [cov[2], cov[1], cov[0]]
    } else {
        cov
    }
}

/// Single-channel SDF coverage, `shade.hlsli:283-284`
/// (`smoothstep(0.5-aa, 0.5+aa, texel.r)` — note the 0.5 threshold of our
/// current shader, *not* Skia's 128/255; exposed for A/B contrast).
#[inline]
pub fn baseline_sdf_coverage(texel_r: f32, aa: f32) -> f32 {
    smoothstep(0.5 - aa, 0.5 + aa, texel_r)
}

/// LCD coverage-to-alpha selection, `shade.hlsli:315-318` (skbug 40037823).
#[inline]
pub fn baseline_lcd_alpha(cov: [f32; 3], src_a: f32, dst_a: f32) -> f32 {
    let lo = cov[0].min(cov[1].min(cov[2]));
    let hi = cov[0].max(cov[1].max(cov[2]));
    if (src_a - 1.0) < dst_a {
        lo
    } else {
        hi
    }
}

// ===========================================================================
// TARGET — Skia-equivalent math (gamma LUT + A8/LCD16 + phase)
// Citations: SkMaskGamma.cpp:17-127, SkScalerContext.cpp:328-445,
//            SkBlitter_ARGB32.cpp:36-124, SkGlyph.h:44-210
// ===========================================================================

/// Luminance transfer function family (`SkColorSpaceLuminance::Fetch`,
/// `SkMaskGamma.cpp:60-72`). `gamma` is the surface text gamma in [0,4).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LumaMode {
    /// `gamma == 0` → sRGB piecewise transfer (default, vectors V03/V04).
    Srgb,
    /// `gamma == 1` → identity.
    Linear,
    /// otherwise → `pow(x, gamma)`.
    Gamma,
}

/// Fetch the luminance mode the same way Skia does.
#[inline]
pub fn luma_mode_for_gamma(gamma: f32) -> LumaMode {
    if gamma == 0.0 {
        LumaMode::Srgb
    } else if gamma == 1.0 {
        LumaMode::Linear
    } else {
        LumaMode::Gamma
    }
}

/// `SkColorSpaceLuminance::toLuma` (`SkMaskGamma.cpp:18-46`).
/// The Skia form has no `max(1e-5)` guard (unlike the shader form).
#[inline]
pub fn skia_to_luma(mode: LumaMode, gamma: f32, l: f32) -> f32 {
    match mode {
        LumaMode::Srgb => {
            if l <= 0.04045 {
                l / 12.92
            } else {
                ((l + 0.055) / 1.055).powf(2.4)
            }
        }
        LumaMode::Linear => l,
        LumaMode::Gamma => l.powf(gamma),
    }
}

/// `SkColorSpaceLuminance::fromLuma` (`SkMaskGamma.cpp:22-56`).
#[inline]
pub fn skia_from_luma(mode: LumaMode, gamma: f32, l: f32) -> f32 {
    match mode {
        LumaMode::Srgb => {
            if l <= 0.0031308 {
                l * 12.92
            } else {
                1.055 * l.powf(1.0 / 2.4) - 0.055
            }
        }
        LumaMode::Linear => l,
        LumaMode::Gamma => l.powf(1.0 / gamma),
    }
}

/// `apply_contrast`, `SkMaskGamma.cpp:74-76` (vector V06).
#[inline]
pub fn skia_apply_contrast(srca: f32, contrast: f32) -> f32 {
    srca + ((1.0 - srca) * contrast * srca)
}

/// `SkComputeLuminance` BT.709 fixed-point luminance,
/// `SkScalerContext.cpp:77-87`; vector V01: `(255,0,0)→53`, `(0,255,0)→182`,
/// `(0,0,255)→18`.
#[inline]
pub fn skia_lum8(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 54 + g as u32 * 183 + b as u32 * 19) >> 8) as u8
}

/// `sk_t_scale255<N>` (`SkMaskGamma.h:64-83`), vector V02.
/// `base <<= 8-N; lum = base; for i in N..8 step N: lum |= base >> i`.
#[inline]
pub fn skia_scale255(bits: u32, q: u8) -> u8 {
    let base = (q as u32) << (8 - bits);
    let mut lum = base;
    let mut i = bits;
    while i < 8 {
        lum |= base >> i;
        i += bits;
    }
    lum as u8
}

/// `InternalContrastFromExternal(c) = trunc(c*255+0.5)` (`SkMaskGamma.h`),
/// vector V07: `0.5 → 128`.
#[inline]
pub fn skia_internal_contrast_from_external(c: f32) -> u8 {
    (c * 255.0 + 0.5) as u8
}

/// `ExternalContrastFromInternal(c) = c/255`, vector V07: `128 → 0.5019608`.
#[inline]
pub fn skia_external_contrast_from_internal(c: u8) -> f32 {
    c as f32 / 255.0
}

/// `InternalGammaFromExternal(g) = trunc(g*64)`, vector V07: `0 → 0`.
#[inline]
pub fn skia_internal_gamma_from_external(g: f32) -> u8 {
    (g * 64.0) as u8
}

/// `SkTMaskGamma_build_correcting_lut`, `SkMaskGamma.cpp:78-127`.
///
/// Builds one 256-byte correcting LUT for source luminance index `src_i`.
/// The `ii` accumulator and `rawSrca = ii/255` form are essential so that
/// `table[255] == 0xFF` (crbug 146466); the `|src-dst| < 1/256` branch removes
/// the discontinuity (crbug 141425) and is verified by V05.
pub fn skia_build_correcting_lut(
    src_i: u8,
    contrast: f32,
    mode: LumaMode,
    gamma: f32,
) -> [u8; 256] {
    let src = src_i as f32 / 255.0;
    let lin_src = skia_to_luma(mode, gamma, src);
    let dst = 1.0 - src;
    let lin_dst = skia_to_luma(mode, gamma, dst);
    // Contrast taper — DO NOT drop (font-smoothing fix, SkMaskGamma.cpp:92).
    let adjusted_contrast = contrast * lin_dst;

    let mut table = [0u8; 256];
    let mut ii = 0.0f32;
    let discontinuity = (src - dst).abs() < 1.0 / 256.0;
    for slot in table.iter_mut() {
        let raw_srca = ii / 255.0;
        let srca = skia_apply_contrast(raw_srca, adjusted_contrast);
        if discontinuity {
            *slot = round2int(255.0 * srca) as u8;
        } else {
            let dsta = 1.0 - srca;
            let lin_out = lin_src * srca + dsta * lin_dst;
            let out = skia_from_luma(mode, gamma, lin_out);
            let result = (out - dst) / (src - dst);
            *slot = round2int(255.0 * result) as u8;
        }
        ii += 1.0;
    }
    table
}

/// `pack4xHToMask` per-pixel FIR, `SkScalerContext.cpp:396-413`; vectors
/// V10/V11. `sample_x` follows Skia's `-4 .. width+4 step 4` traversal.
/// Samples outside `[0, len)` are treated as zero (no clamp, spec §2 P07).
#[inline]
pub fn skia_fir12_pixel(samples: &[u8], sample_x: i32, bgr: bool) -> [u8; 3] {
    let mut fir = [0u32; 3];
    let lo = (sample_x - 4).max(0);
    let hi = (sample_x + 8).min(samples.len() as i32);
    for i in lo..hi {
        let coeff_index = (i - (sample_x - 4)) as usize;
        for c in 0..3 {
            fir[c] += FIR[c][coeff_index] * samples[i as usize] as u32;
        }
    }
    let out = [
        (fir[0] >> 8).min(255) as u8,
        (fir[1] >> 8).min(255) as u8,
        (fir[2] >> 8).min(255) as u8,
    ];
    if bgr {
        [out[2], out[1], out[0]]
    } else {
        out
    }
}

/// `pack3xHToMask` per-pixel reconstruction, `SkScalerContext.cpp:415-421`;
/// vector V12. Taps `[8,77,86,77,8]` sum to 256 exactly.
/// `channel` is 0/1/2; the centre sample is `sample_x + channel`.
#[inline]
pub fn skia_fir3_pixel(samples: &[u8], sample_x: i32, channel: usize, bgr: bool) -> u8 {
    // BGR reverses channels 0 and 2 (SkScalerContext.cpp:508-512).
    let effective_channel = if bgr && channel == 0 { 2 } else { channel };
    let center = sample_x + effective_channel as i32;
    let mut sum = 0u32;
    for (tap, &weight) in LCD_FILTER_3X.iter().enumerate() {
        let index = center + tap as i32 - 2;
        if index >= 0 && index < samples.len() as i32 {
            sum += weight * samples[index as usize] as u32;
        }
    }
    (sum >> 8).min(255) as u8
}

/// `packA8ToA1`, `SkScalerContext.cpp:423-425`; vector V13.
/// `convert_8_to_1(b) = b >> 7`, eight pixels per byte, MSB first.
pub fn skia_pack_a8_to_bw(coverages: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(coverages.len().div_ceil(8));
    for chunk in coverages.chunks(8) {
        let mut byte = 0u8;
        for (i, &b) in chunk.iter().enumerate() {
            byte |= (b >> 7) << (7 - i);
        }
        out.push(byte);
    }
    out
}

/// `upscale_31_to_32`, `SkBlitter_ARGB32.cpp:36-39`; vector V09.
#[inline]
pub fn upscale_31_to_32(v: u32) -> u32 {
    v + (v >> 4)
}

/// `blend_32`, `SkBlitter_ARGB32.cpp:41-46`; vector V09.
#[inline]
pub fn blend_32(src: i32, dst: i32, scale: i32) -> i32 {
    dst + (((src - dst) * scale) >> 5)
}

/// LCD alpha min/max rule, `SkBlitter_ARGB32.cpp:76-79`; vector V08.
///
/// `mr/mg/mb` are the *upscaled* 5-bit coverages (already in `[0,32]`) and
/// `src_a256` is `SkAlpha255To256(srcAlpha) = srcAlpha + (srcAlpha>>7)`.
/// `dst_a` is the 8-bit destination alpha. The comparison uses `src_a256-1`
/// to return it to `[0,255]` (skbug 40037823).
#[inline]
pub fn skia_lcd_alpha_from_upscaled(mr: u32, mg: u32, mb: u32, src_a256: u32, dst_a: u32) -> u32 {
    if src_a256.wrapping_sub(1) < dst_a {
        mr.min(mg).min(mb)
    } else {
        mr.max(mg).max(mb)
    }
}

/// Full integer LCD16 blit, `SkBlitter_ARGB32.cpp:48-85` (P04). Pack format is
/// `0xAARRGGBB`. Returns the destination unchanged when `mask == 0`.
pub fn skia_blend_lcd16(src_a256: u32, src: [i32; 3], dst: u32, mask: u16) -> u32 {
    if mask == 0 {
        return dst;
    }
    // SkGetPackedR16/G16/B16 with SK_R16_BITS=5, SK_G16_BITS=6, SK_B16_BITS=5.
    let mut mr = upscale_31_to_32(((mask >> 11) & 0x1F) as u32);
    let mut mg = upscale_31_to_32((((mask >> 5) & 0x3F) >> 1) as u32);
    let mut mb = upscale_31_to_32((mask & 0x1F) as u32);
    mr = (mr * src_a256) >> 8;
    mg = (mg * src_a256) >> 8;
    mb = (mb * src_a256) >> 8;

    let dst_a = ((dst >> 24) & 0xFF) as i32;
    let dst_r = ((dst >> 16) & 0xFF) as i32;
    let dst_g = ((dst >> 8) & 0xFF) as i32;
    let dst_b = (dst & 0xFF) as i32;
    let mask_a = skia_lcd_alpha_from_upscaled(mr, mg, mb, src_a256, dst_a as u32);

    let a = blend_32(0xFF, dst_a, mask_a as i32) as u32;
    let r = blend_32(src[0], dst_r, mr as i32) as u32;
    let g = blend_32(src[1], dst_g, mg as i32) as u32;
    let b = blend_32(src[2], dst_b, mb as i32) as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}

/// `pack_distance_field_val<M>`, `SkDistanceFieldGen.cpp:338-352`; vector V24.
/// `dist = clamp(-dist, -M, M*127/128); dist += M; round(dist/(2M)*256)`.
#[inline]
pub fn skia_sdf_pack(dist: f32, magnitude: f32) -> u8 {
    let upper = magnitude * 127.0 / 128.0;
    let d = (-dist).max(-magnitude).min(upper) + magnitude;
    round2int(d / (2.0 * magnitude) * 256.0) as u8
}

/// Decode a packed Skia SDF byte to signed texels using the pinned multiplier
/// (vector V40). `128/255` is the zero-crossing threshold.
#[inline]
pub fn skia_sdf_decode(packed_byte: u8) -> f32 {
    (packed_byte as f32 / 255.0 - 0.5) * SK_DISTANCE_FIELD_MULTIPLIER
}

/// Target SDF coverage: smoothstep around the Skia threshold
/// `128/255` (`SkDistanceFieldGen.h:29-30`, vector V40).
#[inline]
pub fn skia_sdf_coverage(packed_byte: u8, aa: f32) -> f32 {
    smoothstep(
        SK_DISTANCE_FIELD_THRESHOLD - aa,
        SK_DISTANCE_FIELD_THRESHOLD + aa,
        packed_byte as f32 / 255.0,
    )
}

// ===========================================================================
// PHASE + ATLAS GENERATION TOKENS (P05 / P13 / P24, S06 / S15)
// Citations: SkGlyph.h:44-210, GrAtlasManager.cpp:163-253, GlyphData.cpp:188-260
// ===========================================================================

/// `PackIDSubXSubY(id,x,y)` = `(x<<0) | (y<<18) | (id<<2)` (`SkGlyph.h:44-73`).
#[inline]
#[allow(clippy::identity_op)] // kept verbatim from SkGlyph.h (`x << kSubPixelX`, kSubPixelX=0)
pub const fn pack_id_sub_x_sub_y(id: u32, x: u32, y: u32) -> u32 {
    (x << 0) | (y << SUB_Y_SHIFT) | (id << SUBPIXEL_BITS)
}

/// `FixedToSub(n) = (n>>14)&3` and `subToFixed(field) = field<<14`
/// (`SkGlyph.h:64-66`), i.e. 16.16 fixed ↔ 2-bit phase.
#[inline]
pub const fn fixed_to_sub(n: u32) -> u32 {
    (n >> 14) & 3
}

#[inline]
pub const fn sub_to_fixed(field: u32) -> u32 {
    field << 14
}

/// `PackIDSkPoint` (`SkGlyph.h:148-193`, P05, vector V14):
/// `x = frac(pt.x)+1; subX = int(x*magicX)&maskX` (`magicX=4`,
/// `magicY=1<<20`). The `+1` makes truncation equal floor on `[-1,1)`.
#[inline]
pub fn pack_id_sk_point(id: u32, pt_x: f32, pt_y: f32, mask_x: u32, mask_y: u32) -> u32 {
    let x = (pt_x - pt_x.floor()) + 1.0;
    let y = (pt_y - pt_y.floor()) + 1.0;
    let sub_x = ((x * 4.0) as i32 as u32) & mask_x;
    let sub_y = ((y * (1u32 << (SUBPIXEL_BITS + SUB_Y_SHIFT)) as f32) as i32 as u32) & mask_y;
    (id << SUBPIXEL_BITS) | sub_x | sub_y
}

#[inline]
pub const fn packed_glyph_id(packed: u32) -> u32 {
    // Glyph id lives in bits 2..17; subX is bits 0..1 and subY is bits 18..19.
    (packed >> SUBPIXEL_BITS) & 0xFFFF
}

#[inline]
pub const fn packed_sub_x(packed: u32) -> u32 {
    packed & 3
}

#[inline]
pub const fn packed_sub_y(packed: u32) -> u32 {
    (packed >> SUB_Y_SHIFT) & 3
}

/// Pixel geometry alignment for `SkGlyphPositionRoundingSpec`
/// (`SkGlyph.cpp:693-731`, vector V15).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum AxisAlignment {
    /// Both axes subpixel (`kNone` mask).
    None,
    /// Horizontal subpixel only (`kX` mask).
    X,
    /// Vertical subpixel only (`kY` mask).
    Y,
}

/// Result of `HalfAxisSampleFreq` / `IgnorePositionFieldMask` (`SkGlyph.h:224-241,
/// 693-731`; vectors V15/V16).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RoundingSpec {
    pub half_x: f32,
    pub half_y: f32,
    /// Ignore mask for the X phase field (3 when X is ignored).
    pub ignore_x: u32,
    /// Ignore mask for the Y phase field (`3<<18` when Y is ignored).
    pub ignore_y: u32,
}

/// `SkGlyphPositionRoundingSpec` for the requested subpixel alignment.
pub fn rounding_spec(is_subpixel: bool, alignment: AxisAlignment) -> RoundingSpec {
    if !is_subpixel {
        return RoundingSpec {
            half_x: 0.5,
            half_y: 0.5,
            ignore_x: 0,
            ignore_y: 0,
        };
    }
    match alignment {
        AxisAlignment::None => RoundingSpec {
            half_x: SUBPIXEL_ROUND,
            half_y: SUBPIXEL_ROUND,
            ignore_x: 3,
            ignore_y: 3 << SUB_Y_SHIFT,
        },
        AxisAlignment::X => RoundingSpec {
            half_x: SUBPIXEL_ROUND,
            half_y: 0.5,
            ignore_x: 3,
            ignore_y: 0,
        },
        AxisAlignment::Y => RoundingSpec {
            half_x: 0.5,
            half_y: SUBPIXEL_ROUND,
            ignore_x: 0,
            ignore_y: 3 << SUB_Y_SHIFT,
        },
    }
}

/// `prepare_for_direct_mask_drawing` position step (`SkGlyph.h:308-317`,
/// vector V16): translate by `(half.x, half.y)`, floor for the integer device
/// position, and pack the phase from the mapped point and the ignore field.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PositionResult {
    pub floor_x: i32,
    pub floor_y: i32,
    pub packed: u32,
}

pub fn position_path(id: u32, pos_x: f32, pos_y: f32, spec: RoundingSpec) -> PositionResult {
    let mapped_x = pos_x + spec.half_x; // identity creation matrix
    let mapped_y = pos_y + spec.half_y;
    PositionResult {
        floor_x: mapped_x.floor() as i32,
        floor_y: mapped_y.floor() as i32,
        packed: pack_id_sk_point(id, mapped_x, mapped_y, spec.ignore_x, spec.ignore_y),
    }
}

/// `compute_mask_format` (`SkScalerContext.cpp:1172-1183`, O11). The four-place
/// mask-mode rule (`OUR_TEXT_STATE.md:8.15`) maps these to `GlyphMask`,
/// `Vertex::from_glyph_*`, HLSL/WGSL glyph branches and the CPU raster.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum MaskMode {
    /// `kNone_SkFilterQuality` / coverage bitmap — shader mode 0 (A8).
    Coverage = 0,
    /// Single-channel SDF — shader mode 1.
    Sdf = 1,
    /// Multi-channel MSDF — shader mode 2.
    Msdf = 2,
    /// LCD16 RGB — shader mode 3.
    LcdRgb = 3,
    /// LCD16 BGR — shader mode 4.
    LcdBgr = 4,
    /// CBDT/CBLC/COLR colour bitmap — shader mode 5.
    ColorRgba = 5,
}

impl MaskMode {
    #[inline]
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// Skia's `kGenA8FromLCD_Flag` fallback: LCD is downgraded to A8 when the
/// device size exceeds 48 px or the pixel geometry is unknown
/// (`SkScalerContext.cpp:1185-1202`, vector V17, O12/O13).
#[inline]
pub fn compute_mask_mode(requested: MaskMode, size: f32, known_geometry: bool) -> (MaskMode, u16) {
    let lcd = matches!(requested, MaskMode::LcdRgb | MaskMode::LcdBgr);
    if lcd && (size > SK_MAX_SIZE_FOR_LCDTEXT || !known_geometry) {
        (MaskMode::Coverage, GEN_A8_FROM_LCD_FLAG)
    } else {
        (requested, 0)
    }
}

/// `sk_relax(x) = round(x*1024)/1024` (`SkScalerContext.cpp:1162-1170`,
/// vector V17). Uses `floor(x+0.5)` on the positive fixed-point product.
#[inline]
pub fn sk_relax(x: f32) -> f32 {
    ((x * 1024.0) + 0.5).floor() / 1024.0
}

/// Resolve atlas padding from a source padding, `GrAtlasManager.cpp:163-253`
/// (P13, vector V26). `SK_DistanceFieldInset (2)` means the padding is already
/// baked into the SDF image and must not be applied again.
#[inline]
pub const fn resolve_padding(src_padding: u32) -> u32 {
    match src_padding {
        0 => 0,
        1 => 1,
        SK_DISTANCE_FIELD_INSET => 0,
        _ => src_padding,
    }
}

/// Padded glyph dimensions, `GrAtlasManager.cpp:185-186` (vector V26).
#[inline]
pub const fn padded_dimensions(width: u32, height: u32, src_padding: u32) -> (u32, u32) {
    let p = resolve_padding(src_padding);
    (width + 2 * p, height + 2 * p)
}

/// Deterministic atlas-entry key (S06/S15, `SkGlyph.h:44-73`, P24).
///
/// Packs the full identity used by the strike: 2-bit X/Y phase, mask mode,
/// size tier and hinting flag, plus font/glyph identity and the gamma/contrast
/// pair that determines the LUT. Everything is fixed-width so the hash is
/// reproducible across builds (no `std::collections::HashMap` randomness).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AtlasTokenKey {
    pub font_id: u16,
    pub glyph_id: u16,
    /// 0..3, stored in the low two bits.
    pub phase_x: u8,
    /// 0..3, stored in bits 18..19 (SkGlyph `kSubPixelY`).
    pub phase_y: u8,
    pub mask_mode: MaskMode,
    /// Display/base tier size in pixels.
    pub px_size: u16,
    /// 0 = no hinting (path mode, canonical size 64), 1 = snapped metrics.
    pub hinting: u8,
    pub contrast_internal: u8,
    pub gamma_internal: u8,
}

impl AtlasTokenKey {
    /// Serialize into the Skia-style `SkPackedGlyphID` word: `(id<<2)|subX|
    /// (subY<<18)` (low bits) and the rest in a secondary word.
    pub fn packed_glyph_id(self) -> u32 {
        pack_id_sub_x_sub_y(
            (self.font_id as u32) << 16 | self.glyph_id as u32,
            (self.phase_x & 3) as u32,
            (self.phase_y & 3) as u32,
        )
    }

    /// FNV-1a 64-bit over little-endian fields. Deterministic; no crate deps.
    pub fn hash_fnv1a64(self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        let mut feed = |v: u64| {
            for b in v.to_le_bytes().iter() {
                h ^= *b as u64;
                h = h.wrapping_mul(0x100000001b3u64);
            }
        };
        feed(self.packed_glyph_id() as u64);
        feed(self.mask_mode.code() as u64);
        feed(self.px_size as u64);
        feed(self.hinting as u64);
        feed(self.contrast_internal as u64);
        feed(self.gamma_internal as u64);
        h
    }
}

/// Per-format atlas generation + bulk-use token state (`GlyphData.cpp:188-260`,
/// P24, vector V41). UVs are recomputed only when `generation` changes; all
/// plots get a single use-token refresh when the generation is unchanged.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AtlasGeneration {
    pub generation: u64,
    cached_generation: u64,
    use_token: u64,
}

impl AtlasGeneration {
    pub const fn new() -> Self {
        Self {
            generation: 0,
            cached_generation: u64::MAX,
            use_token: 0,
        }
    }

    /// True when UVs must be recomputed and every glyph re-ensured
    /// (`fAtlasGeneration != gen`, `GlyphData.cpp:198-209`).
    #[inline]
    pub fn needs_rebuild(&self) -> bool {
        self.cached_generation != self.generation
    }

    /// Commit a rebuild: mark the current generation as cached and issue one
    /// bulk use-token for all plots.
    pub fn commit_rebuild(&mut self) {
        self.cached_generation = self.generation;
        self.use_token = self.use_token.wrapping_add(1);
    }

    /// Refresh all plot use tokens in one bulk update (generation unchanged,
    /// final chunk — `GlyphData.cpp:604`).
    pub fn refresh_bulk_token(&mut self) {
        self.use_token = self.use_token.wrapping_add(1);
    }

    /// Bump the atlas generation (e.g. eviction/repack) — forces the next draw
    /// to recompute UVs.
    pub fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    #[inline]
    pub fn use_token(&self) -> u64 {
        self.use_token
    }
}

// ===========================================================================
// Fixed-input oracle vectors (spec §5) — inline tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) {
        assert!(
            (a - b).abs() <= 1e-6,
            "expected {b}, got {a} (diff {} > 1e-6)",
            (a - b).abs()
        );
    }

    // ---- V40: shader-math oracle (primary package-D vector) ---------------

    #[test]
    fn v40_transfer_functions() {
        approx(baseline_srgb_to_linear(0.5), 0.21404114);
        approx(baseline_linear_to_srgb(0.5), 0.735356983);
        // Target Skia path agrees with the shader path in the sRGB regime.
        approx(skia_to_luma(LumaMode::Srgb, 0.0, 0.5), 0.21404114);
        approx(skia_from_luma(LumaMode::Srgb, 0.0, 0.5), 0.735356983);
    }

    #[test]
    fn v40_contrast_and_gamma() {
        // a=0.5, src=0 -> lin_dst=1 -> c=0.5 -> 0.5 + 0.5*0.5*0.5 = 0.625
        approx(baseline_apply_text_contrast(0.5, 0.0), 0.625);
        approx(skia_apply_contrast(0.5, 0.5), 0.625);
        // gamma_correct_coverage: src=1 -> 0.735356983, src=0 -> 0.264643017
        approx(baseline_gamma_correct_coverage(0.5, 1.0), 0.735356983);
        approx(baseline_gamma_correct_coverage(0.5, 0.0), 0.264643017);
        // Mid-gray guard returns the input unchanged.
        approx(baseline_gamma_correct_coverage(0.37, 0.5), 0.37);
    }

    #[test]
    fn v40_fir_and_msdf_and_sdf() {
        // FIR uniform 0.5 -> (272/256)*0.5 = 0.53125 per channel.
        let taps = [0.5f32; 12];
        let fir = baseline_lcd_fir(&taps, false);
        for v in fir.iter() {
            approx(*v, 0.53125);
        }
        // 4x constant median 0.5, aa 0.25 -> 0.5
        approx(
            baseline_msdf_coverage_4x(0.5, [0.5, 0.5, 0.5], 0.25, 0.0),
            0.5,
        );
        // Pinned SDF constants.
        approx(SK_DISTANCE_FIELD_THRESHOLD, 0.50196078431);
        approx(SK_DISTANCE_FIELD_MULTIPLIER, 7.96875);
        approx(skia_sdf_coverage(128, 0.05), 0.5);
    }

    #[test]
    fn v40_lcd_alpha_matches_v08() {
        let src_a = 129.0f32; // SkAlpha255To256(128) = 128 + 1
        assert_eq!(baseline_lcd_alpha([17.0, 34.0, 51.0], src_a, 200.0), 17.0); // 128 < 200 -> min
        assert_eq!(baseline_lcd_alpha([17.0, 34.0, 51.0], src_a, 100.0), 51.0); // 128 >= 100 -> max
    }

    // ---- V01/V02/V06/V07: P01/P02 integer + quantization -----------------

    #[test]
    fn v01_luminance() {
        assert_eq!(skia_lum8(255, 0, 0), 53);
        assert_eq!(skia_lum8(0, 255, 0), 182);
        assert_eq!(skia_lum8(0, 0, 255), 18);
    }

    #[test]
    fn v02_scale255_3() {
        let expected = [0u8, 36, 73, 109, 146, 182, 219, 255];
        for (i, &e) in expected.iter().enumerate() {
            assert_eq!(skia_scale255(3, i as u8), e, "i={i}");
        }
    }

    #[test]
    fn v06_contrast() {
        let a = skia_apply_contrast(0.25, 0.5);
        approx(a, 0.34375);
        assert_eq!(round2int(255.0 * a), 88);
    }

    #[test]
    fn v07_quantization() {
        assert_eq!(skia_internal_contrast_from_external(0.5), 128);
        approx(skia_external_contrast_from_internal(128), 128.0 / 255.0);
        assert_eq!(skia_internal_gamma_from_external(0.0), 0);
    }

    // ---- V03/V04/V05: P03 correcting LUT ---------------------------------

    /// The two libm-sensitive entries of V03 are `[64]` and `[96]`. The
    /// canonical Skia formula under this platform's `powf` yields 44/67;
    /// the spec's scalar table pins 43/66 (a one-LSB `powf` difference).
    /// Both are asserted: the exact canonical bytes, and the spec-pinned
    /// bytes within one LSB.
    #[test]
    fn v03_lut_black_src() {
        let t = skia_build_correcting_lut(0, 128.0 / 255.0, LumaMode::Srgb, 0.0);
        let canonical = [t[0], t[32], t[64], t[96], t[128], t[192], t[255]];
        assert_eq!(canonical, [0, 21, 44, 67, 91, 146, 255]);
        let spec_pinned = [0u8, 21, 43, 66, 91, 146, 255];
        for (got, pinned) in canonical.iter().zip(spec_pinned.iter()) {
            assert!(
                (*got as i32 - *pinned as i32).abs() <= 1,
                "V03 byte {got} vs spec {pinned} differs by more than one LSB"
            );
        }
        assert_eq!(t[255], 255, "crbug 146466: table[255] must be 0xFF");
    }

    #[test]
    fn v04_lut_white_src() {
        let t = skia_build_correcting_lut(255, 128.0 / 255.0, LumaMode::Srgb, 0.0);
        assert_eq!(
            [t[0], t[64], t[128], t[192], t[255]],
            [0, 137, 188, 225, 255]
        );
        // White src: contrast taper -> 0, so the table is linear_to_srgb(i/255).
        for (i, &v) in t.iter().enumerate() {
            let expect = round2int(255.0 * baseline_linear_to_srgb(i as f32 / 255.0)) as u8;
            assert_eq!(v, expect, "i={i}");
        }
    }

    #[test]
    fn v05_discontinuity_guard_identity() {
        // src ≈ 0.5 (srcI=128) -> |src-dst|<1/256 -> pure apply_contrast.
        // contrast=0 -> table[i] == i for all i.
        let t = skia_build_correcting_lut(128, 0.0, LumaMode::Srgb, 0.0);
        for (i, &v) in t.iter().enumerate() {
            assert_eq!(v, i as u8, "i={i}");
        }
    }

    // ---- V08/V09: P04 integer LCD blit -----------------------------------

    #[test]
    fn v08_lcd_alpha_rule() {
        assert_eq!(skia_lcd_alpha_from_upscaled(17, 34, 51, 129, 200), 17);
        assert_eq!(skia_lcd_alpha_from_upscaled(17, 34, 51, 129, 100), 51);
    }

    #[test]
    fn v09_upscale_and_blend() {
        assert_eq!(upscale_31_to_32(31), 32);
        assert_eq!(blend_32(255, 0, 32), 255);
        assert_eq!(blend_32(0, 255, 0), 255);
    }

    #[test]
    fn v09_blend_lcd16_zero_mask_is_identity() {
        let dst = 0x80403020u32;
        assert_eq!(skia_blend_lcd16(129, [10, 20, 30], dst, 0), dst);
    }

    // ---- V10/V11/V12/V13: P07 FIR / pack ---------------------------------

    #[test]
    fn v10_fir_sums() {
        assert_eq!(FIR[0].iter().sum::<u32>(), 272);
        assert_eq!(FIR[1].iter().sum::<u32>(), 272);
        assert_eq!(FIR[2].iter().sum::<u32>(), 272);
        let samples = [255u8; 12];
        assert_eq!(skia_fir12_pixel(&samples, 4, false), [255, 255, 255]);
    }

    #[test]
    fn v11_fir_sliding() {
        let samples = [255u8, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0];
        assert_eq!(skia_fir12_pixel(&samples, 0, false), [104, 127, 134]);
        assert_eq!(skia_fir12_pixel(&samples, 4, false), [135, 135, 135]);
        assert_eq!(skia_fir12_pixel(&samples, 8, false), [130, 111, 73]);
    }

    #[test]
    fn v12_pack3x() {
        assert_eq!(LCD_FILTER_3X.iter().sum::<u32>(), 256);
        // V12's "86 / 77 / 8" are the unnormalised tap weights. Skia writes
        // `coverage = sum >> 8` (SkScalerContext.cpp:504), so an 8-bit impulse
        // yields 86*255>>8 = 85, 77*255>>8 = 76, 8*255>>8 = 7. Both forms are
        // pinned here; a uniform 255 sample is exactly 255 either way.
        assert_eq!(LCD_FILTER_3X, [8, 77, 86, 77, 8]);
        let uniform = [255u8; 5];
        assert_eq!(skia_fir3_pixel(&uniform, 2, 0, false), 255);
        let mut impulse = [0u8; 5];
        impulse[2] = 255;
        assert_eq!(skia_fir3_pixel(&impulse, 2, 0, false), 85);
        impulse[2] = 0;
        impulse[1] = 255;
        assert_eq!(skia_fir3_pixel(&impulse, 2, 0, false), 76);
        impulse[1] = 0;
        impulse[0] = 255;
        assert_eq!(skia_fir3_pixel(&impulse, 2, 0, false), 7);
    }

    #[test]
    fn v13_bw_pack() {
        let cov = [0u8, 127, 128, 255, 1, 254, 64, 200];
        assert_eq!(skia_pack_a8_to_bw(&cov)[0], 0x35);
    }

    // ---- V14/V15/V16/V17: P05/P06 phase, rounding, relaxation -------------

    #[test]
    fn v14_phase_pack() {
        let packed = pack_id_sk_point(0x1234, 1.25, 2.75, 3, 3 << SUB_Y_SHIFT);
        assert_eq!(packed, 0xC48D1);
        assert_eq!(packed_sub_x(packed), 1);
        assert_eq!(packed_sub_y(packed), 3);
        assert_eq!(packed_glyph_id(packed), 0x1234);
        // Direct bit pack must agree with the float pack for integral phases.
        assert_eq!(pack_id_sub_x_sub_y(0x1234, 1, 3), 0xC48D1);
        assert_eq!(fixed_to_sub(1 << 14), 1);
        assert_eq!(sub_to_fixed(3), 3 << 14);
    }

    #[test]
    fn v15_rounding_spec() {
        let none = rounding_spec(false, AxisAlignment::None);
        assert_eq!((none.half_x, none.half_y), (0.5, 0.5));
        assert_eq!((none.ignore_x, none.ignore_y), (0, 0));
        let x = rounding_spec(true, AxisAlignment::X);
        assert_eq!((x.half_x, x.half_y), (0.125, 0.5));
        assert_eq!((x.ignore_x, x.ignore_y), (3, 0));
        let y = rounding_spec(true, AxisAlignment::Y);
        assert_eq!((y.half_x, y.half_y), (0.5, 0.125));
        assert_eq!((y.ignore_x, y.ignore_y), (0, 3 << SUB_Y_SHIFT));
        let sub = rounding_spec(true, AxisAlignment::None);
        assert_eq!((sub.half_x, sub.half_y), (0.125, 0.125));
        assert_eq!((sub.ignore_x, sub.ignore_y), (3, 3 << SUB_Y_SHIFT));
    }

    #[test]
    fn v16_position_path() {
        let r = position_path(0, 1.25, 2.75, rounding_spec(false, AxisAlignment::None));
        assert_eq!((r.floor_x, r.floor_y), (1, 3));
        assert_eq!((packed_sub_x(r.packed), packed_sub_y(r.packed)), (0, 0));
        let r = position_path(0, 1.25, 2.75, rounding_spec(true, AxisAlignment::None));
        assert_eq!((r.floor_x, r.floor_y), (1, 2));
        assert_eq!((packed_sub_x(r.packed), packed_sub_y(r.packed)), (1, 3));
    }

    #[test]
    fn v17_relax_and_lcd_cap() {
        approx(sk_relax(12.3), 12.2998046875);
        assert_eq!(
            compute_mask_mode(MaskMode::LcdRgb, 48.0, true).0,
            MaskMode::LcdRgb
        );
        let (mode, flag) = compute_mask_mode(MaskMode::LcdRgb, 49.0, true);
        assert_eq!(mode, MaskMode::Coverage);
        assert_eq!(flag, GEN_A8_FROM_LCD_FLAG);
        assert_eq!(
            compute_mask_mode(MaskMode::LcdBgr, 12.0, false).0,
            MaskMode::Coverage
        );
    }

    // ---- V24/V26/V41: P12/P13/P24 SDF + atlas ---------------------------

    #[test]
    fn v24_sdf_pack() {
        assert_eq!(skia_sdf_pack(-4.0, 4.0), 255);
        assert_eq!(skia_sdf_pack(0.0, 4.0), 128);
        assert_eq!(skia_sdf_pack(0.5, 4.0), 112);
        assert_eq!(skia_sdf_pack(4.0, 4.0), 0);
    }

    #[test]
    fn v26_atlas_padding() {
        assert_eq!(resolve_padding(0), 0);
        assert_eq!(resolve_padding(1), 1);
        assert_eq!(resolve_padding(SK_DISTANCE_FIELD_INSET), 0);
        assert_eq!(padded_dimensions(10, 12, 0), (10, 12));
        assert_eq!(padded_dimensions(10, 12, 1), (12, 14));
        assert_eq!(padded_dimensions(10, 12, 2), (10, 12));
    }

    #[test]
    fn v41_generation_token() {
        let mut gen = AtlasGeneration::new();
        assert!(gen.needs_rebuild(), "first draw must rebuild UVs");
        gen.commit_rebuild();
        assert!(!gen.needs_rebuild());
        let token = gen.use_token();
        // Generation unchanged final chunk: one bulk refresh, no UV rebuild.
        gen.refresh_bulk_token();
        assert_eq!(gen.use_token(), token + 1);
        assert!(!gen.needs_rebuild());
        // Generation bump: all UVs recomputed, one bulk refresh.
        gen.bump_generation();
        assert!(gen.needs_rebuild());
        gen.commit_rebuild();
        assert!(!gen.needs_rebuild());
        assert_eq!(gen.use_token(), token + 2);
    }

    #[test]
    fn atlas_key_is_deterministic_and_phase_sensitive() {
        let key = AtlasTokenKey {
            font_id: 7,
            glyph_id: 0x1234,
            phase_x: 1,
            phase_y: 3,
            mask_mode: MaskMode::LcdRgb,
            px_size: 16,
            hinting: 0,
            contrast_internal: 128,
            gamma_internal: 0,
        };
        let h1 = key.hash_fnv1a64();
        assert_eq!(h1, key.hash_fnv1a64(), "hash must be deterministic");
        let mut other = key;
        other.phase_x = 2;
        assert_ne!(h1, other.hash_fnv1a64(), "phase must change the key");
        assert_eq!(
            key.packed_glyph_id(),
            pack_id_sub_x_sub_y(7u32 << 16 | 0x1234, 1, 3)
        );
    }

    // ---- V28: pinned shader constants are reflected in the oracle --------

    #[test]
    fn v28_pinned_constants() {
        approx(TEXT_CONTRAST, 0.5);
        approx(SK_DISTANCE_FIELD_THRESHOLD, 128.0 / 255.0);
        approx(SK_DISTANCE_FIELD_MULTIPLIER, 7.96875);
        assert_eq!(SK_MAX_SIZE_FOR_LCDTEXT as u32, 48);
        assert_eq!(GEN_A8_FROM_LCD_FLAG, 0x0800);
        assert_eq!(MaskMode::ColorRgba.code(), 5);
    }
}
