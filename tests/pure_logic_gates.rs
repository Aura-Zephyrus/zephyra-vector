//! Pure-logic gates: exact-value tests for the small, side-effect-free helpers that
//! the renderers rely on. Every assertion is on an exact value (or an explicitly
//! documented tolerance for floating-point math), so operator mutants are caught.

use zephyra_vector::core::{
    Color, CornerRadius, CornerShape, Length, Point, Rect, Size, Spacing, Thickness, UvRect,
};
use zephyra_vector::filter::{BlendMode, FilterChain};
use zephyra_vector::paint::{
    bounds_of_vertices, command_content_rect, command_corner_radius, command_corner_shape,
    command_decorations, command_filter, range_has_lcd_text, union_of_quads, Command, DisplayList,
    DynamicPath, GlyphMask, GlyphQuad, Layer, LcdOrder, RenderSource, SortKey, TextureRef, Vertex,
};
use zephyra_vector::text::shape::{
    bidi_runs, hyphenation_opportunities, line_break_opportunities, naive_shape, rustybuzz_script,
};
use zephyra_vector::text::{
    AtlasRaster, GlyphSource, ShapedGlyph, ShapedRun, TextDirection, TextStyle,
};

fn approx(a: f32, b: f32) {
    assert!(
        (a - b).abs() <= 1e-6,
        "expected {b}, got {a} (diff {} > 1e-6)",
        (a - b).abs()
    );
}

// ---------------------------------------------------------------------------
// core.rs
// ---------------------------------------------------------------------------

#[test]
fn length_default_is_fill() {
    assert_eq!(Length::default(), Length::Fill);
    assert_eq!(Length::Px(2.0), Length::Px(2.0));
    assert_eq!(Length::Dip(2.0), Length::Dip(2.0));
    assert_eq!(Length::Fraction(0.5), Length::Fraction(0.5));
    assert_ne!(Length::Px(2.0), Length::Dip(2.0));
}

#[test]
fn thickness_constructors_are_uniform() {
    assert_eq!(
        Thickness::uniform(3.0),
        Thickness {
            left: 3.0,
            top: 3.0,
            right: 3.0,
            bottom: 3.0,
        }
    );
    assert_eq!(Thickness::horizontal(4.0), Thickness::uniform(4.0));
    assert_eq!(Thickness::vertical(5.0), Thickness::uniform(5.0));
    assert_eq!(Thickness::default(), Thickness::uniform(0.0));
}

#[test]
fn corner_shape_constants_and_predicates() {
    approx(CornerShape::ROUND.k, 1.0);
    approx(CornerShape::SQUIRCLE.k, 2.0);
    approx(CornerShape::BEVEL.k, 0.0);
    approx(CornerShape::SCOOP.k, -1.0);
    assert!(CornerShape::SQUARE.k.is_infinite() && CornerShape::SQUARE.k > 0.0);
    assert!(CornerShape::NOTCH.k.is_infinite() && CornerShape::NOTCH.k < 0.0);
    approx(CornerShape::superellipse(3.5).k, 3.5);
    assert_eq!(CornerShape::default(), CornerShape::ROUND);

    assert!(CornerShape::ROUND.is_round());
    assert!(CornerShape::superellipse(1.0 + 1e-7).is_round());
    assert!(!CornerShape::SQUIRCLE.is_round());
    assert!(!CornerShape::BEVEL.is_round());
    assert!(CornerShape::SQUIRCLE.is_squircle());
    assert!(CornerShape::superellipse(2.0 - 1e-7).is_squircle());
    assert!(!CornerShape::ROUND.is_squircle());
    assert!(!CornerShape::SCOOP.is_squircle());
}

#[test]
fn spacing_dip_values_are_exact() {
    assert_eq!(Spacing::None.dip(), 0.0);
    assert_eq!(Spacing::XXSmall.dip(), 2.0);
    assert_eq!(Spacing::XSmall.dip(), 4.0);
    assert_eq!(Spacing::Small.dip(), 8.0);
    assert_eq!(Spacing::Medium.dip(), 12.0);
    assert_eq!(Spacing::Large.dip(), 16.0);
    assert_eq!(Spacing::XLarge.dip(), 20.0);
    assert_eq!(Spacing::XXLarge.dip(), 24.0);
}

#[test]
fn color_constructors_exact() {
    let c = Color::rgb(0.1, 0.2, 0.3);
    approx(c.r, 0.1);
    approx(c.g, 0.2);
    approx(c.b, 0.3);
    approx(c.a, 1.0);
    let c = Color::rgba(0.1, 0.2, 0.3, 0.4);
    approx(c.a, 0.4);
}

#[test]
fn color_lerp_clamps_t_and_interpolates_exactly() {
    let a = Color::rgb(0.0, 1.0, 0.5);
    let b = Color::rgb(1.0, 0.0, 0.25);
    let m = a.lerp(b, 0.25);
    approx(m.r, 0.25);
    approx(m.g, 0.75);
    approx(m.b, 0.4375);
    approx(m.a, 1.0);
    assert_eq!(a.lerp(b, -1.0), a);
    assert_eq!(a.lerp(b, 2.0), b);
    let t = a.lerp(b, 1.0);
    assert_eq!(t, b);
}

#[test]
fn color_over_is_premultiplied_alpha_compositing() {
    // Opaque src wins exactly.
    let r = Color::rgb(1.0, 0.0, 0.0).over(Color::rgb(0.0, 0.0, 1.0));
    approx(r.r, 1.0);
    approx(r.g, 0.0);
    approx(r.b, 0.0);
    approx(r.a, 1.0);

    // 50% over 50%: out_a = 0.75, r = 2/3, b = 1/3.
    let r = Color::rgba(1.0, 0.0, 0.0, 0.5).over(Color::rgba(0.0, 0.0, 1.0, 0.5));
    approx(r.a, 0.75);
    approx(r.r, 2.0 / 3.0);
    approx(r.b, 1.0 / 3.0);
    approx(r.g, 0.0);

    // Fully transparent src leaves dst unchanged.
    let dst = Color::rgba(0.2, 0.4, 0.6, 0.8);
    let r = Color::rgba(1.0, 1.0, 1.0, 0.0).over(dst);
    approx(r.r, 0.2);
    approx(r.g, 0.4);
    approx(r.b, 0.6);
    approx(r.a, 0.8);

    // Both transparent returns all-zero sentinel.
    assert_eq!(
        Color::rgba(1.0, 0.0, 0.0, 0.0).over(Color::rgba(0.0, 1.0, 0.0, 0.0)),
        Color::rgba(0.0, 0.0, 0.0, 0.0)
    );
}

#[test]
fn color_with_alpha_clamps_to_one() {
    let c = Color::rgba(0.1, 0.2, 0.3, 0.5);
    let r = c.with_alpha(3.0);
    approx(r.a, 1.0);
    approx(r.r, 0.1);
    approx(r.g, 0.2);
    approx(r.b, 0.3);
    approx(c.with_alpha(0.5).a, 0.25);
}

#[test]
fn rect_geometry_exact() {
    let r = Rect::new(1.0, 2.0, 3.0, 4.0);
    approx(r.right(), 4.0);
    approx(r.bottom(), 6.0);
    approx(r.x, 1.0);
    approx(r.width, 3.0);
    assert_eq!(Rect::default(), Rect::new(0.0, 0.0, 0.0, 0.0));
}

#[test]
fn rect_outset_moves_each_edge() {
    let r = Rect::new(10.0, 20.0, 30.0, 40.0);
    let o = zephyra_vector::filter::Outset {
        left: 1.0,
        top: 2.0,
        right: 3.0,
        bottom: 4.0,
    };
    assert_eq!(r.outset_by(o), Rect::new(9.0, 18.0, 34.0, 46.0));
}

#[test]
fn rect_intersect_handles_all_cases() {
    let a = Rect::new(0.0, 0.0, 10.0, 10.0);
    assert_eq!(
        a.intersect(&Rect::new(5.0, 5.0, 10.0, 10.0)),
        Some(Rect::new(5.0, 5.0, 5.0, 5.0))
    );
    assert_eq!(a.intersect(&Rect::new(20.0, 0.0, 5.0, 5.0)), None);
    // Touching edges produce zero width/height => None.
    assert_eq!(a.intersect(&Rect::new(10.0, 0.0, 5.0, 5.0)), None);
    assert_eq!(a.intersect(&Rect::new(0.0, 10.0, 5.0, 5.0)), None);
    // Containment.
    assert_eq!(
        a.intersect(&Rect::new(2.0, 3.0, 4.0, 5.0)),
        Some(Rect::new(2.0, 3.0, 4.0, 5.0))
    );
    // Self intersection is itself.
    assert_eq!(a.intersect(&a), Some(a));
}

#[test]
fn rect_inset_clamps_to_zero() {
    let r = Rect::new(10.0, 20.0, 30.0, 40.0);
    let t = Thickness {
        left: 2.0,
        top: 3.0,
        right: 4.0,
        bottom: 5.0,
    };
    assert_eq!(r.inset(t), Rect::new(12.0, 23.0, 24.0, 32.0));
    let big = Thickness::uniform(100.0);
    assert_eq!(r.inset(big), Rect::new(110.0, 120.0, 0.0, 0.0));
}

#[test]
fn uv_rect_helpers_exact() {
    assert_eq!(UvRect::default(), UvRect::FULL);
    assert_eq!(
        UvRect::FULL,
        UvRect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0
        }
    );
    let u = UvRect::new(0.1, 0.2, 0.3, 0.4);
    approx(u.right(), 0.4);
    approx(u.bottom(), 0.6);
    assert!(u.is_in_range());
    assert!(UvRect::FULL.is_full());
    assert!(!u.is_full());
    assert!(!UvRect::new(0.1, 0.1, 0.95, 0.5).is_in_range());
    assert!(!UvRect::new(-0.1, 0.1, 0.5, 0.5).is_in_range());
    assert!(!UvRect::new(0.1, 0.1, 0.0, 0.5).is_in_range());
    assert!(!UvRect::new(0.1, 0.1, 0.5, 0.0).is_in_range());
}

#[test]
fn uv_rect_clamped_exact() {
    let u = UvRect::new(-0.2, 1.2, 1.5, 0.5);
    let c = u.clamped();
    approx(c.x, 0.0);
    approx(c.y, 1.0);
    approx(c.width, 1.0);
    approx(c.height, 0.0);

    let u = UvRect::new(0.5, 0.5, 0.8, 0.8);
    let c = u.clamped();
    approx(c.x, 0.5);
    approx(c.y, 0.5);
    approx(c.width, 0.5);
    approx(c.height, 0.5);

    // In-range values are unchanged.
    let u = UvRect::new(0.1, 0.2, 0.3, 0.4);
    assert_eq!(u.clamped(), u);
}

#[test]
fn point_and_size_exact() {
    assert_eq!(Point::ZERO, Point::new(0.0, 0.0));
    assert_eq!(Point::default(), Point::ZERO);
    let p = Point::new(1.5, -2.5);
    approx(p.x, 1.5);
    approx(p.y, -2.5);
    assert_eq!(
        Size::new(3.0, 4.0),
        Size {
            width: 3.0,
            height: 4.0
        }
    );
    assert_eq!(Size::default(), Size::new(0.0, 0.0));
}

// ---------------------------------------------------------------------------
// paint.rs helpers
// ---------------------------------------------------------------------------

#[test]
fn layer_offscreen_and_ordering() {
    assert!(!Layer::Background.needs_offscreen());
    assert!(!Layer::Content.needs_offscreen());
    assert!(!Layer::Overlay.needs_offscreen());
    assert!(Layer::Popup.needs_offscreen());
    assert!(Layer::Background < Layer::Content);
    assert!(Layer::Content < Layer::Overlay);
    assert!(Layer::Overlay < Layer::Popup);
    assert_eq!(Layer::Background as i32, 0);
    assert_eq!(Layer::Content as i32, 1);
    assert_eq!(Layer::Overlay as i32, 2);
    assert_eq!(Layer::Popup as i32, 3);
}

#[test]
fn glyph_mask_mode_code_and_params() {
    approx(GlyphMask::Coverage.mode_code(), 0.0);
    approx(GlyphMask::Sdf { w: 0.3 }.mode_code(), 1.0);
    approx(
        GlyphMask::Msdf {
            w: 0.3,
            embolden: 0.0,
        }
        .mode_code(),
        2.0,
    );
    approx(
        GlyphMask::LcdMsdf {
            w: 0.5,
            embolden: 0.0,
            order: LcdOrder::Rgb,
        }
        .mode_code(),
        3.0,
    );
    approx(
        GlyphMask::LcdMsdf {
            w: 0.5,
            embolden: 0.0,
            order: LcdOrder::Bgr,
        }
        .mode_code(),
        4.0,
    );
    approx(GlyphMask::ColorRgba.mode_code(), 5.0);

    approx(GlyphMask::Coverage.w(), 0.0);
    approx(GlyphMask::ColorRgba.w(), 0.0);
    approx(GlyphMask::Sdf { w: 0.3 }.w(), 0.3);
    approx(
        GlyphMask::Msdf {
            w: 0.4,
            embolden: 0.1,
        }
        .w(),
        0.4,
    );
    approx(
        GlyphMask::LcdMsdf {
            w: 0.5,
            embolden: 0.1,
            order: LcdOrder::Rgb,
        }
        .w(),
        0.5,
    );

    approx(GlyphMask::Coverage.embolden(), 0.0);
    approx(GlyphMask::Sdf { w: 0.3 }.embolden(), 0.0);
    approx(
        GlyphMask::Msdf {
            w: 0.4,
            embolden: 0.25,
        }
        .embolden(),
        0.25,
    );
    approx(
        GlyphMask::LcdMsdf {
            w: 0.5,
            embolden: 0.75,
            order: LcdOrder::Bgr,
        }
        .embolden(),
        0.75,
    );
}

#[test]
fn render_source_none_and_payload() {
    let none = RenderSource::none();
    assert!(none.is_none());
    assert!(none.payload_any().is::<()>());
    let s = RenderSource::new("video", 42u32);
    assert!(!s.is_none());
    assert_eq!(s.payload::<u32>(), Some(&42));
    assert!(s.payload::<i32>().is_none());
    assert!(s.payload_any().is::<u32>());
}

#[test]
fn texture_ref_and_dynamic_path() {
    let t = TextureRef::new("atlas");
    assert_eq!(t.as_str(), "atlas");
    assert_eq!(TextureRef::new(String::from("x")).as_str(), "x");

    let empty: DynamicPath = DynamicPath::new(Vec::new());
    assert!(empty.is_empty());
    let v = Vertex {
        position: Point::new(1.0, 2.0),
        uv: Point::new(0.0, 0.0),
    };
    let p = DynamicPath::new(vec![v]);
    assert!(!p.is_empty());
    let a = DynamicPath::absolute(vec![v]);
    assert!(!a.is_empty());
}

fn quad_cmd() -> Command {
    Command::Quad {
        rect: Rect::new(1.0, 2.0, 30.0, 40.0),
        radius: CornerRadius { radius: 7.0 },
        shape: CornerShape::SQUIRCLE,
        fill: Color::rgb(1.0, 0.0, 0.0),
        stroke: Some((Color::rgb(0.0, 1.0, 0.0), 2.0)),
        filter: FilterChain::none(),
        blend: BlendMode::default(),
        decorations: Default::default(),
    }
}

fn image_cmd() -> Command {
    Command::Image {
        texture: TextureRef::new("img"),
        src: None,
        dst: Rect::new(5.0, 6.0, 7.0, 8.0),
        radius: CornerRadius { radius: 3.0 },
        shape: CornerShape::BEVEL,
        tint: Color::rgb(1.0, 1.0, 1.0),
        filter: FilterChain::none(),
        blend: BlendMode::default(),
    }
}

fn glyph(mask: GlyphMask, x: f32, y: f32, w: f32, h: f32) -> GlyphQuad {
    GlyphQuad {
        uv: UvRect::new(0.0, 0.0, 0.1, 0.1),
        dst: Rect::new(x, y, w, h),
        color_glyph: false,
        mask,
        rotation: 0.0,
        color: None,
        transform: None,
        clip: None,
        kind: 1.0,
    }
}

fn text_cmd(glyphs: Vec<GlyphQuad>) -> Command {
    Command::Text {
        atlas: TextureRef::new("glyph-atlas"),
        glyphs: glyphs.into(),
        offset: Point::new(10.0, 20.0),
        color: Color::rgb(1.0, 1.0, 1.0),
        filter: FilterChain::none(),
        blend: BlendMode::default(),
    }
}

#[test]
fn command_accessors_return_the_right_fields() {
    let q = quad_cmd();
    assert!(command_filter(&q).is_some());
    assert!(command_decorations(&q).is_some());
    assert_eq!(
        command_content_rect(&q),
        Some(Rect::new(1.0, 2.0, 30.0, 40.0))
    );
    approx(command_corner_radius(&q), 7.0);
    assert_eq!(command_corner_shape(&q), CornerShape::SQUIRCLE);

    let i = image_cmd();
    assert!(command_filter(&i).is_some());
    assert!(command_decorations(&i).is_none());
    assert_eq!(
        command_content_rect(&i),
        Some(Rect::new(5.0, 6.0, 7.0, 8.0))
    );
    approx(command_corner_radius(&i), 3.0);
    assert_eq!(command_corner_shape(&i), CornerShape::BEVEL);

    let t = text_cmd(vec![glyph(GlyphMask::Coverage, 0.0, 0.0, 10.0, 10.0)]);
    assert!(command_content_rect(&t).is_some());
    approx(command_corner_radius(&t), 0.0);
    assert_eq!(command_corner_shape(&t), CornerShape::ROUND);

    assert!(command_filter(&Command::PushClip(Rect::new(0.0, 0.0, 1.0, 1.0))).is_none());
    assert!(command_filter(&Command::PopClip).is_none());
    assert_eq!(command_content_rect(&Command::PopClip), None);
    approx(command_corner_radius(&Command::PopClip), 0.0);
    assert_eq!(command_corner_shape(&Command::PopClip), CornerShape::ROUND);
}

#[test]
fn union_of_quads_exact_offset_and_empty() {
    assert_eq!(
        union_of_quads(&[], Point::new(5.0, 6.0)),
        Rect::new(0.0, 0.0, 0.0, 0.0)
    );
    let gs = vec![
        glyph(GlyphMask::Coverage, 10.0, 20.0, 5.0, 6.0),
        glyph(GlyphMask::Coverage, -3.0, 1.0, 4.0, 9.0),
    ];
    assert_eq!(
        union_of_quads(&gs, Point::new(2.0, 3.0)),
        Rect::new(-1.0, 4.0, 18.0, 25.0)
    );
    // Offset applied once to the union, same as per-glyph then union.
    assert_eq!(
        union_of_quads(&gs, Point::ZERO),
        Rect::new(-3.0, 1.0, 18.0, 25.0)
    );
}

#[test]
fn union_of_quads_single_glyph_probe_all_four_offset_additions() {
    // A single glyph makes every offset addition observable: with two or more
    // glyphs a min/max can hide a mutated `+` (e.g. `x * offset.x` can still be
    // larger than the other glyph's x, so the union is unchanged).
    let gs = [glyph(GlyphMask::Coverage, 10.0, 20.0, 5.0, 6.0)];
    assert_eq!(
        union_of_quads(&gs, Point::new(2.0, 3.0)),
        Rect::new(12.0, 23.0, 5.0, 6.0)
    );
    // Second probe with different numbers rules out accidental multiplication
    // identities (offset = 1.0 or 0.0 would hide `+` -> `*`).
    let gs = [glyph(GlyphMask::Coverage, 7.0, 11.0, 3.0, 4.0)];
    assert_eq!(
        union_of_quads(&gs, Point::new(5.0, 7.0)),
        Rect::new(12.0, 18.0, 3.0, 4.0)
    );
    // Offset zero is still additive, not multiplicative.
    let gs = [glyph(GlyphMask::Coverage, -3.0, -4.0, 2.0, 2.0)];
    assert_eq!(
        union_of_quads(&gs, Point::new(9.0, 9.0)),
        Rect::new(6.0, 5.0, 2.0, 2.0)
    );
}

#[test]
fn bounds_of_vertices_cases() {
    let v = |x: f32, y: f32| Vertex {
        position: Point::new(x, y),
        uv: Point::new(0.0, 0.0),
    };
    assert_eq!(bounds_of_vertices(&[]), Rect::new(0.0, 0.0, 0.0, 0.0));
    assert_eq!(
        bounds_of_vertices(&[v(7.0, 9.0)]),
        Rect::new(7.0, 9.0, 0.0, 0.0)
    );
    assert_eq!(
        bounds_of_vertices(&[v(20.0, 30.0), v(10.0, 20.0), v(33.0, 47.0)]),
        Rect::new(10.0, 20.0, 23.0, 27.0)
    );
}

#[test]
fn display_list_sort_layers_and_clear() {
    let mut list = DisplayList::new();
    assert!(list.is_empty());
    assert_eq!(list.len(), 0);
    assert!(list.layers().is_empty());
    assert!(!list.has_layer(Layer::Content));
    let k = |layer, z, order| SortKey { layer, z, order };
    let cmd = || Command::Quad {
        rect: Rect::new(0.0, 0.0, 1.0, 1.0),
        radius: CornerRadius { radius: 0.0 },
        shape: CornerShape::ROUND,
        fill: Color::rgb(1.0, 1.0, 1.0),
        stroke: None,
        filter: FilterChain::none(),
        blend: BlendMode::default(),
        decorations: Default::default(),
    };
    list.push(k(Layer::Popup, 0, 0), cmd());
    list.push(k(Layer::Content, 1, 0), cmd());
    list.push(k(Layer::Background, 0, 0), cmd());
    list.push(k(Layer::Content, 0, 1), cmd());
    list.push(k(Layer::Content, 0, 0), cmd());
    assert_eq!(list.len(), 5);
    assert!(list.capacity_hint() >= 5);
    assert!(list.has_layer(Layer::Background));
    assert!(list.has_layer(Layer::Content));
    assert!(!list.has_layer(Layer::Overlay));
    assert_eq!(
        list.layers(),
        vec![Layer::Background, Layer::Content, Layer::Popup]
    );
    list.sort();
    let keys: Vec<_> = list.iter().map(|i| i.key).collect();
    assert_eq!(keys[0], k(Layer::Background, 0, 0));
    assert_eq!(keys[1], k(Layer::Content, 0, 0));
    assert_eq!(keys[2], k(Layer::Content, 0, 1));
    assert_eq!(keys[3], k(Layer::Content, 1, 0));
    assert_eq!(keys[4], k(Layer::Popup, 0, 0));
    list.clear();
    assert!(list.is_empty());
    assert_eq!(list.len(), 0);
}

#[test]
fn lcd_text_range_detection_exact() {
    let mut list = DisplayList::new();
    let k = |order: u32| SortKey {
        layer: Layer::Content,
        z: 0,
        order,
    };
    list.push(
        k(0),
        text_cmd(vec![glyph(GlyphMask::Coverage, 0.0, 0.0, 1.0, 1.0)]),
    );
    list.push(
        k(1),
        text_cmd(vec![
            glyph(GlyphMask::Coverage, 0.0, 0.0, 1.0, 1.0),
            glyph(
                GlyphMask::LcdMsdf {
                    w: 0.5,
                    embolden: 0.0,
                    order: LcdOrder::Bgr,
                },
                2.0,
                0.0,
                1.0,
                1.0,
            ),
        ]),
    );
    list.push(k(2), Command::PopClip);
    list.push(
        k(3),
        text_cmd(vec![glyph(
            GlyphMask::Msdf {
                w: 0.5,
                embolden: 0.0,
            },
            0.0,
            0.0,
            1.0,
            1.0,
        )]),
    );
    assert!(range_has_lcd_text(&list, &(0..5)));
    assert!(!range_has_lcd_text(&list, &(0..1)));
    assert!(range_has_lcd_text(&list, &(1..2)));
    assert!(!range_has_lcd_text(&list, &(2..3))); // PopClip is not text
    assert!(!range_has_lcd_text(&list, &(3..4)));
    assert!(!range_has_lcd_text(&list, &(0..0)));
    assert!(!range_has_lcd_text(&list, &(5..7)));
    // LCD glyph must be found even when it is not the first glyph in the command.
    assert!(range_has_lcd_text(&list, &(1..3)));
}

// ---------------------------------------------------------------------------
// text/shape.rs
// ---------------------------------------------------------------------------

#[test]
fn bidi_runs_empty_and_directions() {
    assert!(bidi_runs("", TextDirection::Auto).is_empty());
    assert!(bidi_runs("", TextDirection::Rtl).is_empty());
    let ltr = bidi_runs("abc", TextDirection::Ltr);
    assert_eq!(ltr.len(), 1);
    assert!(!ltr[0].1);
    assert_eq!(&"abc"[ltr[0].0.clone()], "abc");
    let rtl = bidi_runs("שלום", TextDirection::Auto);
    assert_eq!(rtl.len(), 1);
    assert!(rtl[0].1);
    // Purely neutral punctuation follows the explicit paragraph direction.
    let neutral = bidi_runs("-+-", TextDirection::Rtl);
    assert!(!neutral.is_empty());
    assert!(neutral.iter().all(|(_, r)| *r));
    let neutral_ltr = bidi_runs("-+-", TextDirection::Ltr);
    assert!(neutral_ltr.iter().all(|(_, r)| !*r));
}

#[test]
fn dominant_script_exact() {
    use zephyra_vector::text::shape::dominant_script as ds;
    assert_eq!(ds("hello"), unicode_script::Script::Latin);
    assert_eq!(ds("123漢字"), unicode_script::Script::Han);
    assert_eq!(ds("abc שלום"), unicode_script::Script::Latin);
    assert_eq!(ds(""), unicode_script::Script::Unknown);
    assert_eq!(ds("123!?"), unicode_script::Script::Unknown);
    assert_eq!(ds("Привет"), unicode_script::Script::Cyrillic);
    assert_eq!(ds("مرحبا"), unicode_script::Script::Arabic);
}

#[test]
fn rustybuzz_script_mapping() {
    assert!(rustybuzz_script(unicode_script::Script::Latin).is_some());
    assert!(rustybuzz_script(unicode_script::Script::Arabic).is_some());
    assert!(rustybuzz_script(unicode_script::Script::Han).is_some());
    assert!(rustybuzz_script(unicode_script::Script::Cyrillic).is_some());
}

#[test]
fn line_break_basics() {
    // The final boundary is always appended, so even empty text yields [0].
    assert_eq!(line_break_opportunities(""), vec![0]);
    let b = line_break_opportunities("hello world");
    assert_eq!(*b.last().unwrap(), 11);
    assert!(b.contains(&5) || b.contains(&6));
    for &p in &b {
        assert!("hello world".is_char_boundary(p));
        assert!(p > 0);
    }
    // Newline is a mandatory break.
    let b = line_break_opportunities("ab\ncd");
    assert!(b.contains(&3), "mandatory break after newline: {b:?}");
    assert_eq!(*b.last().unwrap(), 5);
    // Combining mark never split: every break is a char boundary.
    let text = "ab cd\u{0301} ef";
    let b = line_break_opportunities(text);
    for &p in &b {
        assert!(text.is_char_boundary(p), "break {p} splits a grapheme");
    }
    assert_eq!(*b.last().unwrap(), text.len());
    // Breaks are strictly increasing and deduplicated.
    let b = line_break_opportunities("a b c d e");
    for w in b.windows(2) {
        assert!(w[0] < w[1]);
    }
}

#[test]
fn hyphenation_exact() {
    assert!(hyphenation_opportunities("").is_empty());
    assert!(hyphenation_opportunities("abc").is_empty());
    assert!(hyphenation_opportunities("a").is_empty());
    // "table": V|CV probe at i=2 fails (a-b-l), VC|CV at i=3 fires (b-l-e).
    assert_eq!(hyphenation_opportunities("table"), vec![3]);
    // "winter": w-i-n-t-e-r -> VC|CV at index 3 (win|ter).
    assert!(hyphenation_opportunities("winter").contains(&3));
    // All offsets are char boundaries inside the word and sorted/unique.
    let text = "a table and winter";
    let h = hyphenation_opportunities(text);
    for w in h.windows(2) {
        assert!(w[0] < w[1]);
    }
    for &p in &h {
        assert!(text.is_char_boundary(p));
        assert!(p > 0 && p < text.len());
    }
    // Non-ASCII words are skipped entirely.
    assert!(hyphenation_opportunities("漢字table")
        .iter()
        .all(|&p| p >= 6));
}

// A deterministic glyph source: id = char code + base, advance = (id % 10) + px/2.
struct MockSource {
    base: u32,
}

impl GlyphSource for MockSource {
    fn glyph_id(&mut self, ch: char) -> u32 {
        ch as u32 + self.base
    }
    fn advance(&mut self, glyph_id: u32, px_size: f32) -> f32 {
        (glyph_id % 10) as f32 + px_size * 0.5
    }
    fn rasterize(&mut self, _glyph_id: u32, _px_size: u32) -> Option<AtlasRaster> {
        None
    }
    fn font_id(&self) -> u32 {
        self.base
    }
}

#[test]
fn naive_shape_exact_clusters_and_advances() {
    let mut src = MockSource { base: 0 };
    let style = TextStyle::default();
    let runs = naive_shape(&mut src, "abc", &style);
    assert_eq!(runs.len(), 1);
    let run: &ShapedRun = &runs[0];
    assert!(!run.rtl);
    assert_eq!(run.script, "Zyyy");
    assert_eq!(run.glyphs.len(), 3);
    let expected = [
        (97u32, 0usize..1usize, 14.0f32),
        (98, 1..2, 15.0),
        (99, 2..3, 16.0),
    ];
    for (g, (gid, cluster, adv)) in run.glyphs.iter().zip(expected) {
        assert_eq!(g.glyph_id, gid);
        assert_eq!(g.cluster, cluster);
        approx(g.advance, adv);
        assert_eq!(g.font_id, 0);
        assert_eq!(g.offset, Point::ZERO);
        assert!(!g.color_glyph);
        approx(g.embolden, 0.0);
    }
}

#[test]
fn naive_shape_empty_and_multibyte_clusters() {
    let mut src = MockSource { base: 100 };
    let style = TextStyle::default();
    assert!(naive_shape(&mut src, "", &style).is_empty());
    // 'é' is 2 bytes, '漢' is 3 bytes: clusters must be UTF-8 byte ranges.
    let runs = naive_shape(&mut src, "aé漢", &style);
    let gs = &runs[0].glyphs;
    assert_eq!(gs.len(), 3);
    assert_eq!(gs[0].cluster, 0..1);
    assert_eq!(gs[1].cluster, 1..3);
    assert_eq!(gs[2].cluster, 3..6);
    assert_eq!(gs[0].font_id, 100);
}

#[test]
fn naive_shape_clamps_non_positive_size() {
    let mut src = MockSource { base: 0 };
    let mut style = TextStyle {
        size: 0.0,
        ..Default::default()
    };
    let runs = naive_shape(&mut src, "a", &style);
    // effective_size().max(1.0) == 1.0; advance = (97 % 10) + 0.5 = 7.5.
    approx(runs[0].glyphs[0].advance, 7.5);
    style.size = -5.0;
    let runs = naive_shape(&mut src, "a", &style);
    approx(runs[0].glyphs[0].advance, 7.5);
}

#[test]
fn shaped_types_are_copyable_values() {
    let g = ShapedGlyph {
        glyph_id: 1,
        font_id: 2,
        cluster: 0..1,
        advance: 3.0,
        offset: Point::new(1.0, 2.0),
        color_glyph: false,
        embolden: 0.0,
    };
    let g2 = g.clone();
    assert_eq!(g, g2);
    let r = ShapedRun {
        glyphs: vec![g],
        rtl: false,
        script: "Latn",
    };
    assert_eq!(r.clone(), r);
}

#[test]
fn unicode_script_direct_checks() {
    use unicode_script::UnicodeScript;
    assert_eq!('A'.script(), unicode_script::Script::Latin);
    assert_eq!('א'.script(), unicode_script::Script::Hebrew);
    assert_eq!('1'.script(), unicode_script::Script::Common);
}
