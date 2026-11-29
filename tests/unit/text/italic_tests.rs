//! G03 `font-style`：face 选择优先，无 face 时合成剪切。

use super::fontset::{FontMeta, FontSet};
use super::stack::FixedWidth;
use super::synthetic_bold::{shear_contours, shear_sdf};
use super::{FontStyle, GlyphSource, TextEngine, TextStack, TextStyle};

#[test]
fn outline_shear_moves_top_right_by_the_shear_factor() {
    let contours = vec![vec![(0.0, -10.0), (10.0, 10.0)]];
    let out = shear_contours(&contours, 0.2);
    assert_eq!(out[0][0], (2.0, -10.0), "上半部 (y<0) 应右移");
    assert_eq!(out[0][1], (8.0, 10.0), "下半部 (y>0) 应左移");
    assert_eq!(shear_contours(&contours, 0.0), contours, "0 剪切是恒等变换");
}

#[test]
fn raster_shear_changes_sdf_but_zero_shear_does_not() {
    // AtlasRaster 的 sdf 缓冲按契约带 SDF_PADDING 留白；且单行位图的水平剪切
    // 恒等（中心行 shift=0），必须有多行笔画才能看出上半右移 / 下半左移。
    let pad = super::SDF_PADDING as usize;
    let (iw, ih) = (5usize, 7usize);
    let (pw, ph) = (iw + 2 * pad, ih + 2 * pad);
    // AtlasRaster::sdf 是 4 字节/像素（RGB MSDF + alpha SDF）。
    let mut sdf = vec![0u8; pw * ph * 4];
    for y in 0..ih {
        let px = (y + pad) * pw + pad + iw / 2;
        for c in 0..4 {
            sdf[px * 4 + c] = 255;
        }
    }
    let r = super::AtlasRaster {
        offset: super::Point::new(0.0, 0.0),
        width: iw as u32,
        height: ih as u32,
        sdf,
        spread: super::SDF_SPREAD,
        base_px: 64.0,
        is_bitmap: false,
    };
    let original = r.clone();
    assert_eq!(shear_sdf(r.clone(), 0.0).sdf, original.sdf);
    let sheared = shear_sdf(r, -0.2);
    assert!(sheared.sdf != original.sdf, "非 0 剪切必须真的改变像素");
    // 横移超过原留白时必须扩宽，否则边缘 clamp 会把字形抹成横线。
    let extra = (0.2_f32 * ph as f32 * 0.5).ceil() as u32;
    assert_eq!(sheared.width, iw as u32 + 2 * extra, "位图应扩出两侧横移量");
    assert_eq!(
        sheared.offset.x,
        -(extra as f32),
        "offset 应反向补偿，墨迹落点不变"
    );
    assert_eq!(sheared.sdf.len(), (pw + 2 * extra as usize) * ph * 4);
}

#[test]
fn fixed_width_source_has_no_italic_face() {
    let src = FixedWidth { advance: 10.0 };
    assert!(!src.has_italic_face(), "替身没有 face 元数据 ⇒ 走合成剪切");
}

#[test]
fn font_set_reports_italic_face_from_metadata() {
    let bytes = match std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        Ok(b) => b,
        Err(_) => return,
    };
    let mut set = FontSet::new();
    set.add(1, &bytes, FontMeta::new("Regular", 400)).unwrap();
    assert!(!set.has_italic_face());
    set.add(2, &bytes, FontMeta::new("Italic", 400).italic())
        .unwrap();
    assert!(set.has_italic_face());
}

#[test]
fn italic_style_selects_the_italic_slot() {
    let bytes = match std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        Ok(b) => b,
        Err(_) => return,
    };
    let mut set = FontSet::new();
    set.add(10, &bytes, FontMeta::new("Segoe UI", 400)).unwrap();
    set.add(11, &bytes, FontMeta::new("Segoe UI Italic", 400).italic())
        .unwrap();
    let plain = TextStyle::default();
    let mut italic = plain.clone();
    italic.font_style = FontStyle::Italic;
    assert_eq!(set.glyph_in('A', &plain).0, 10);
    assert_eq!(
        set.glyph_in('A', &italic).0,
        11,
        "italic 必须真的换到斜体 face，而不是只做合成剪切"
    );
}

#[test]
fn synthetic_italic_changes_the_atlas_entry() {
    // 没有 italic face 时 key 带 ITALIC_FLAG：必须在**同一张**图集里与正体分开
    // 缓存。两个独立 TextStack 各有各的图集，首个字形都落在 (0,0)，uv 相同，
    // 测不到这条不变量 —— 所以这里共用一个栈。
    let mut stack = TextStack::new(FixedWidth { advance: 10.0 });
    let plain = TextStyle::default();
    let mut styled = plain.clone();
    styled.font_style = FontStyle::Italic;
    let a = stack.shape("A", &plain, None);
    let b = stack.shape("A", &styled, None);
    use super::TextRender;
    let (_, qa) = stack
        .glyph_quads(&a, super::Point::new(0.0, 0.0), &plain)
        .unwrap();
    let (_, qb) = stack
        .glyph_quads(&b, super::Point::new(0.0, 0.0), &styled)
        .unwrap();
    assert_eq!(qa.len(), 1);
    assert_eq!(qb.len(), 1);
    assert_ne!(qa[0].uv, qb[0].uv, "斜体必须命中不同的图集条目");
}
