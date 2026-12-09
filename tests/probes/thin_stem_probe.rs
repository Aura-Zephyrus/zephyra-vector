//! 细横笔发灰探针：走**生产链路**（`AbGlyphSource::rasterize`，含合成粗体 +
//! `msdf::generate`），再套 shader 等价的 median/smoothstep，复刻生产的
//! `embolden_for` / `effective_embolden` / `text_aa_band_px`，量出最终覆盖率。
//!
//! `cargo test --offline --test thin_stem_probe -- --nocapture`

#![forbid(unsafe_code)]

use zephyra_vector::text::ab_glyph_source::AbGlyphSource;
use zephyra_vector::text::sdf::{sdf_tier, SDF_PADDING};
use zephyra_vector::text::stack::{text_aa_band_px, STEM_DARKEN_MAX_PX};
use zephyra_vector::text::{GlyphSource, TextStyle};

fn font_bytes() -> Vec<u8> {
    std::fs::read(r"E:\zephyra-workspace\zephyra-vector\tests\fixtures\MiSans-Regular.ttf")
        .expect("pinned MiSans-Regular.ttf")
}

fn ramp(v: u8) -> char {
    let i = (v as usize / 26).min(9);
    [' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'][i]
}

/// shader 里的 median + smoothstep（等价实现）。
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

/// 复刻 `fontset::FontSet::embolden_for`（MiSans-Regular ⇒ actual = 400）。
fn embolden_for(want: u16) -> f32 {
    let actual = 400i32;
    ((want as i32 - actual).clamp(0, 400) as f32 / 400.0 * 0.04).min(0.04)
}

/// 复刻 `stack::effective_embolden` 的当前实现（私有，探针里对齐逻辑）。
///
/// 2026-12-09 恢复 Dec-5 行为：只补 CJK、原值 SMALL_TEXT_EMBOLDEN。
fn effective_embolden(
    style: &TextStyle,
    glyph_embolden: f32,
    display_px: f32,
    is_cjk: bool,
) -> f32 {
    if let Some(v) = style.embolden {
        return v;
    }
    if glyph_embolden != 0.0 || display_px > STEM_DARKEN_MAX_PX {
        return glyph_embolden;
    }
    // 2026-12-09 门禁：面已至少和请求一样粗（600 请求 + 真粗体面）时不叠补墨。
    if style.weight > 400 {
        return 0.0;
    }
    if is_cjk {
        0.25
    } else {
        0.0
    }
}

#[test]
fn thin_stem_probe() {
    let bytes = font_bytes();
    let mut src = AbGlyphSource::from_bytes(1, &bytes).expect("font");
    for (ch, display_px, weight, label) in [
        ('概', 13.0f32, 400u16, "group-title 13/400"),
        ('设', 14.0, 500, "nav-footer 14/500"),
        ('e', 14.0, 400, "card-desc latin 14/400"),
    ] {
        let style = TextStyle {
            weight,
            ..TextStyle::default()
        };
        // production: embolden_for → g.embolden
        let glyph_emb = embolden_for(weight);
        // production: effective_embolden（is_cjk 与 emit 侧同判据）
        let is_cjk = (ch as u32) >= 0x2E80;
        let eff = effective_embolden(&style, glyph_emb, display_px, is_cjk);
        // production: set_synthetic_bold（几何外扩）
        src.set_synthetic_bold(display_px, weight);
        let gid = src
            .shape(&ch.to_string(), &style)
            .first()
            .and_then(|r| r.glyphs.first())
            .map(|g| g.glyph_id)
            .unwrap_or(0);
        let r = src.rasterize(gid, sdf_tier(display_px)).expect("rasterize");
        let scale = display_px / r.base_px;
        let band = text_aa_band_px(display_px);
        // 2026-12-09：emit 侧把 Dec-5 着色器上限 min(w, 0.25) 折到了 CPU，
        // 探针对齐同一条链（Core 提交的 DXBC/WGSL 仍是 min(w, 0.5)，不绑定）。
        let w = (band / (2.0 * r.spread * scale)).min(0.25);
        // shader: aa = max(clamp(0.25*fwidth,1e-5,0.5), min(w,0.5))；每显示像素的
        // fwidth = 1/(2*spread*scale)
        let aa = (0.25 / (2.0 * r.spread * scale))
            .clamp(1e-5, 0.5)
            .max(w.min(0.5));
        let pad = SDF_PADDING as usize;
        let mw = r.width as usize + 2 * pad;
        let mh = r.height as usize + 2 * pad;
        println!(
            "\n##### '{ch}' {label}: weight={weight} glyph_emb={glyph_emb:.4} eff_emb={eff:.4} \
             band={band:.3} w={w:.4} aa={aa:.4} (STEM_MAX={STEM_DARKEN_MAX_PX})"
        );
        let (mut solid, mut grey, mut tot) = (0u32, 0u32, 0u32);
        for y in 0..mh {
            for x in 0..mw {
                let i = (y * mw + x) * 4;
                let sd = median3(r.sdf[i], r.sdf[i + 1], r.sdf[i + 2]);
                let c = shader_coverage(sd, aa, eff);
                if c > 0.1 {
                    tot += 1;
                    if c >= 0.78 {
                        solid += 1;
                    } else if c >= 0.235 {
                        grey += 1;
                    }
                }
            }
        }
        println!("   ink={tot} solid>=200={solid} grey60-200={grey}");
        for y in [mh / 2 - 4, mh / 2, mh / 2 + 4] {
            let row = &r.sdf[y * mw * 4..(y + 1) * mw * 4];
            let x0 = mw / 2 - 16;
            let x1 = mw / 2 + 8;
            let mut med = String::new();
            let mut cov = String::new();
            for x in x0..x1 {
                let i = x * 4;
                let sd = median3(row[i], row[i + 1], row[i + 2]);
                med.push(ramp((sd * 255.0) as u8));
                cov.push(ramp((shader_coverage(sd, aa, eff) * 255.0) as u8));
            }
            println!("   y={y:3} med|{med}| cov|{cov}|");
        }
    }
}
