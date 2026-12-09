//! 小字 CJK 碎裂探针：量当前代码下 app 同序列的图集位图墨量。
//!
//! `cargo test --offline --test glyph_ink_probe -- --nocapture`

#![forbid(unsafe_code)]

use zephyra_vector::text::ab_glyph_source::AbGlyphSource;
use zephyra_vector::text::sdf::{sdf_tier, SDF_PADDING};
use zephyra_vector::text::{GlyphSource, TextStyle};

fn font_bytes() -> Vec<u8> {
    std::fs::read(r"C:\Windows\Fonts\msyh.ttc").expect("msyh.ttc")
}

fn median3(r: u8, g: u8, b: u8) -> f32 {
    let (r, g, b) = (r as f32, g as f32, b as f32);
    r.max(g.min(b)).min(r.min(g.max(b))) / 255.0
}

fn ram(v: f32) -> char {
    let i = ((v.clamp(0.0, 1.0) * 255.0) as usize / 26).min(9);
    [' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'][i]
}

fn probe(ch: char, display_px: f32, dilate: bool) -> (u32, u32) {
    let bytes = font_bytes();
    let mut src = AbGlyphSource::from_bytes(1, &bytes).expect("font");
    let style = TextStyle {
        size: display_px,
        ..TextStyle::default()
    };
    if dilate {
        // 本探针测的是 14px/400 小字：<=16px 档 = 1.8（2026-12-09 恢复 Dec-5 量）。
        src.set_synthetic_bold_px(1.8);
    }
    let gid = src
        .shape(&ch.to_string(), &style)
        .first()
        .and_then(|r| r.glyphs.first())
        .map(|g| g.glyph_id)
        .unwrap_or(0);
    let r = src.rasterize(gid, sdf_tier(display_px)).expect("rasterize");
    let scale = display_px / r.base_px;
    let w = (0.75 / (2.0 * r.spread * scale)).min(0.25);
    let emb: f32 = 0.25; // SMALL_TEXT_EMBOLDEN raw (CJK small text)
    let aa = (0.25 / (2.0 * r.spread * scale))
        .clamp(1e-5, 0.5)
        .max(w.min(0.5));
    let lo = 0.5 - aa - emb;
    let hi = 0.5 + aa - emb;
    let pad = SDF_PADDING as usize;
    let mw = r.width as usize + 2 * pad;
    let mh = r.height as usize + 2 * pad;
    let mut ink = 0u32;
    let mut mid = String::new();
    for y in 0..mh {
        for x in 0..mw {
            let i = (y * mw + x) * 4;
            let sd = median3(r.sdf[i], r.sdf[i + 1], r.sdf[i + 2]);
            let t = ((sd - lo) / (hi - lo)).clamp(0.0, 1.0);
            let c = t * t * (3.0 - 2.0 * t);
            if c > 0.1 {
                ink += 1;
            }
            if y == mh / 2 {
                mid.push(ram(c));
            }
        }
    }
    eprintln!(
        "   '{ch}' {}px dilate={dilate}: bitmap {}x{} ink={ink} aa={aa:.4} lo={lo:.3}",
        display_px, r.width, r.height,
    );
    eprintln!("   mid|{mid}|");
    (r.width as u32, ink)
}

#[test]
fn small_cjk_dilation_vs_plain() {
    for ch in ['按', '钮', '复', '首', '页'] {
        eprintln!("\n##### '{ch}' 14px");
        let plain = probe(ch, 14.0, false);
        let bold = probe(ch, 14.0, true);
        eprintln!(
            "##### '{ch}': plain={} bold={} (d={} bitmap px)",
            plain.1, bold.1, 1.8f32 /* <=16px 档 */
        );
    }
}
