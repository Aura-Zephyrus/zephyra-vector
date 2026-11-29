//! G06 `text-transform`：大小写变换必须在 BiDi / 断行之前作用于原文。

use std::borrow::Cow;

use super::stack::{transform_text, FixedWidth};
use super::{TextEngine, TextStack, TextStyle, TextTransform};

#[test]
fn none_borrows_without_allocating() {
    assert!(matches!(
        transform_text("hello", TextTransform::None),
        Cow::Borrowed("hello")
    ));
}

#[test]
fn uppercase_and_lowercase_are_grapheme_safe() {
    // 组合记号不被拆开；CJK 无大小写，必须原样保留。
    assert_eq!(
        transform_text("héllo 世界", TextTransform::Uppercase),
        "HÉLLO 世界"
    );
    assert_eq!(
        transform_text("HÉLLO 世界", TextTransform::Lowercase),
        "héllo 世界"
    );
    // ß 会展开为两个字符 —— 证明实现是重建字符串而不是等长替换。
    assert_eq!(
        transform_text("straße", TextTransform::Uppercase),
        "STRASSE"
    );
}

#[test]
fn capitalize_only_touches_word_initial_letters() {
    assert_eq!(
        transform_text("hello world 中文 test", TextTransform::Capitalize),
        "Hello World 中文 Test"
    );
}

#[test]
fn transform_changes_shaped_glyphs_not_only_the_quad_color() {
    // FixedWidth 的 glyph_id 就是 char 的码点：变换是否真的发生在整形之前，
    // 看字形 id 就够了（只看 quad 颜色会被隐藏的"正文原样"骗过去）。
    let mut stack = TextStack::new(FixedWidth { advance: 10.0 });
    let plain = TextStyle::default();
    let mut upper = plain.clone();
    upper.text_transform = TextTransform::Uppercase;

    let a = stack.shape("abc", &plain, None);
    let b = stack.shape("abc", &upper, None);
    let ids = |s: &super::ShapedText| {
        s.lines[0]
            .glyphs
            .iter()
            .map(|g| g.glyph_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&a), vec![b'a' as u32, b'b' as u32, b'c' as u32]);
    assert_eq!(ids(&b), vec![b'A' as u32, b'B' as u32, b'C' as u32]);
}

#[test]
fn cjk_transform_is_a_no_op() {
    let mut stack = TextStack::new(FixedWidth { advance: 10.0 });
    let style = TextStyle {
        text_transform: TextTransform::Uppercase,
        ..Default::default()
    };
    let shaped = stack.shape("中文", &style, None);
    assert_eq!(
        shaped.lines[0].glyphs[0].glyph_id, '中' as u32,
        "CJK 字符不应被大小写变换改写"
    );
}
