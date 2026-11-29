//! G09 `text-stroke` 与 #2.2 LCD 48px 上限的 quad 级回归。

use super::stack::{effective_lcd, FixedWidth};
use super::{Color, LcdOrder, TextEngine, TextRender, TextStack, TextStyle};
use super::{Point, TextStrokePaint};
use crate::paint::GlyphMask;

fn quads(text: &str, style: &TextStyle) -> Vec<crate::paint::GlyphQuad> {
    let mut stack = TextStack::new(FixedWidth { advance: 10.0 });
    let shaped = stack.shape(text, style, None);
    stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), style)
        .map(|(_, q)| q)
        .unwrap_or_default()
}

#[test]
fn stroke_emits_one_ring_quad_before_each_body_quad() {
    let plain = TextStyle::default();
    let mut styled = plain.clone();
    styled.text_stroke = Some(TextStrokePaint {
        width: 2.0,
        color: Color::rgba(1.0, 0.0, 0.0, 1.0),
    });
    assert_eq!(quads("A", &plain).len(), 1);
    let qs = quads("A", &styled);
    assert_eq!(qs.len(), 2, "描边 + 正文各一个 quad");
    assert_eq!(qs[0].color, Some(styled.text_stroke.unwrap().color));
    assert_eq!(qs[1].color, None, "正文仍使用命令色");
    assert!(
        matches!(qs[0].mask, GlyphMask::Msdf { .. }),
        "环复用 mode 2，不新增 shader 分支"
    );
    assert!(qs[0].dst.width > qs[1].dst.width, "描边 quad 应比正文外扩");
}

#[test]
fn zero_width_stroke_emits_no_extra_quad() {
    let style = TextStyle {
        text_stroke: Some(TextStrokePaint {
            width: 0.0,
            color: Color::rgba(0.0, 0.0, 0.0, 1.0),
        }),
        ..Default::default()
    };
    assert_eq!(quads("A", &style).len(), 1);
}

#[test]
fn lcd_cap_boundary_is_48_px() {
    assert_eq!(
        effective_lcd(48.0, Some(LcdOrder::Rgb)),
        Some(LcdOrder::Rgb)
    );
    assert_eq!(effective_lcd(48.01, Some(LcdOrder::Rgb)), None);
    assert_eq!(effective_lcd(49.0, Some(LcdOrder::Bgr)), None);
    assert_eq!(effective_lcd(16.0, None), None);
}

#[test]
fn large_text_forces_grayscale_even_when_lcd_is_requested() {
    let style = TextStyle {
        size: 49.0,
        lcd: Some(LcdOrder::Bgr),
        ..Default::default()
    };
    let qs = quads("A", &style);
    assert_eq!(qs.len(), 1);
    assert!(
        matches!(qs[0].mask, GlyphMask::Msdf { .. }),
        "49px 必须退化为灰度 MSDF：{:?}",
        qs[0].mask
    );
}
