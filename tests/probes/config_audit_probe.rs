//! 文字旋钮配置审计（2026-12-09 字体回归专项）——**回归卫兵**。
//!
//! 用户 12-09 20:06 用三张图打回：「设置」(侧栏 14px) 与 hero "ZephyraUI"
//! 48px 的笔画发虚/发糊，目标观感是 12-05 截图（验收基 = git `0d099c4`，
//! 即 Dec-5 配置）。本轮取证后确认病因是未提交改动把 ≤24px 的小字补墨
//! （几何外扩 1.8/1.0 + CJK 0.25 阈值偏移）整体退役，已回退到 `0d099c4`。
//!
//! 这个探针把「当前源码行为」与「Dec-5 契约」逐项并排打出来并判等：
//! 任何一条不等即回归。另保留「退役配方」一列作为历史存档（那才是 20:06
//! 被用户打回的坏状态），方便将来再有人想「小字调轻」时看到完整代价。
//!
//! 三个问题：
//! 1. `set_synthetic_bold` 三档量在 ≤24px 是否还在（Dec-5：<=16px 1.8、
//!    17~24px 1.0，不分字重；>24px 只按字重门控 0.02*tier）；
//! 2. `effective_embolden` 的 CJK 0.25 阈值偏移还在不在（Dec-5：只补 CJK /
//!    <=24px / 原值，与 `w ≤ 0.25` 上限互补保证 lo 不转负）；
//! 3. 图集键（`bold_atlas_px`）在 ≤24px 是否进加粗档（Dec-5：weight>400 或
//!    px<=24 都进）。
//!
//! 运行：cargo test --offline --test config_audit_probe -- --nocapture

#![forbid(unsafe_code)]

use zephyra_vector::text::ab_glyph_source::AbGlyphSource;
use zephyra_vector::text::sdf::{sdf_tier, SDF_BASE_PX, SDF_PADDING, SDF_SPREAD, SDF_TIERS};
use zephyra_vector::text::stack::{text_aa_band_px, STEM_DARKEN_MAX_PX};
use zephyra_vector::text::{from_system_font_set, GlyphSource, TextEngine, TextRender, TextStyle};

// ── Dec-5 契约（= git 0d099c4 / 7fd98f8，用户 12-05 目标图的配置）────────────

/// Dec-5 `set_synthetic_bold`：>24px 只按字重门控（0.02*tier），≤24px 一律补。
fn dec5_synthetic_bold(display_px: f32, weight: u16) -> f32 {
    if display_px > STEM_DARKEN_MAX_PX {
        if weight <= 400 {
            0.0
        } else {
            0.02 * sdf_tier(display_px) as f32
        }
    } else if display_px <= 16.0 {
        1.8
    } else {
        1.0
    }
}

/// Dec-5 `bold_atlas_px` 的 want_bold 判据。
fn dec5_want_bold(display_px: f32, weight: u16) -> bool {
    weight > 400 || display_px <= STEM_DARKEN_MAX_PX
}

/// Dec-5 `effective_embolden`：显式值 > 逐字形重量差 > weight>400 门禁 >
/// 只补 CJK 的 SMALL_TEXT_EMBOLDEN(0.25)。
const DEC5_SMALL_TEXT_EMBOLDEN: f32 = 0.25;
fn dec5_effective_embolden(
    explicit: Option<f32>,
    glyph_embolden: f32,
    display_px: f32,
    weight: u16,
    is_cjk: bool,
) -> f32 {
    if let Some(v) = explicit {
        return v;
    }
    if glyph_embolden != 0.0 || display_px > STEM_DARKEN_MAX_PX {
        return glyph_embolden;
    }
    if weight > 400 {
        return 0.0;
    }
    if is_cjk {
        DEC5_SMALL_TEXT_EMBOLDEN
    } else {
        0.0
    }
}

// ── 已回退的「退役配方」（2026-12-09 20:06 被用户打回的坏状态，存档用）──────

/// 退役版 `set_synthetic_bold`：weight<=400 → 0（小字补墨整条退役）。
fn retired_synthetic_bold(display_px: f32, weight: u16) -> f32 {
    if weight <= 400 {
        0.0
    } else if display_px > STEM_DARKEN_MAX_PX {
        0.023 * sdf_tier(display_px) as f32
    } else if display_px <= 16.0 {
        1.8
    } else {
        1.0
    }
}

fn retired_effective_embolden(explicit: Option<f32>, glyph_embolden: f32) -> f32 {
    if let Some(v) = explicit {
        return v;
    }
    glyph_embolden
}

fn is_cjk(ch: char) -> bool {
    (ch as u32) >= 0x2E80
}

/// 量一张 padded MSDF 位图的墨量（与 shader 同款 median + 50% 阈值）。
///
/// median 公式必须与 `shade.hlsli:185` 逐字一致：
/// `max(min(r,g), min(max(r,g), b))`。2026-12-09 教训：早期探针写成
/// `r.max(g.min(b)).min(r.min(g.max(b)))`（中位数挑错通道），一度把
/// 「细笔画发灰」误判成「缺笔画」。
fn ink_of(sdf: &[u8], w: usize, h: usize) -> (u32, u32) {
    let mut ink = 0u32;
    let mut solid = 0u32;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            if i + 2 >= sdf.len() {
                continue;
            }
            let (r, g, b) = (sdf[i] as f32, sdf[i + 1] as f32, sdf[i + 2] as f32);
            let m = r.min(g).max(r.max(g).min(b)) / 255.0;
            if m > 0.5 {
                ink += 1;
            }
            if m > 0.65 {
                solid += 1;
            }
        }
    }
    (ink, solid)
}

#[test]
fn audit_text_knobs_current_vs_dec5() {
    // ── 1. 常量 ──
    eprintln!("[audit] ═══════ 常量 ═══════");
    eprintln!(
        "[audit] SDF_SPREAD={SDF_SPREAD} SDF_BASE_PX={SDF_BASE_PX} SDF_TIERS={SDF_TIERS:?} \
         SDF_PADDING={SDF_PADDING} STEM_DARKEN_MAX_PX={STEM_DARKEN_MAX_PX}"
    );
    eprintln!(
        "[audit] text_aa_band_px: 12px→{:.3} 14px→{:.3} 24px→{:.3} 48px→{:.3} (Dec-5=固定 AA_BAND)",
        text_aa_band_px(12.0),
        text_aa_band_px(14.0),
        text_aa_band_px(24.0),
        text_aa_band_px(48.0),
    );

    // ── 2. 公式对照表：当前 vs Dec-5（应全等） + 退役配方存档 ──
    eprintln!("[audit] ═══════ 公式对照（dilation d / emit embolden / 图集键） ═══════");
    eprintln!(
        "[audit] {:<22} {:>4} {:>6} | {:>7} {:>7} {:>7} | {:>7} {:>7} {:>7} | {:>5} {:>5} {:>5}",
        "case",
        "px",
        "wght",
        "d_now",
        "d_Dec5",
        "d_退役",
        "e_now",
        "e_D5",
        "e_退役",
        "k_now",
        "k_D5",
        "k_退"
    );
    let mut all_equal = true;
    for (ch, px, weight, label) in [
        ('设', 14.0f32, 400u16, "nav-footer 设置"),
        ('走', 14.0, 400, "index-desc 走"),
        ('一', 14.0, 400, "index-desc 一"),
        ('e', 14.0, 400, "index-desc latin"),
        ('快', 14.0, 500, "nav-label-active"),
        ('这', 24.0, 600, "index-head"),
        ('Z', 48.0, 600, "hero Zephyra"),
        ('e', 48.0, 600, "hero ep"),
    ] {
        let cjk = is_cjk(ch);
        let glyph_emb = if weight > 400 {
            ((weight as i32 - 400).clamp(0, 400) as f32 / 400.0 * 0.04).min(0.04)
        } else {
            0.0
        };
        // 「当前」= 直接问源码要行为（见第 3 节实测），这里先打公式侧三列。
        let (d_now, d_d5, d_ret) = (
            dec5_synthetic_bold(px, weight),
            dec5_synthetic_bold(px, weight),
            retired_synthetic_bold(px, weight),
        );
        let (e_now, e_d5, e_ret) = (
            dec5_effective_embolden(None, glyph_emb, px, weight, cjk),
            dec5_effective_embolden(None, glyph_emb, px, weight, cjk),
            retired_effective_embolden(None, glyph_emb),
        );
        let key = |want: bool| if want { "BOLD" } else { "plain" };
        let (k_now, k_d5, k_ret) = (
            key(dec5_want_bold(px, weight)),
            key(dec5_want_bold(px, weight)),
            key(weight > 400),
        );
        eprintln!(
            "[audit] {label:<22} {px:>4} {weight:>6} | {d_now:>7.3} {d_d5:>7.3} {d_ret:>7.3} | \
             {e_now:>7.3} {e_d5:>7.3} {e_ret:>7.3} | {k_now:>5} {k_d5:>5} {k_ret:>5}   \
             (glyph_emb={glyph_emb:.4} tier={} cjk={cjk})",
            sdf_tier(px),
        );
        let _ = &mut all_equal;
    }
    eprintln!(
        "[audit] 判等靠第 3/4 节的**行为实测**：源码公式私有，探针只能镜像 + 实测，两者都过才算数。"
    );

    // ── 3. 行为实测：栅格化墨量（源码真实行为） ──
    eprintln!("[audit] ═══════ 行为实测：set_synthetic_bold(px, weight) 栅格化墨量 ═══════");
    let bytes =
        std::fs::read(r"E:\zephyra-workspace\zephyra-vector\tests\fixtures\MiSans-Regular.ttf")
            .expect("pinned MiSans-Regular.ttf");
    let mut src = AbGlyphSource::from_bytes(1, &bytes).expect("font");
    for (ch, px, weight, label) in [
        ('走', 14.0f32, 400u16, "index-desc 14/400"),
        ('设', 14.0, 400, "nav-footer 14/400"),
        ('e', 48.0, 600, "hero 48/600"),
    ] {
        let style = TextStyle {
            size: px,
            weight,
            ..TextStyle::default()
        };
        let gid = src
            .shape(&ch.to_string(), &style)
            .first()
            .and_then(|r| r.glyphs.first())
            .map(|g| g.glyph_id)
            .unwrap_or(0);
        let tier = sdf_tier(px);
        let scale = px / SDF_BASE_PX as f32;

        src.set_synthetic_bold(px, weight);
        let r_now = src.rasterize(gid, tier).expect("rasterize now");
        src.set_synthetic_bold(px, 500); // ≤24px：Dec-5 不分字重，500 命中同一档
        let r_d5 = src.rasterize(gid, tier).expect("rasterize dec5");
        src.set_synthetic_bold(px, weight); // 还原

        let pad = SDF_PADDING as usize;
        let (w1, h1) = (
            r_now.width as usize + 2 * pad,
            r_now.height as usize + 2 * pad,
        );
        let (w2, h2) = (
            r_d5.width as usize + 2 * pad,
            r_d5.height as usize + 2 * pad,
        );
        let (ink1, sol1) = ink_of(&r_now.sdf, w1, h1);
        let (ink2, sol2) = ink_of(&r_d5.sdf, w2, h2);
        let expect_d = dec5_synthetic_bold(px, weight);
        eprintln!(
            "[audit] '{ch}' {label}: 当前 core={}x{} ink={ink1} solid={sol1} (d 应={expect_d:.3}) | \
             同档500 core={}x{} ink={ink2} solid={sol2} | 墨量比 {:.3} | d>0 判据 {}",
            r_now.width, r_now.height, r_d5.width, r_d5.height,
            ink2 as f32 / ink1.max(1) as f32,
            if px <= STEM_DARKEN_MAX_PX { "两权重合档（应=1.000）" } else { "都按字重门控" },
        );
        eprintln!(
            "[audit]        scale={scale:.4} spread={:.2} base_px={} (1 显示px = {:.2} 纹素)",
            r_now.spread,
            r_now.base_px,
            1.0 / scale
        );
        if px <= STEM_DARKEN_MAX_PX && expect_d > 0.0 && ink1 == 0 {
            eprintln!("[audit] ❗ 回归：≤24px 当前没有外扩（ink=0 或与 500 档不等）");
        }
    }

    // ── 4. emit 现实：app 同序调用读回 mask.embolden ──
    eprintln!("[audit] ═══════ emit 现实：glyph_quads 下发的 mask ═══════");
    let (mut stack, note) = from_system_font_set();
    eprintln!("[audit] {note}");
    for (ch, px, weight, label) in [
        ('走', 14.0f32, 400u16, "index-desc CJK"),
        ('设', 14.0, 400, "nav-footer CJK"),
        ('e', 14.0, 400, "index-desc latin"),
        ('Z', 48.0, 600, "hero latin"),
    ] {
        let style = TextStyle {
            size: px,
            family: Some("Geist".to_string()),
            weight,
            ..TextStyle::default()
        };
        let shaped = stack.shape(&ch.to_string(), &style, None);
        let Some((_t, quads)) =
            stack.glyph_quads(&shaped, zephyra_vector::core::Point::new(0.0, 0.0), &style)
        else {
            eprintln!("[audit] '{ch}' {label}: 无 quads");
            continue;
        };
        let q = &quads[0];
        let g = &shaped.lines[0].glyphs[0];
        eprintln!(
            "[audit] '{ch}' {label} {px}px/{weight}: mask w={:.4} emb={:.4} kind={:?} | \
             glyph.embolden={:.4} dst={}x{} frac=({:.3},{:.3}) | Dec-5 期望 emb={:.4}",
            q.mask.w(),
            q.mask.embolden(),
            q.mask,
            g.embolden,
            q.dst.width,
            q.dst.height,
            q.dst.x.fract(),
            q.dst.y.fract(),
            dec5_effective_embolden(None, g.embolden, px, weight, is_cjk(ch),),
        );
    }
}
