//! G13 `font-optical-sizing` / `font-size-adjust`：测量与绘制必须共用同一字号。

use super::stack::effective_variations;
use super::{
    AtlasRaster, FontMetrics, GlyphSource, OpticalSizing, Point, TextEngine, TextRender, TextStack,
    TextStyle, SDF_SPREAD,
};

#[derive(Default)]
struct MetricsSource {
    advance: f32,
    x_height: f32,
}

impl GlyphSource for MetricsSource {
    fn font_id(&self) -> u32 {
        0
    }
    fn glyph_id(&mut self, ch: char) -> u32 {
        ch as u32
    }
    fn advance(&mut self, _: u32, _: f32) -> f32 {
        self.advance
    }
    fn rasterize(&mut self, _: u32, _: u32) -> Option<AtlasRaster> {
        Some(AtlasRaster {
            offset: Point::new(0.0, 0.0),
            width: 32,
            height: 32,
            sdf: vec![128u8; 32 * 32],
            spread: SDF_SPREAD,
            base_px: 64.0,
            is_bitmap: false,
        })
    }
    fn metrics(&self, px_size: f32) -> Option<FontMetrics> {
        Some(FontMetrics {
            x_height: self.x_height * px_size / 16.0,
            ..Default::default()
        })
    }
}

#[test]
fn opsz_axis_uses_display_size_unless_explicit() {
    let mut style = TextStyle {
        size: 18.0,
        ..Default::default()
    };
    let auto = effective_variations(&style, 18.0);
    assert!(auto.contains(&(*b"opsz", 18.0)));

    style.optical_sizing = OpticalSizing::Off;
    assert!(effective_variations(&style, 18.0).is_empty());

    style.optical_sizing = OpticalSizing::On;
    style.variations.push((*b"opsz", 12.0));
    let explicit = effective_variations(&style, 18.0);
    assert!(explicit.contains(&(*b"opsz", 12.0)));
    assert_eq!(explicit.iter().filter(|(t, _)| t == b"opsz").count(), 1);
}

#[test]
fn size_adjust_scales_px_size_by_the_x_height_ratio() {
    // x-height 4px @16 ⇒ ratio 0.25；adjust 0.5 ⇒ 16·0.5·16/4 = 32px。
    let style = TextStyle {
        size: 16.0,
        font_size_adjust: Some(0.5),
        ..Default::default()
    };
    let mut stack = TextStack::new(MetricsSource {
        advance: 8.0,
        x_height: 4.0,
    });
    let shaped = stack.shape("abc", &style, None);
    assert!(
        (shaped.px_size - 32.0).abs() < 1e-3,
        "期望 32px，实得 {}",
        shaped.px_size
    );
}

#[test]
fn painting_uses_the_adjusted_size_from_shaped_text() {
    let plain = TextStyle {
        size: 16.0,
        ..Default::default()
    };
    let mut adjusted = plain.clone();
    adjusted.font_size_adjust = Some(0.5);
    let mut stack = TextStack::new(MetricsSource {
        advance: 8.0,
        x_height: 4.0,
    });
    let a = stack.shape("A", &plain, None);
    let b = stack.shape("A", &adjusted, None);
    let (_, qa) = stack.glyph_quads(&a, Point::new(0.0, 0.0), &plain).unwrap();
    let (_, qb) = stack
        .glyph_quads(&b, Point::new(0.0, 0.0), &adjusted)
        .unwrap();
    assert!(
        (qb[0].dst.width / qa[0].dst.width - 2.0).abs() < 1e-3,
        "字号翻倍时 quad 宽度也必须翻倍（测量与绘制一致）"
    );
}
