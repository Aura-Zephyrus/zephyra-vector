//! `text-stroke` 的 SDF 环生成（G09）。
//!
//! 描边不是"再画一遍正文"：那只会把字形加粗。这里从**同一份轮廓的 SDF**派生
//! 一圈以轮廓为中心的环（outline-centered ring），再交给现有的 mode 2（MSDF）
//! 采样路径上屏。于是：
//!
//! - 不新增 shader / DXBC / 顶点字段；描边 quad 与正文 quad 只差 uv、颜色、
//!   稍微外扩的 `dst` 和 `mask` 的 `w`；
//! - 图集键用 `STROKE_FLAG`（bit 29）把环与正文分开缓存；
//! - 颜色复用 `GlyphQuad::color`，所以主题色 / 阴影色走的是同一条下行链。

use super::atlas::AtlasRaster;

/// 把 DIP 描边宽度换算成 SDF 基准像素（图集字节所在的空间）。
///
/// 图集是按基准档 `base_px` 栅格化的，而样式里的宽度是显示 DIP；不换算的话
/// 同一份 SDF 在 16px 与 64px 字号下会得到完全不同的屏幕描边宽度。
pub fn width_in_base_px(width_dip: f32, base_px: f32, display_px: f32) -> f32 {
    if display_px <= 0.0 || width_dip <= 0.0 {
        return 0.0;
    }
    (width_dip * base_px / display_px).max(0.0)
}

/// 由正文 SDF 派生以等值面 128 为中心的环。
///
/// SDF 编码：`128` = 轮廓边缘，字节 0..255 覆盖 `[-2·spread, +2·spread]` 基准像素。
/// 对每字节取到轮廓的距离 `d`，环在 `|d| <= half_width` 内取值大于 128、在带外
/// 小于 128；mode 2 的 smoothstep 会把这条带的两端各抗锯齿一次。
///
/// `half_width <= 0` 时返回原样拷贝（描边宽度为 0 的合法退化）。
pub fn ring_sdf(src: &[u8], spread: f32, half_width_px: f32) -> Vec<u8> {
    if half_width_px <= 0.0 || spread <= 0.0 {
        return src.to_vec();
    }
    let byte_per_px = 255.0 / (2.0 * spread);
    let limit = half_width_px.max(0.0);
    // AtlasRaster::sdf 是 RGB(MSDF)+alpha(SDF)，**4 字节一个像素**；
    // 逐通道做同一变换，三通道中位数仍是一份合法 MSDF，mode 2 可直接采样。
    const BPP: usize = 4;
    let mut out = Vec::with_capacity(src.len());
    for px in src.chunks_exact(BPP) {
        for &v in px {
            let dist = (v as f32 - 128.0) / byte_per_px;
            // 带内为正 ⇒ 抬到 128 以上；带外为负 ⇒ 压到 128 以下。等值面 128
            // 在 mode 2 里是 0.5 覆盖率，带外若也钳到 128 会变成覆盖整个 quad
            // 的半透明光晕，而不是一条有限宽的描边环。
            let signed = (limit - dist.abs()) * byte_per_px;
            out.push((128.0 + signed).round().clamp(0.0, 255.0) as u8);
        }
    }
    out
}

/// 派生一份与正文同几何的环位图，可直接作为独立图集条目插入。
pub fn ring_raster(body: &AtlasRaster, half_width_px: f32) -> AtlasRaster {
    AtlasRaster {
        offset: body.offset,
        width: body.width,
        height: body.height,
        sdf: ring_sdf(&body.sdf, body.spread, half_width_px),
        spread: body.spread,
        base_px: body.base_px,
        is_bitmap: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_width_is_identity() {
        let src = vec![0u8, 64, 128, 192, 255, 96, 160, 224];
        assert_eq!(ring_sdf(&src, 8.0, 0.0), src);
    }

    #[test]
    fn ring_peaks_at_the_outline_and_falls_off() {
        // spread=8 ⇒ 每字节 ≈15.94 基准像素；128=轮廓。两个像素 × 4 通道。
        let src = vec![64u8, 64, 64, 64, 128, 128, 128, 128];
        let ring = ring_sdf(&src, 8.0, 2.0);
        assert!(ring[0] < 128, "离轮廓 4px 的带外必须落到 128 以下");
        assert!(ring[4] > 128, "轮廓处必须是环的峰值");
        assert!(ring[7] > 128, "四个通道都要被变换，不能只动 R");
    }

    #[test]
    fn width_scales_with_the_atlas_tier_ratio() {
        let base = width_in_base_px(1.0, 128.0, 16.0);
        let big = width_in_base_px(1.0, 256.0, 32.0);
        assert!((base - big).abs() < 1e-6, "相同 tier/display 比应给出同宽");
        assert_eq!(width_in_base_px(1.0, 128.0, 0.0), 0.0);
    }
}
