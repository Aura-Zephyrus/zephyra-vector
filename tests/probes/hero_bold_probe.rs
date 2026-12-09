//! hero 48px / weight 600 的生产链路探针：segoeui（400 面相 600 需求）。
//!
//! 直接量 `AbGlyphSource::rasterize` 在 `set_synthetic_bold(48, 600)` 之下
//! 产出的 MSDF 覆盖率，是否真的比 Regular 粗 —— 复刻 stack.rs 的全部判据。
//!
//! `cargo test --offline --test hero_bold_probe -- --nocapture`

#![forbid(unsafe_code)]

use zephyra_vector::text::ab_glyph_source::AbGlyphSource;
use zephyra_vector::text::sdf::{sdf_tier, SDF_PADDING};
use zephyra_vector::text::stack::{text_aa_band_px, STEM_DARKEN_MAX_PX};
use zephyra_vector::text::{GlyphSource, TextStyle};

fn font_bytes() -> Vec<u8> {
    std::fs::read(r"C:\Windows\Fonts\segoeui.ttf").expect("segoeui.ttf")
}

fn median3(r: u8, g: u8, b: u8) -> f32 {
    let (r, g, b) = (r as f32, g as f32, b as f32);
    r.max(g.min(b)).min(r.min(g.max(b))) / 255.0
}

fn shader_coverage(sd: f32, aa: f32, emb: f32) -> f32 {
    let lo = 0.5 - aa - emb;
    let hi = 0.5 + aa - emb;
    let t = ((sd - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 复刻 fontset::embolden_for：segoeui actual=400。
fn embolden_for(want: u16) -> f32 {
    let actual = 400i32;
    ((want as i32 - actual).clamp(0, 400) as f32 / 400.0 * 0.04).min(0.04)
}

fn probe_glyph(ch: char, display_px: f32, weight: u16, dilate: bool) -> (u32, u32, f32) {
    let bytes = font_bytes();
    let mut src = AbGlyphSource::from_bytes(1, &bytes).expect("font");
    let style = TextStyle {
        weight,
        ..TextStyle::default()
    };
    // 生产判据：weight > 400 || 小字号才加粗（stack.rs:1725 同款）。
    let want_bold = style.weight > 400 || display_px <= STEM_DARKEN_MAX_PX;
    if dilate {
        // 生产判据：ab_glyph_source::set_synthetic_bold（2026-12-09 三档量）
        let d = if display_px > STEM_DARKEN_MAX_PX {
            if weight <= 400 {
                0.0
            } else {
                0.02 * sdf_tier(display_px) as f32
            }
        } else if display_px <= 16.0 {
            1.8
        } else {
            1.0
        };
        eprintln!("   want_bold={want_bold} dilation d={d}");
        src.set_synthetic_bold_px(d);
    }
    let gid = src
        .shape(&ch.to_string(), &style)
        .first()
        .and_then(|r| r.glyphs.first())
        .map(|g| g.glyph_id)
        .unwrap_or(0);
    let r = src.rasterize(gid, sdf_tier(display_px)).expect("rasterize");
    let scale = display_px / r.base_px;
    let band = text_aa_band_px(display_px);
    let w = band / (2.0 * r.spread * scale);
    let aa = (0.25 / (2.0 * r.spread * scale))
        .clamp(1e-5, 0.5)
        .max(w.min(0.5));
    let emb = embolden_for(weight);
    let pad = SDF_PADDING as usize;
    let mw = r.width as usize + 2 * pad;
    let mh = r.height as usize + 2 * pad;
    let (mut tot, mut solid) = (0u32, 0u32);
    let mut mid_row = String::new();
    for y in 0..mh {
        for x in 0..mw {
            let i = (y * mw + x) * 4;
            let sd = median3(r.sdf[i], r.sdf[i + 1], r.sdf[i + 2]);
            let c = shader_coverage(sd, aa, emb);
            if c > 0.1 {
                tot += 1;
                if c >= 0.78 {
                    solid += 1;
                }
            }
            if y == mh / 2 {
                let ramp = [' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'];
                let idx = ((c * 255.0) as usize / 26).min(9);
                mid_row.push(ramp[idx]);
            }
        }
    }
    eprintln!("   aa={aa:.4} emb={emb:.4} band={band:.2} w={w:.4}");
    eprintln!("   ink={tot} solid={solid}");
    eprintln!("   mid|{mid_row}|");
    (tot, solid, r.base_px)
}

/// 量 48px/600 加粗 vs 不加粗的覆盖率差。dilate=false 只作对照：
/// weight=400 时生产判据本来就不外扩，两列相同是预期。
#[test]
fn hero_48_600_segoeui_bold_or_thin() {
    for (ch, px, w, label) in [
        ('Z', 48.0f32, 600u16, "hero Z 48/600"),
        ('Z', 48.0, 400, "对照 Z 48/400"),
    ] {
        eprintln!("\n##### '{ch}' {label} (dilate=true)");
        let a = probe_glyph(ch, px, w, true);
        eprintln!("##### '{ch}' {label} (dilate=false)");
        let b = probe_glyph(ch, px, w, false);
        eprintln!(
            "##### {label}: 加粗 ink {}→{} solid {}→{}",
            b.0, a.0, b.1, a.1
        );
        if w > 400 {
            assert!(a.0 > b.0, "{label}：加粗后墨量没有增加 —— 几何外扩没生效");
        }
    }
}
