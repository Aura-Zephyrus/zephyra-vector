//! Byte-exact reference for Skia's mask stages, transcribed from Skia source.
//!
//! Every public item cites the exact source lines it transcribes. No call into the
//! ported implementation, no external crate, no `unsafe`.

/// 12-tap Gaussian FIR. `E:\example\skia\src\core\SkScalerContext.cpp:373-381`.
/// Each row sums to 0x110 = 272 (ink spread 272/256), cited at `:352-365`.
pub const FIR: [[u32; 12]; 3] = [
    [
        0x03, 0x0b, 0x1c, 0x33, 0x40, 0x39, 0x24, 0x10, 0x05, 0x01, 0x00, 0x00,
    ],
    [
        0x00, 0x02, 0x08, 0x16, 0x2b, 0x3d, 0x3d, 0x2b, 0x16, 0x08, 0x02, 0x00,
    ],
    [
        0x00, 0x00, 0x01, 0x05, 0x10, 0x24, 0x39, 0x40, 0x33, 0x1c, 0x0b, 0x03,
    ],
];

/// `pack4xHToMask`, `SkScalerContext.cpp:328-447`.
///
/// Transcribes the exact sliding loop (`:399-409`), the `/= 0x100` truncation and
/// `min(...,255)` clamp (`:410-413`), BGR swap (`:415-424`), and deliberately omits
/// `kSkShowTextBlitCoverage`'s `max(10)` (`:425-429`, hard-coded false at `:56`).
/// The caller supplies the 4x A8 intermediate row (`:611-681`); the returned slice
/// has one RGB triple per output pixel, starting at `sample_x = -4` (one halo pixel
/// on each side, `:637-639`).
pub fn pack_4x_h_to_channels(samples: &[u8], bgr: bool) -> Vec<[u8; 3]> {
    let width = samples.len() as i32;
    let mut out = Vec::with_capacity((width as usize + 7) / 4);
    let mut sample_x = -4i32;
    while sample_x < width + 4 {
        let mut fir = [0u32; 3];
        // SkScalerContext.cpp:401 — the FIR window starts at sample_x-4, not at
        // the pixel itself. Out-of-range samples contribute zero.
        let begin = (sample_x - 4).max(0);
        let end = (sample_x + 8).min(width);
        let mut sample_index = begin;
        while sample_index < end {
            let coeff_index = (sample_index - (sample_x - 4)) as usize;
            let sample_value = samples[sample_index as usize] as u32;
            for c in 0..3 {
                fir[c] += FIR[c][coeff_index] * sample_value;
            }
            sample_index += 1;
        }
        let mut rgb = [0u8; 3];
        for c in 0..3 {
            // C++ integer `/= 0x100` truncates toward zero; values are non-negative.
            rgb[c] = (fir[c] >> 8).min(255) as u8;
        }
        if bgr {
            rgb.swap(0, 2);
        }
        out.push(rgb);
        sample_x += 4;
    }
    out
}

/// `sk_t_scale255<N>`, `SkMaskGamma.h:64-83`.
pub fn scale255(bits: u32, base: u8) -> u8 {
    let b = base as u32;
    let shifted = b << (8 - bits);
    let mut lum = shifted;
    let mut i = bits;
    while i < 8 {
        lum |= shifted >> i;
        i += bits;
    }
    lum as u8
}

/// `SkComputeLuminance`, `SkColorData.h:121-129`: `(r*54 + g*183 + b*19) >> 8`.
pub fn compute_luminance(rgb: [u8; 3]) -> u8 {
    ((rgb[0] as u32 * 54 + rgb[1] as u32 * 183 + rgb[2] as u32 * 19) >> 8) as u8
}

/// 3-bit canonical colour bucket for one channel, `SkMaskGamma.h:128-134` with
/// `R/G/B_LUM_BITS = 3` (`:174`). Also the row index used by `preBlend` at `:236-238`.
pub fn bucket(channel: u8) -> u8 {
    let top = channel >> 5;
    scale255(3, top)
}

/// sRGB -> linear, `SkMaskGamma.cpp:37-47` (`SkSRGBColorSpaceLuminance::toLuma`)
/// for the pinned `gamma == 0` path (`SkMaskGamma.cpp:65-66`).
pub fn srgb_to_linear(x: f32) -> f32 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// linear -> sRGB, `SkMaskGamma.cpp:48-57`.
pub fn linear_to_srgb(x: f32) -> f32 {
    if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

/// `apply_contrast`, `SkMaskGamma.cpp:74-76`.
pub fn apply_contrast(srca: f32, contrast: f32) -> f32 {
    srca + (1.0 - srca) * contrast * srca
}

/// Round-to-nearest-even is NOT used; Skia's `sk_float_round2int` is `floor(x+0.5)`,
/// used at `SkMaskGamma.cpp:101,125`.
fn round2int(x: f32) -> u32 {
    (x + 0.5).floor() as u32
}

/// Correcting-LUT output for a continuous coverage, mirroring the shader's
/// `skia_correcting_lut` (`shaders/hlsl/shade.hlsli:80-99`). Used only by the model of
/// the CURRENT shader path; Skia itself uses the byte table below.
pub fn correcting_lut_float(a: f32, src_rgb: [u8; 3], contrast: f32) -> f32 {
    let src = bucket(compute_luminance(src_rgb)) as f32 / 255.0;
    let dst = 1.0 - src;
    let lin_src = srgb_to_linear(src);
    let lin_dst = srgb_to_linear(dst);
    // Contrast taper, `SkMaskGamma.cpp:92`.
    let srca = apply_contrast(a, contrast * lin_dst);
    let lin_out = lin_src * srca + (1.0 - srca) * lin_dst;
    let encoded = linear_to_srgb(lin_out);
    let mut corrected = clamp01((encoded - dst) / (src - dst));
    // crbug 141425 discontinuity branch, `SkMaskGamma.cpp:96-102`.
    if (src - dst).abs() < 1.0 / 256.0 {
        corrected = round2int(255.0 * srca) as f32 / 255.0;
    }
    corrected
}

fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// `SkTMaskGamma_build_correcting_lut`, `SkMaskGamma.cpp:78-127`.
/// `src_i` is the canonical (3-bit expanded) source luminance byte; `gamma == 0`
/// selects the sRGB transfer (`SkMaskGamma.cpp:37-57,60-72`).
pub fn build_correcting_lut(src_i: u8, contrast: f32, gamma: f32) -> [u8; 256] {
    let src = src_i as f32 / 255.0;
    // sRGB branch. (gamma==1 / generic gamma are provided for completeness but the
    // pinned reference uses gamma==0; see conditions.rs.)
    let to_luma = |x: f32| -> f32 {
        if gamma == 0.0 {
            srgb_to_linear(x)
        } else if gamma == 1.0 {
            x
        } else {
            x.powf(gamma)
        }
    };
    let from_luma = |x: f32| -> f32 {
        if gamma == 0.0 {
            linear_to_srgb(x)
        } else if gamma == 1.0 {
            x
        } else {
            x.powf(1.0 / gamma)
        }
    };
    let lin_src = to_luma(src);
    let dst = 1.0 - src;
    let lin_dst = to_luma(dst);
    let adjusted_contrast = contrast * lin_dst;
    let mut table = [0u8; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let raw_srca = i as f32 / 255.0;
        let srca = apply_contrast(raw_srca, adjusted_contrast);
        *slot = if (src - dst).abs() < 1.0 / 256.0 {
            round2int(255.0 * srca) as u8
        } else {
            let dsta = 1.0 - srca;
            let lin_out = lin_src * srca + dsta * lin_dst;
            let out = from_luma(lin_out);
            let result = (out - dst) / (src - dst);
            round2int(255.0 * result) as u8
        };
    }
    table
}

/// `SkPack888ToRGB16`, `SkColorData.h:24-38,300-334`: R5<<11 | G6<<5 | B5.
pub fn pack_565(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 >> 3) << 11) | ((g as u16 >> 2) << 5) | (b as u16 >> 3)
}

/// Inverse of [`pack_565`], `SkGetPackedR16/G16/B16` at `SkColorData.h:24-38`.
pub fn unpack_565(word: u16) -> [u8; 3] {
    [
        ((word >> 11) & 0x1f) as u8,
        ((word >> 5) & 0x3f) as u8,
        (word & 0x1f) as u8,
    ]
}

/// `SkR16ToR32/SkB16ToB32`, `SkColorData.h:40-50`: `(v<<3)|(v>>2)`.
pub fn up5_to_u8(v: u8) -> u8 {
    (v << 3) | (v >> 2)
}

/// `upscale_31_to_32`, `SkBlitter_ARGB32.cpp:36-39`: `value + (value >> 4)`.
pub fn upscale_31_to_32(value: u8) -> u8 {
    value + (value >> 4)
}

/// `blend_32`, `SkBlitter_ARGB32.cpp:41-46`: `dst + ((src-dst)*scale >> 5)`.
pub fn blend_32(src: i32, dst: i32, scale: i32) -> i32 {
    dst + (((src - dst) * scale) >> 5)
}

/// `blend_lcd16`, `SkBlitter_ARGB32.cpp:48-85`. `src_a` is already upscaled to 256
/// (`SkPaint` alpha 255 -> 256 at `:66-69`); `dst` is packed RGBA8 in byte order.
pub fn skia_blend_lcd16(src_rgb: [u8; 3], src_a256: u32, dst: [u8; 4], mask: u16) -> [u8; 4] {
    if mask == 0 {
        return dst;
    }
    let [r5, g6, b5] = unpack_565(mask);
    // SkBlitter_ARGB32.cpp:57-59 extracts GREEN as a 5-bit value first.
    let g5 = g6 >> 1;
    let r = ((upscale_31_to_32(r5) as u32 * src_a256) >> 8) as i32;
    let g = ((upscale_31_to_32(g5) as u32 * src_a256) >> 8) as i32;
    let b = ((upscale_31_to_32(b5) as u32 * src_a256) >> 8) as i32;
    let dst_a = dst[3] as i32;
    // `srcA-1` brings 256 back to the [0,255] domain for the dst-alpha comparison
    // (`:76-79`, skbug 40037823).
    let mask_a = if src_a256.wrapping_sub(1) < dst_a as u32 {
        r.min(g.min(b))
    } else {
        r.max(g.max(b))
    };
    [
        blend_32(255, dst_a, mask_a).clamp(0, 255) as u8,
        blend_32(src_rgb[0] as i32, dst[0] as i32, r).clamp(0, 255) as u8,
        blend_32(src_rgb[1] as i32, dst[1] as i32, g).clamp(0, 255) as u8,
        blend_32(src_rgb[2] as i32, dst[2] as i32, b).clamp(0, 255) as u8,
    ]
}

/// The authoritative Skia pixel for one FIR triple: LUT first (per channel, at the
/// 8-bit `pack4xHToMask` output), then 5/6/5 packing, then the integer LCD16 blit.
/// Citations: `SkScalerContext.cpp:430-443`, `SkMaskGamma.h:229-245`,
/// `SkBlitter_ARGB32.cpp:36-85`.
pub fn skia_pixel_from_fir(
    fir: [u8; 3],
    src_rgb: [u8; 3],
    src_a8: u8,
    dst: [u8; 4],
    contrast: f32,
    gamma: f32,
) -> [u8; 4] {
    let tables = [
        build_correcting_lut(bucket(src_rgb[0]), contrast, gamma),
        build_correcting_lut(bucket(src_rgb[1]), contrast, gamma),
        build_correcting_lut(bucket(src_rgb[2]), contrast, gamma),
    ];
    let r = tables[0][fir[0] as usize];
    let g = tables[1][fir[1] as usize];
    let b = tables[2][fir[2] as usize];
    let word = pack_565(r, g, b);
    let src_a256 = src_a8 as u32 + (src_a8 as u32 >> 7);
    skia_blend_lcd16(src_rgb, src_a256, dst, word)
}

/// The authoritative Skia A8 byte: `(r+g+b)/3` then the G-channel LUT,
/// `SkScalerContext.cpp:430-435`.
pub fn skia_a8_byte(fir: [u8; 3], src_rgb: [u8; 3], contrast: f32, gamma: f32) -> u8 {
    let a = ((fir[0] as u32 + fir[1] as u32 + fir[2] as u32) / 3) as u8;
    let table = build_correcting_lut(bucket(src_rgb[1]), contrast, gamma);
    table[a as usize]
}

/// `skia_lcd16_coverages` from the CURRENT shader
/// (`shaders/hlsl/shade.hlsli:103-113`), including the atlas 5/6-bit round trip
/// (`src/text/text_cache.rs:1735-1744`). `apply_lut` toggles the shader's late
/// `skia_correcting_lut` call (`:383-385`).
pub fn shader_coverages_from_word(
    word: u16,
    src_rgb: [u8; 3],
    src_a8: u8,
    contrast: f32,
    apply_lut: bool,
) -> [f32; 3] {
    let [r5, g5, b5] = unpack_565(word);
    // Atlas stores the 5/6-bit channels upscaled to bytes; the shader rounds them
    // back to 31/63 (`text_cache.rs:1737`, `shade.hlsli:104-106`).
    let texel = [up5_to_u8(r5), up5_to_u8(g5 >> 1), up5_to_u8(b5)];
    let r5_back = (texel[0] as f32 * 31.0 / 255.0 + 0.5).floor() as u8;
    let g6_back = (texel[1] as f32 * 63.0 / 255.0 + 0.5).floor() as u8;
    let b5_back = (texel[2] as f32 * 31.0 / 255.0 + 0.5).floor() as u8;
    let g5_back = (g6_back as f32 / 2.0).floor() as u8;
    let src_a256 = src_a8 as u32 + (src_a8 as u32 >> 7);
    let conv = |v: u8| -> f32 {
        let up = upscale_31_to_32(v) as f32;
        ((up * src_a256 as f32 / 256.0).floor()) / 32.0
    };
    let raw = [conv(r5_back), conv(g5_back), conv(b5_back)];
    if apply_lut {
        [
            correcting_lut_float(raw[0], src_rgb, contrast),
            correcting_lut_float(raw[1], src_rgb, contrast),
            correcting_lut_float(raw[2], src_rgb, contrast),
        ]
    } else {
        raw
    }
}

/// The shader's final fixed-function SrcOver with the MIN/MAX alpha
/// (`shade.hlsli:386-391,401-405`). Deliberately different from Skia's
/// per-channel integer LCD blit (`SkBlitter_ARGB32.cpp:48-85`).
pub fn shader_blend_pixel(cov: [f32; 3], src_rgb: [u8; 3], dst: [u8; 4]) -> [u8; 4] {
    let alpha = cov[0].max(cov[1]).max(cov[2]);
    let mut out = [0u8; 4];
    out[3] = blend_32(255, dst[3] as i32, (alpha * 32.0).round() as i32).clamp(0, 255) as u8;
    for c in 0..3 {
        let premul = src_rgb[c] as f32 * cov[c];
        let composited = premul + dst[c] as f32 * (1.0 - alpha);
        out[c] = (composited + 0.5).floor().clamp(0.0, 255.0) as u8;
    }
    out
}

/// Model of the CURRENT mode-7 shader + atlas, starting from an already-packed
/// 565 word. `apply_lut=false` models the variant where Skia's LUT was applied on
/// the CPU before packing (used for root-cause attribution).
pub fn our_shader_pixel_from_word(
    word: u16,
    src_rgb: [u8; 3],
    src_a8: u8,
    dst: [u8; 4],
    contrast: f32,
    apply_lut: bool,
) -> [u8; 4] {
    shader_blend_pixel(
        shader_coverages_from_word(word, src_rgb, src_a8, contrast, apply_lut),
        src_rgb,
        dst,
    )
}

/// Model of the CURRENT mode-7 shader from raw FIR bytes (identity CPU LUT).
pub fn our_shader_pixel_from_fir(
    fir: [u8; 3],
    src_rgb: [u8; 3],
    src_a8: u8,
    dst: [u8; 4],
    contrast: f32,
) -> [u8; 4] {
    our_shader_pixel_from_word(
        pack_565(fir[0], fir[1], fir[2]),
        src_rgb,
        src_a8,
        dst,
        contrast,
        true,
    )
}

/// Diagnostic variant: Skia's LUT order but the shader's blend.
pub fn skia_lut_then_shader_blend(
    fir: [u8; 3],
    src_rgb: [u8; 3],
    dst: [u8; 4],
    contrast: f32,
    gamma: f32,
) -> [u8; 4] {
    let tables = [
        build_correcting_lut(bucket(src_rgb[0]), contrast, gamma),
        build_correcting_lut(bucket(src_rgb[1]), contrast, gamma),
        build_correcting_lut(bucket(src_rgb[2]), contrast, gamma),
    ];
    let word = pack_565(
        tables[0][fir[0] as usize],
        tables[1][fir[1] as usize],
        tables[2][fir[2] as usize],
    );
    our_shader_pixel_from_word(word, src_rgb, 255, dst, contrast, false)
}

/// Diagnostic variant: the shader's late LUT but Skia's integer LCD blit.
pub fn shader_lut_then_skia_blend(
    fir: [u8; 3],
    src_rgb: [u8; 3],
    dst: [u8; 4],
    contrast: f32,
) -> [u8; 4] {
    let word = pack_565(fir[0], fir[1], fir[2]);
    let cov = shader_coverages_from_word(word, src_rgb, 255, contrast, true);
    let to5 = |v: f32| -> u8 { (v * 31.0 + 0.5).floor().clamp(0.0, 31.0) as u8 };
    let to6 = |v: f32| -> u8 { (v * 63.0 + 0.5).floor().clamp(0.0, 63.0) as u8 };
    let skia_word = pack_565(to5(cov[0]), to6(cov[1]), to5(cov[2]));
    skia_blend_lcd16(src_rgb, 256, dst, skia_word)
}

#[cfg(test)]
mod tests {
    use super::super::conditions::{SK_GAMMA_CONTRAST, SK_GAMMA_EXPONENT, TEXT_RGB};
    use super::*;

    #[test]
    fn fir_rows_sum_to_272() {
        for row in FIR {
            assert_eq!(row.iter().sum::<u32>(), 272);
        }
    }

    #[test]
    fn fir_uniform_half_is_ink_spread_and_clamped() {
        let samples = [128u8; 64];
        let out = pack_4x_h_to_channels(&samples, false);
        assert!(out.len() >= 16);
        for ch in out.iter().skip(2).take(out.len() - 4) {
            // 272*128 >> 8 = 136 = 0.53125*255: the 1/16 ink spread is present.
            assert_eq!(*ch, [136, 136, 136]);
        }
    }

    #[test]
    fn fir_zero_is_zero_and_bgr_swaps() {
        let samples = [0u8; 16];
        assert!(pack_4x_h_to_channels(&samples, false)
            .iter()
            .all(|c| *c == [0, 0, 0]));
        let ramp: Vec<u8> = (0..16).map(|i| i * 16).collect();
        let rgb = pack_4x_h_to_channels(&ramp, false);
        let bgr = pack_4x_h_to_channels(&ramp, true);
        for (a, b) in rgb.iter().zip(bgr.iter()) {
            assert_eq!(*b, [a[2], a[1], a[0]]);
        }
    }

    #[test]
    fn lut_default_buckets_match_gpu_oracle_contract() {
        // With contrast 0.5 / gamma 0 (sRGB) the correction is non-identity.
        let t = build_correcting_lut(bucket(TEXT_RGB[0]), SK_GAMMA_CONTRAST, SK_GAMMA_EXPONENT);
        assert_ne!(t[128], 128);
        assert_eq!(t[255], 255);
        // Contrast 0 + gamma 1 is the identity LUT.
        let lin = build_correcting_lut(bucket(TEXT_RGB[0]), 0.0, 1.0);
        for (i, &v) in lin.iter().enumerate() {
            assert_eq!(v, i as u8);
        }
    }

    #[test]
    fn skia_blend_zero_mask_is_identity() {
        let dst = [10u8, 20, 30, 255];
        assert_eq!(skia_blend_lcd16(TEXT_RGB, 256, dst, 0), dst);
    }

    #[test]
    fn skia_vs_shader_lut_order_is_different() {
        // Shows the difference is in LUT placement, not in the FIR sum.
        let fir = [48u8, 96, 144];
        let dst = [21u8, 28, 39, 255];
        let skia = skia_pixel_from_fir(
            fir,
            TEXT_RGB,
            255,
            dst,
            SK_GAMMA_CONTRAST,
            SK_GAMMA_EXPONENT,
        );
        let ours = our_shader_pixel_from_fir(fir, TEXT_RGB, 255, dst, SK_GAMMA_CONTRAST);
        assert_ne!(skia, ours);
    }
}
