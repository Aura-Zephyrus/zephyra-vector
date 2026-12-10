// 本文件由 text.rs 的 #[cfg(test)] mod tests 抽出 —— 测试代码与生产代码分离。
// 模块路径不变（src 里的声明用 #[path] 指过来），所以 use super::* 与私有可见性都照旧。

use super::*;
use crate::text::stack::FixedWidth;
use crate::text::{GlyphSource, TextDirection, TextEngine, TextRender, TextStyle};

/// 按路径加载字体并直接拿到来源（不给文本栈），供整形级断言使用。
fn source_at(path: &str) -> Option<AbGlyphSource> {
    AbGlyphSource::from_bytes(0, &std::fs::read(path).ok()?).ok()
}

/// GSUB/GPOS 断言需要"确实带这些表"的字体。本机 Windows 字体满足，否则跳过。
fn shaping_source() -> Option<AbGlyphSource> {
    source_at(r"C:\Windows\Fonts\segoeui.ttf")
}

/// 系统字体可用时才跑这些断言 —— CI 上不该因为"没装某字体"而失败。
fn system_stack() -> Option<TextStack<AbGlyphSource>> {
    match AbGlyphSource::from_bytes(0, std::fs::read(FONT_CANDIDATES[0]).ok()?.as_slice()) {
        Ok(s) => Some(TextStack::new(s)),
        Err(_) => None,
    }
}

/// `px_scale` 是把 em 翻成 ab_glyph 行高的唯一入口。契约：
/// 换算后的 scale 装回字体，`.height()`（行高像素）必须等于
/// `em × hhea行高 / upem`。
///
/// 这条钉的是本次实测的 bug：ab_glyph 的 `PxScale::from(x)` 是**行高**语义，
/// 直接拿 em 传进去（`.height() == em`），Segoe UI（hhea = 1.33 em）的全部
/// 文字一律渲成 0.75 倍。此处对 Segoe 期望 15.96 而实测 12 —— 两种写法
/// 只差这一个比例，症状是整库文字变小且行距松弛。
#[test]
fn px_scale_maps_em_to_font_line_height() {
    use ab_glyph::{Font, ScaleFont};
    let Ok(bytes) = std::fs::read(FONT_CANDIDATES[0]) else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    let src = match AbGlyphSource::from_bytes(0, &bytes) {
        Ok(s) => s,
        Err(_) => return,
    };
    let upem = src.font.units_per_em().unwrap_or(1000.0).max(1.0);
    let ratio = src.font.height_unscaled() / upem;
    for em in [12.0f32, 14.0, 16.0, 34.0, 48.0] {
        let scaled = src.font.as_scaled(src.px_scale(em));
        let expect = em * ratio;
        assert!(
            (scaled.height() - expect).abs() < 0.01,
            "px_scale({em}) 的行高应为 {expect:.2}（= em × {ratio:.3}），实测 {}。\
                 em 与行高混用时这里恰好等于 em —— 那是 0.75 倍文字的成因",
            scaled.height()
        );
    }
}

/// 大写字母的位图必须是**cap 高度**（≈0.7em），不是 0.75 倍缩放后的 0.53em。
///
/// 实测过：34px 的 'Z' 位图曾只有 15×18（GDI 基准 19×24）。0.75 这个比例
/// 对所有拉丁字体都成立，所以阈值取 0.55em / 0.9em 两侧夹。
#[test]
fn capital_ink_is_cap_height_not_three_quarters() {
    use crate::text::GlyphSource as _;
    let Ok(bytes) = std::fs::read(FONT_CANDIDATES[0]) else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    let mut src = match AbGlyphSource::from_bytes(0, &bytes) {
        Ok(s) => s,
        Err(_) => return,
    };
    let id = src.glyph_id('H');
    // 传入的是排版端选好的 SDF 基准档位，这里用默认档 64。
    let base = crate::text::SDF_BASE_PX;
    let r = src.rasterize(id, base).expect("'H' 必须栅格化出位图");
    assert_eq!(r.base_px, base as f32);
    let ratio = r.height as f32 / crate::text::SDF_BASE_PX as f32;
    assert!(
        (0.55..0.90).contains(&ratio),
        "'H' 基准位图高 {} = {ratio:.2}em；cap 高度应约 0.7em。\
             实测 0.5 出头说明字被按 upem/hhea 比例缩小了（em 与行高混用）",
        r.height
    );
}

/// offset 必须是**屏幕方向**（y 向下，基线之上为负）。
///
/// 这条钉的是第二个 bug：offset 的约定说反后，core 的 `dst.y` 公式也跟着反，
/// 每个字形的**顶部贴到基线**上 —— 同一行里 'h' 与 'e' 顶相同、底差一个字高，
/// descender 整个不见。实测 34px 行 'e' 顶 71 / 'h' 顶 72（应相差约 7）。
#[test]
fn raster_offset_is_screen_space_y_down() {
    use crate::text::GlyphSource as _;
    let Ok(bytes) = std::fs::read(FONT_CANDIDATES[0]) else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    let mut src = match AbGlyphSource::from_bytes(0, &bytes) {
        Ok(s) => s,
        Err(_) => return,
    };
    // 'H'：无 descender，整个位图在基线**之上** → offset.y 负、bottom 恰在 0 附近。
    let h_id = src.glyph_id('H');
    let h = src.rasterize(h_id, 34).expect("'H'");
    assert!(
        h.offset.y < 0.0,
        "'H' 的 offset.y 应为负（位图在基线之上），实测 {}",
        h.offset.y
    );
    assert!(
        (h.offset.y + h.height as f32).abs() <= 1.5,
        "'H' 无 descender，位图底应落在基线上，实测 {}",
        h.offset.y + h.height as f32
    );
    // 'p'：有 descender → 位图底伸到基线**下面**（offset.y + height > 0）。
    let p_id = src.glyph_id('p');
    let p = src.rasterize(p_id, 34).expect("'p'");
    assert!(
        p.offset.y < 0.0,
        "'p' 的 offset.y 应为负（位图主体在基线之上），实测 {}",
        p.offset.y
    );
    assert!(
        p.offset.y + p.height as f32 > 1.0,
        "'p' 有 descender，位图底应在基线之下，实测 {}",
        p.offset.y + p.height as f32
    );
}

#[test]
fn a_real_font_measures_and_renders() {
    let Some(mut s) = system_stack() else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    let style = TextStyle {
        size: 16.0,
        ..Default::default()
    };
    let shaped = s.shape("Hello", &style, None);
    assert!(shaped.size.width > 0.0, "真实字体必须测出非零宽度");
    assert_eq!(shaped.lines.len(), 1);

    let (_atlas, quads) = s
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .unwrap();
    assert!(!quads.is_empty(), "应产出字形四边形");
    for q in &quads {
        assert!(q.uv.x >= 0.0 && q.uv.y >= 0.0 && q.uv.x + q.uv.width <= 1.0);
        assert!(q.dst.width > 0.0 && q.dst.height > 0.0);
    }
}

#[test]
fn space_advances_but_renders_nothing() {
    let Some(mut s) = system_stack() else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    let style = TextStyle::default();
    // 空格的步进应大于 0（它确实占空间）。
    assert!(
        s.advance(' ', &style) > 0.0,
        "空格必须推进光标，否则单词会粘在一起"
    );
    let shaped = s.shape("a a", &style, None);
    let (_atlas, quads) = s
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .unwrap();
    // 3 个字符，但空格没有位图 → 只有 2 个可绘制四边形。
    assert_eq!(quads.len(), 2, "空格有步进无位图，不应产出四边形");
}

#[test]
fn a_missing_glyph_becomes_the_replacement_character() {
    let Some(mut s) = system_stack() else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    use crate::text::GlyphSource as _;
    let style = TextStyle::default();
    // 私用区字符几乎肯定不在任何系统字体里。
    let missing = '\u{E000}';
    let id = s.source_mut().glyph_id(missing);
    let normal = s.source_mut().glyph_id('A');
    assert_ne!(id, normal, "缺失字符应映射到替换字符而不是复用正常字形");
    // 关键是它**有宽度**（会被画成豆腐框），而不是静默消失。
    assert!(
        s.advance(missing, &style) > 0.0,
        "缺失字符必须有步进，否则布局会把它当不存在"
    );
}

#[test]
fn the_same_text_packs_each_glyph_once() {
    let Some(mut s) = system_stack() else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    let style = TextStyle::default();
    let shaped = s.shape("repeat repeat", &style, None);
    let _ = s.glyph_quads(&shaped, Point::new(0.0, 0.0), &style);
    let first = s.atlas_stats().glyphs;
    let _ = s.glyph_quads(&shaped, Point::new(0.0, 0.0), &style);
    assert_eq!(s.atlas_stats().glyphs, first, "同一字形不得重复打包");
}

#[test]
fn one_sdf_bitmap_serves_every_display_size() {
    let Some(mut s) = system_stack() else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    // 12 / 36 同属 128 档：位图本体共用一份，四边形按字号缩放。但 **≤24px 的
    // 小字走 stem darkening**（`bold_atlas_px` 的 want_bold 判据含
    // `display_px <= 24`），所以 12px 与 36px 落在不同的图集键上 —— 共两份位图，
    // 这是预期行为（见 `stack::effective_embolden` 的注释）。
    let small = TextStyle {
        size: 12.0,
        ..Default::default()
    };
    let large = TextStyle {
        size: 36.0,
        ..Default::default()
    };
    let before = s.atlas_stats().glyphs;
    let a = s.shape("H", &small, None);
    let (_, qa) = s.glyph_quads(&a, Point::new(0.0, 0.0), &small).unwrap();
    let b = s.shape("H", &large, None);
    let (_, qb) = s.glyph_quads(&b, Point::new(0.0, 0.0), &large).unwrap();
    let after = s.atlas_stats().glyphs;
    // 同一字号重复取用不得新增（复用那份位图）
    let b2 = s.shape("H", &large, None);
    let (_, _qb2) = s.glyph_quads(&b2, Point::new(0.0, 0.0), &large).unwrap();
    assert_eq!(after, before + 2, "小字补墨合成粗体占位应占一个位图");
    assert_eq!(
        s.atlas_stats().glyphs,
        after,
        "同一字号重复取用不得新增位图"
    );
    assert!(
        s.atlas_stats().glyphs == after,
        "同字号重复取值不应再造位图"
    );
    // ── 线性放大只在**同一外扩档内**成立 ──
    // 2026-12-10 修裁剪缺陷后，位图按**外扩后**的 bounds 分配：<=24px 两档
    // （1.8 / 1.0）的位图比 raw 大 2·d 纹理，>24px（d=0）就是 raw。跨档因此
    // 不再严格等比 —— 12px(d=1.8) 与 36px(d=0) 的比值 > 3，这正是外扩生效的
    // 证据（修复前两档 core 尺寸完全相同，比值恒为 3.0，但外扩被整份裁掉）。
    let mid_a = TextStyle {
        size: 20.0,
        ..Default::default()
    };
    let mid_b = TextStyle {
        size: 24.0,
        ..Default::default()
    };
    let ma = s.shape("H", &mid_a, None);
    let (_, qma) = s.glyph_quads(&ma, Point::new(0.0, 0.0), &mid_a).unwrap();
    let mb = s.shape("H", &mid_b, None);
    let (_, qmb) = s.glyph_quads(&mb, Point::new(0.0, 0.0), &mid_b).unwrap();
    assert!(
        (qmb[0].dst.width / qma[0].dst.width - 1.2).abs() < 0.02,
        "同档(17~24px, d=1.0)位图应随字号线性放大 1.2 倍，实测 {}",
        qmb[0].dst.width / qma[0].dst.width
    );
    assert!(
        qb[0].dst.width / qa[0].dst.width < 3.0,
        "跨档(12px d=1.8 vs 36px d=0)比值应 < 3（小字号位图被外扩放大，修复前恒为 3.0），实测 {}",
        qb[0].dst.width / qa[0].dst.width
    );
    assert!(
        qb[0].dst.width / qa[0].dst.width > 2.5,
        "跨档比值不应偏离 3 太多（外扩只有 ±2·d 纹理），实测 {}",
        qb[0].dst.width / qa[0].dst.width
    );
    // 2026-12-09 恢复 Dec-5 AA 制度后的期望（`text_aa_band_px` 固定 0.75）：
    //   raw band = 0.75（全字号一致），w = 0.75 / (2·spread·scale)
    //   12px: tier=128 scale=0.09375 → raw w = 0.5  → 撞 0.25 上限 → w = 0.25
    //   36px: tier=128 scale=0.28125 → raw w = 0.1667 → 不上限  → w = 0.1667
    // 显示像素带宽 = w · 2·spread·scale：
    //   12px → 0.375（= 0.25 上限 × 1.5，Dec-5 着色器 `min(w, 0.25)` 折到 CPU 侧）
    //   36px → 0.75（= 固定 AA_BAND 原样透出）
    // 小字的收窄从此来自**上限**而不是缩放曲线（`45c8b07` 的曲线是观感回归源）。
    let (w_small, w_large) = (qa[0].mask.w(), qb[0].mask.w());
    let band_small = w_small * 2.0 * 8.0 * (12.0 / 128.0);
    let band_large = w_large * 2.0 * 8.0 * (36.0 / 128.0);
    assert!(
        (band_small - 0.375).abs() < 0.03,
        "12px 显示带宽应由 0.25 上限决定（~0.375），实为 {band_small}"
    );
    assert!(
        (band_large - crate::render::quad::AA_BAND).abs() < 0.03,
        "36px 不上限，带宽 = 固定 AA_BAND(0.75)，实为 {band_large}"
    );
    assert!(
        band_large > band_small,
        "上限收窄小字后 36px 带宽仍应更宽：{band_small} vs {band_large}"
    );
}

/// 大字号自动切到高档位：图集里多一份位图，但四边形尺寸仍随字号线性变化。
/// 这就是"超大字号不糊"的兜底 —— 不再把 64px 的距离场放大数倍使用。
#[test]
fn large_text_uses_a_higher_sdf_tier() {
    let Some(mut s) = system_stack() else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    let small = TextStyle {
        size: 16.0,
        ..Default::default()
    };
    let huge = TextStyle {
        size: 200.0,
        ..Default::default()
    };
    let a = s.shape("H", &small, None);
    let (_, qa) = s.glyph_quads(&a, Point::new(0.0, 0.0), &small).unwrap();
    let before = s.atlas_stats().glyphs;

    let b = s.shape("H", &huge, None);
    let (_, qb) = s.glyph_quads(&b, Point::new(0.0, 0.0), &huge).unwrap();
    assert!(
        s.atlas_stats().glyphs > before,
        "高档位至少应新增一份 SDF（16px 走补墨键，与 200px 的常规键不同）"
    );
    assert!(
        qb[0].dst.width > qa[0].dst.width * 5.0,
        "200px 文本应明显大于 16px"
    );
    // 200px 用 256 档（只缩小不放大），16px 用 64 档。
    // 200px 用 256 档（只需小倍数放大），16px 用 128 档。换算成显示像素：
    //   16px : w * 2*8 * (16/128)
    //   200px: w * 2*8 * (200/256)
    let band_16 = qa[0].mask.w() * 2.0 * 8.0 * (16.0 / 128.0);
    let band_200 = qb[0].mask.w() * 2.0 * 8.0 * (200.0 / 256.0);
    assert!(
        band_200 > band_16,
        "高档位的显示像素 AA 带应更宽（大字号笔芯厚，需要更宽的斜坡）：{band_200} vs {band_16}"
    );
}

#[test]
fn a_broken_font_is_rejected_rather_than_silently_ignored() {
    let r = AbGlyphSource::from_bytes(0, b"this is not a font");
    assert!(r.is_err(), "损坏的字体必须报错而不是产出空栈");
}

// ── 文本整形（GSUB / GPOS / BiDi / 字素簇） ──────────────────────────────

/// rustybuzz 与 ab_glyph 必须给出同一套 glyph id，否则整形结果拿去栅格化会画错字。
/// 两者共用 ttf-parser 0.25，这条测试钉住这个前提。
#[test]
fn shaper_and_rasterizer_agree_on_glyph_ids() {
    let Some(mut src) = shaping_source() else {
        return;
    };
    let style = TextStyle {
        size: 64.0,
        ..Default::default()
    };
    // 只用字体确定覆盖的拉丁字符：缺字会走替换字形，步进比较没有意义。
    for ch in ['A', 'H', 'g'] {
        let shaped = src.shape(&ch.to_string(), &style);
        let id = shaped
            .first()
            .and_then(|r| r.glyphs.first())
            .map(|g| g.glyph_id);
        assert_eq!(
            id,
            Some(src.glyph_id(ch)),
            "字符 {ch:?} 的整形/栅格化 glyph id 不一致"
        );
        // 步进也必须一致：整形用字体单位 × px/upem，ab_glyph 用同一个比例。
        let shaped_advance: f32 = shaped
            .iter()
            .flat_map(|r| &r.glyphs)
            .map(|g| g.advance)
            .sum();
        assert!(
            (shaped_advance - src.advance(id.unwrap(), style.effective_size())).abs() < 0.01,
            "字符 {ch:?} 的整形步进 {} 与 ab_glyph 步进不一致",
            shaped_advance
        );
    }
}

/// GSUB 连字：`fi` 在 Calibri 里合成为**一个**字形，cluster 覆盖两个字符。
#[test]
fn gsub_ligature_merges_glyphs_and_keeps_cluster_range() {
    let Some(mut src) = source_at(r"C:\Windows\Fonts\calibri.ttf") else {
        return;
    };
    let style = TextStyle {
        size: 64.0,
        ..Default::default()
    };
    let runs = src.shape("fi", &style);
    let glyphs: Vec<_> = runs.into_iter().flat_map(|r| r.glyphs).collect();
    assert_eq!(
        glyphs.len(),
        1,
        "fi 应合成一个连字字形，实得 {} 个",
        glyphs.len()
    );
    assert_eq!(glyphs[0].cluster, 0..2, "连字的 cluster 必须覆盖 f 和 i");
    assert!(glyphs[0].advance > 0.0);
}

/// GPOS 字距对：Segoe UI 的 "AT" 步进应小于 A 与 T 单独步进之和。
#[test]
fn gpos_kerning_changes_advance() {
    let Some(mut src) = shaping_source() else {
        return;
    };
    let style = TextStyle {
        size: 64.0,
        ..Default::default()
    };
    let advance_of = |s: &str, src: &mut AbGlyphSource| -> f32 {
        src.shape(s, &style)
            .into_iter()
            .flat_map(|r| r.glyphs)
            .map(|g| g.advance)
            .sum()
    };
    let pair = advance_of("AT", &mut src);
    let separate = advance_of("A", &mut src) + advance_of("T", &mut src);
    assert!(
        pair < separate - 1.0,
        "AT 应因 kerning 变窄：pair={pair} separate={separate}"
    );
}

/// GSUB 复杂脚本：阿拉伯语 "سلام" 的首字用起笔形、末字用收笔形，不同于孤立字形。
#[test]
fn arabic_uses_contextual_forms() {
    let Some(mut src) = shaping_source() else {
        return;
    };
    let style = TextStyle {
        size: 64.0,
        direction: TextDirection::Auto,
        ..Default::default()
    };
    let word = src.shape("سلام", &style);
    assert_eq!(word.len(), 1);
    assert!(word[0].rtl, "阿拉伯语段落应为 RTL");
    assert_eq!(word[0].script, "Arab");

    let first = word[0].glyphs.first().unwrap().glyph_id;
    let last = word[0].glyphs.last().unwrap().glyph_id;
    let isolated_seen = src.shape("س", &style)[0].glyphs[0].glyph_id;
    let isolated_alef = src.shape("ا", &style)[0].glyphs[0].glyph_id;
    assert_ne!(first, isolated_seen, "词首 س 应使用起笔形");
    assert_ne!(last, isolated_alef, "词尾 ا 应使用收笔形");
    // RTL run 的 cluster 从右往左递减。
    let clusters: Vec<usize> = word[0].glyphs.iter().map(|g| g.cluster.start).collect();
    assert!(
        clusters.windows(2).all(|w| w[0] > w[1]),
        "RTL cluster 应递减：{clusters:?}"
    );
}

/// BiDi 混合段落：`TextStack` 产出的字形 x 位置按视觉顺序递增（左→右）。
#[test]
fn bidi_reaches_placed_glyphs() {
    let Some(mut stack) = system_stack() else {
        return;
    };
    let style = TextStyle {
        size: 32.0,
        ..Default::default()
    };
    let shaped = stack.shape("aسلام", &style, None);
    let glyphs = &shaped.lines[0].glyphs;
    assert_eq!(glyphs.len(), 5);
    for pair in glyphs.windows(2) {
        assert!(
            pair[0].offset.x < pair[1].offset.x,
            "视觉顺序的 x 必须递增：{:?}",
            glyphs.iter().map(|g| g.offset.x).collect::<Vec<_>>()
        );
    }
}

/// 字素簇感知断行：带组合音标的字符不得被拆到两行。
#[test]
fn line_break_never_splits_grapheme_in_stack() {
    let mut s = TextStack::new(FixedWidth { advance: 10.0 });
    let style = TextStyle {
        size: 10.0,
        ..Default::default()
    };
    let text = "ab cd\u{0301} ef gh";
    let shaped = s.shape(text, &style, Some(28.0));
    assert!(shaped.lines.len() > 1, "限宽应产生多行");
    for line in &shaped.lines {
        if let Some(g) = line.glyphs.first() {
            let id = g.glyph_id;
            assert_ne!(id, 0x0301, "行首不能是孤立的组合音标");
        }
    }
}

/// Emoji ZWJ 序列在整形层合并为同一个 cluster；彩色光栅化尚未支持，
/// 所以这里只验整形，不断言位图。
#[test]
fn emoji_zwj_sequence_is_one_cluster() {
    let Some(mut src) = shaping_source() else {
        return;
    };
    let style = TextStyle {
        size: 64.0,
        ..Default::default()
    };
    let runs = src.shape("👩‍💻", &style);
    let glyphs: Vec<_> = runs.into_iter().flat_map(|r| r.glyphs).collect();
    assert!(!glyphs.is_empty());
    assert!(
        glyphs.iter().all(|g| g.cluster.start == 0),
        "ZWJ 序列应合并为同一个 cluster：{:?}",
        glyphs.iter().map(|g| g.cluster.clone()).collect::<Vec<_>>()
    );
    assert!(glyphs.iter().all(|g| !g.color_glyph));
}

/// 图集写入必须保留 MSDF 的 4 字节像素，不能按旧的单通道格式截断。
#[test]
fn atlas_preserves_msdf_channels() {
    let Some(mut stack) = system_stack() else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    let style = TextStyle {
        size: 32.0,
        ..Default::default()
    };
    let shaped = stack.shape("Hg", &style, None);
    let (_, quads) = stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .unwrap();
    let pixels = stack.atlas().pixels();
    let side = crate::text::atlas::ATLAS_SIZE as usize;
    let mut different = 0usize;
    for q in &quads {
        let x0 = (q.uv.x * side as f32) as usize;
        let y0 = (q.uv.y * side as f32) as usize;
        let x1 = ((q.uv.x + q.uv.width) * side as f32) as usize;
        let y1 = ((q.uv.y + q.uv.height) * side as f32) as usize;
        for y in y0..y1.min(side) {
            for x in x0..x1.min(side) {
                let i = (y * side + x) * 4;
                if pixels[i] != pixels[i + 1] || pixels[i + 1] != pixels[i + 2] {
                    different += 1;
                }
            }
        }
    }
    assert!(
        different > 0,
        "图集里没有任何三通道差异 —— MSDF 缓冲被按单通道截断了"
    );
}

/// LCD 模式选择：RGB / BGR 编码成不同 mode，普通 MSDF 不受影响。
#[test]
fn lcd_order_selects_distinct_shader_modes() {
    let Some(mut stack) = system_stack() else {
        eprintln!("跳过：找不到系统字体");
        return;
    };
    let style = TextStyle {
        size: 32.0,
        ..Default::default()
    };
    let shaped = stack.shape("H", &style, None);

    let (_, plain) = stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .unwrap();
    assert_eq!(plain[0].mask.mode_code(), 2.0, "默认应为 MSDF");

    let rgb = TextStyle {
        lcd: Some(crate::paint::LcdOrder::Rgb),
        ..style.clone()
    };
    let (_, quads) = stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &rgb)
        .unwrap();
    assert_eq!(quads[0].mask.mode_code(), 3.0, "RGB 应为 mode 3");

    let bgr = TextStyle {
        lcd: Some(crate::paint::LcdOrder::Bgr),
        ..style
    };
    let (_, quads) = stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &bgr)
        .unwrap();
    assert_eq!(quads[0].mask.mode_code(), 4.0, "BGR 应为 mode 4");
}

/// 合成粗体只按**请求字重**决定要不要外扩：`400` 不外扩（拉丁与 CJK 一视同仁），
/// `> 400` 按 `0.02 × 图集档位` 基准像素外扩（每侧 0.02em，与字号/字族无关）。
///
/// 真机标定：Chrome 渲染同一段 hero（48px / weight 600 拉丁）笔芯 6px，Segoe UI
/// Regular 4px —— 每侧 +1px ≈ 0.02em；旧代码只对 CJK 外扩，拉丁粗体完全没有
/// 合成（hero 笔芯只有 4px，比 Chrome 细一倍）。本测试用位图着墨量锁住契约：
/// 400 与从不加粗逐字节相同，600 必须更粗（拉丁、CJK 都要）。
/// 钉死 2026-12-10 的裁剪缺陷修复：**位图 bounds 必须随几何外扩一起放大**。
///
/// 旧行为：`rasterize` 用未外扩轮廓的 `px_bounds` 定 w/h，却把 `offset_contours`
/// 之后的轮廓栅格化进同一缓冲区 —— 外扩被整份裁掉。实测症状（hero 'e'，
/// 128 档）：d=2.56 与 d=0 两档 core 尺寸**完全相同**（56×68），且图集
/// padding 区（轮廓外 8 纹理）的距离场退化成**平坦 0.00**，而 d=0 是正确
/// 梯度 0.00→0.36（edge segments 与 coverage 不一致的典型后果）。
///
/// 修复后：core 随外扩变大，padding 恢复由外到内上升的距离梯度。
#[test]
fn dilated_bitmap_bounds_follow_the_dilation() {
    use crate::text::GlyphSource as _;

    let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") else {
        eprintln!("系统没有 segoeui.ttf，跳过");
        return;
    };
    let Ok(mut plain) = AbGlyphSource::from_bytes(0, &bytes) else {
        return;
    };
    let Ok(mut bold) = AbGlyphSource::from_bytes(0, &bytes) else {
        return;
    };
    let gid = plain.glyph_id('H');
    let base = crate::text::SDF_BASE_PX;
    let pad = crate::text::SDF_PADDING as usize;
    let dilate = 2.56f32;

    let a = plain.rasterize(gid, base).expect("plain 位图");
    bold.set_synthetic_bold_px(dilate);
    let b = bold.rasterize(gid, base).expect("外扩位图");

    // 1. core 尺寸必须随外扩变大（每侧 +dilate 纹理 ⇒ 宽高各 +2·dilate，
    //    截断误差 1 纹理）。修复前两档完全相同。
    assert!(
        b.width as i32 - a.width as i32 >= (2.0 * dilate) as i32 - 1,
        "外扩后 core 应变大：{}x{} vs {}x{}",
        b.width,
        b.height,
        a.width,
        a.height
    );
    assert!(
        b.height as i32 - a.height as i32 >= (2.0 * dilate) as i32 - 1,
        "外扩后 core 应变大：{}x{} vs {}x{}",
        b.width,
        b.height,
        a.width,
        a.height
    );

    // 2. 总墨量必须增加（外扩确实在加粗，不只是放大画布）
    let ink = |r: &AtlasRaster| r.sdf.iter().filter(|v| **v > 127).count();
    assert!(
        ink(&b) > ink(&a),
        "外扩后墨量应增加：{} vs {}",
        ink(&b),
        ink(&a)
    );

    // 3. padding 区必须有距离梯度（由外到内上升），不能是平坦 0。
    //    取 core 中线列，读顶 padding 的 median（取 R 通道足够判断梯度）。
    let aw = a.width as usize;
    let bw = b.width as usize;
    let mx = pad + a.width as usize / 2;
    let top: Vec<u8> = (0..pad).map(|y| b.sdf[y * bw * 4 + mx * 4]).collect();
    assert!(
        top[pad - 1] > top[0] + 20,
        "顶 padding 应由外到内上升（距离递减），实测 {top:?}（中线 x={mx}, core 宽 {aw}）"
    );

    // 4. 落点不变：外扩后 origin 左上移，offset 必须补偿（ GlyphQuad::dst.y
    //    = baseline + offset.y，origin 上移会让 dst.y 变小，字形位置上跳）。
    let plain_off = plain.rasterize(gid, base).expect("plain 位图").offset;
    let bold_off = b.offset;
    let lift = (plain_off.y - bold_off.y).round();
    assert!(
        (lift - dilate).abs() < 1.5,
        "offset.y 应比未外扩小 ~{dilate}（origin 上移的补偿），实测 lift={lift}"
    );
}

#[test]
fn synthetic_bold_is_weight_gated_and_applies_to_all_scripts() {
    use crate::text::GlyphSource as _;

    let ink = |r: &AtlasRaster| r.sdf.iter().filter(|v| **v > 127).count();

    for path in [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
    ] {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let Ok(mut untouched) = AbGlyphSource::from_bytes(0, &bytes) else {
            continue;
        };
        let Ok(mut regular) = AbGlyphSource::from_bytes(0, &bytes) else {
            continue;
        };
        let Ok(mut semibold) = AbGlyphSource::from_bytes(0, &bytes) else {
            continue;
        };

        // 拉丁字形同样走合成粗体（旧实现只认 CJK，hero 的 600 因此完全没加粗）。
        let latin = untouched.glyph_id('H');
        let cjk = untouched.glyph_id('\u{8bbe}');
        assert_ne!(latin, 0, "{path} 应能栅格化拉丁字形");
        assert_ne!(cjk, 0, "{path} 应能栅格化 CJK 字形");
        let base = crate::text::SDF_BASE_PX;

        regular.set_synthetic_bold(14.0, 400);
        semibold.set_synthetic_bold(14.0, 600);

        let latin_plain = untouched.rasterize(latin, base).expect("拉丁原稿");
        let latin_bold = semibold.rasterize(latin, base).expect("拉丁加粗");
        let cjk_plain = untouched.rasterize(cjk, base).expect("CJK 原稿");
        let cjk_reg = regular.rasterize(cjk, base).expect("CJK 400");
        let cjk_bold = semibold.rasterize(cjk, base).expect("CJK 600");

        // weight=400 也走合成粗体：小字号（≤24px）regular 的 1px 笔画撑不过 AA 斜坡，
        // 真机实测 13px CJK Regular 只有 17% 实心像素。DirectWrite / Skia 的 stem
        // darkening 同样不分字重。见 `AbGlyphSource::set_synthetic_bold`。
        assert_ne!(
            cjk_plain.sdf, cjk_reg.sdf,
            "weight=400 在小字号上也应触发合成粗体（stem darkening）"
        );
        assert!(
            ink(&latin_bold) > ink(&latin_plain),
            "拉丁 weight=600 也必须合成粗体：{} vs {}",
            ink(&latin_bold),
            ink(&latin_plain)
        );
        assert!(
            ink(&cjk_bold) > ink(&cjk_plain),
            "CJK weight=600 必须更粗：{} vs {}",
            ink(&cjk_bold),
            ink(&cjk_plain)
        );
        return;
    }
    eprintln!("系统没有可用的 CJK 字体，跳过本测试");
}
