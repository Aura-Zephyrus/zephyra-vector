//! Exact-value gates for the geometry / filter / decoration helpers.

use zephyra_vector::core::{Color, Point, Rect};
use zephyra_vector::decoration::{Decorations, Highlight, HighlightKind, InnerShadow, OuterShadow};
use zephyra_vector::filter::{
    refraction, BlendMode, Coeff, Filter, FilterChain, Outset, SIGMA_TO_RADIUS,
};
use zephyra_vector::geom::{
    abs_area, area_of, contour_area_with_rule, cross, crossings, inside, is_self_intersecting,
    point_in_triangle, same_point_public, segments_properly_intersect, signed_area2,
    transform_segments, triangulate, winding_number, Contour, LineCap, LineJoin, StrokeStyle,
    TriMeshError,
};
use zephyra_vector::geom::{flatten, stroke_outline, TOLERANCE};
use zephyra_vector::icon::{FillRule, Segment};

fn approx(a: f32, b: f32) {
    assert!(
        (a - b).abs() <= 1e-4,
        "expected {b}, got {a} (diff {} > 1e-4)",
        (a - b).abs()
    );
}

fn square(x: f32, y: f32, s: f32) -> Contour {
    Contour::new(vec![
        Point::new(x, y),
        Point::new(x + s, y),
        Point::new(x + s, y + s),
        Point::new(x, y + s),
    ])
}

// ---------------------------------------------------------------------------
// geom: signed area, predicates, containment
// ---------------------------------------------------------------------------

#[test]
fn signed_area_and_abs_area_exact() {
    let pts = [
        Point::new(0.0, 0.0),
        Point::new(10.0, 0.0),
        Point::new(10.0, 10.0),
        Point::new(0.0, 10.0),
    ];
    approx(signed_area2(&pts), 200.0);
    approx(abs_area(&pts), 100.0);
    let mut rev = pts.to_vec();
    rev.reverse();
    approx(signed_area2(&rev), -200.0);
    approx(abs_area(&rev), 100.0);
    // Degenerate inputs.
    approx(signed_area2(&[]), 0.0);
    approx(signed_area2(&pts[..2]), 0.0);
    approx(abs_area(&pts[..2]), 0.0);
    approx(zephyra_vector::geom::AREA_EPS, 1e-9);
    approx(zephyra_vector::geom::POINT_EPS, 1e-6);
    approx(TOLERANCE, 0.25);
}

#[test]
fn contour_dedup_and_fillability() {
    let c = Contour::new(vec![
        Point::new(0.0, 0.0),
        Point::new(0.0, 0.0),
        Point::new(10.0, 0.0),
        Point::new(10.0, 10.0),
        Point::new(0.0, 0.0),
    ]);
    assert_eq!(c.len(), 3);
    assert!(!c.is_empty());
    assert_eq!(c.points().len(), 3);
    assert!(c.is_fillable());
    approx(c.signed_area2(), 100.0);
    let rev = c.reversed();
    approx(rev.signed_area2(), -100.0);

    assert!(Contour::new(vec![]).is_empty());
    assert!(!Contour::new(vec![]).is_fillable());
    assert!(!Contour::new(vec![Point::ZERO, Point::new(1.0, 0.0)]).is_fillable());
    let collinear = Contour::new(vec![
        Point::new(0.0, 0.0),
        Point::new(1.0, 0.0),
        Point::new(2.0, 0.0),
    ]);
    assert!(!collinear.is_fillable());
}

#[test]
fn cross_and_triangle_containment_exact() {
    approx(
        cross(
            Point::new(0.0, 0.0),
            Point::new(1.0, 0.0),
            Point::new(0.0, 1.0),
        ),
        1.0,
    );
    approx(
        cross(
            Point::new(1.0, 1.0),
            Point::new(2.1, 1.0),
            Point::new(1.0, 2.1),
        ),
        1.21,
    );
    let a = Point::new(0.0, 0.0);
    let b = Point::new(10.0, 0.0);
    let c = Point::new(0.0, 10.0);
    assert!(point_in_triangle(Point::new(1.0, 1.0), a, b, c));
    assert!(point_in_triangle(Point::new(0.0, 0.0), a, b, c));
    assert!(point_in_triangle(Point::new(5.0, 0.0), a, b, c)); // boundary inclusive
    assert!(!point_in_triangle(Point::new(6.0, 5.0), a, b, c));
    assert!(!point_in_triangle(Point::new(-1.0, 1.0), a, b, c));
}

#[test]
fn strict_segment_intersection_and_self_intersection() {
    assert!(segments_properly_intersect(
        Point::new(0.0, 0.0),
        Point::new(2.0, 2.0),
        Point::new(0.0, 2.0),
        Point::new(2.0, 0.0),
    ));
    // Shared endpoint is not a strict intersection.
    assert!(!segments_properly_intersect(
        Point::new(0.0, 0.0),
        Point::new(2.0, 2.0),
        Point::new(0.0, 0.0),
        Point::new(2.0, 0.0),
    ));
    // Parallel, disjoint.
    assert!(!segments_properly_intersect(
        Point::new(0.0, 0.0),
        Point::new(2.0, 0.0),
        Point::new(0.0, 1.0),
        Point::new(2.0, 1.0),
    ));
    // Collinear overlap is not a strict intersection.
    assert!(!segments_properly_intersect(
        Point::new(0.0, 0.0),
        Point::new(3.0, 0.0),
        Point::new(1.0, 0.0),
        Point::new(4.0, 0.0),
    ));

    let bowtie = [
        Point::new(0.0, 0.0),
        Point::new(2.0, 2.0),
        Point::new(0.0, 2.0),
        Point::new(2.0, 0.0),
    ];
    assert!(is_self_intersecting(&bowtie));
    assert!(!is_self_intersecting(&[
        Point::new(0.0, 0.0),
        Point::new(2.0, 0.0),
        Point::new(2.0, 2.0),
        Point::new(0.0, 2.0),
    ]));
    assert!(!is_self_intersecting(&[
        Point::ZERO,
        Point::new(1.0, 0.0),
        Point::new(0.0, 1.0)
    ]));
}

#[test]
fn crossings_and_winding_number_exact() {
    let c = square(0.0, 0.0, 2.0);
    let cs = std::slice::from_ref(&c);
    assert_eq!(crossings(Point::new(1.0, 1.0), cs), 1);
    assert_eq!(winding_number(Point::new(1.0, 1.0), cs), 1);
    assert_eq!(crossings(Point::new(3.0, 1.0), cs), 0);
    assert_eq!(winding_number(Point::new(3.0, 1.0), cs), 0);
    assert!(inside(Point::new(1.0, 1.0), cs, FillRule::NonZero));
    assert!(inside(Point::new(1.0, 1.0), cs, FillRule::EvenOdd));
    assert!(!inside(Point::new(3.0, 1.0), cs, FillRule::NonZero));
    assert!(!inside(Point::new(3.0, 1.0), cs, FillRule::EvenOdd));
    // On the left edge: the +x ray hits the opposite edge, not the coincident one.
    assert_eq!(crossings(Point::new(0.0, 1.0), cs), 1);
}

#[test]
fn hole_cancellation_differs_between_fill_rules() {
    let outer = square(0.0, 0.0, 4.0);
    let hole = square(1.0, 1.0, 2.0).reversed(); // opposite winding
    let cs = [outer, hole];
    assert!(!inside(Point::new(2.0, 2.0), &cs, FillRule::NonZero));
    assert!(!inside(Point::new(2.0, 2.0), &cs, FillRule::EvenOdd));
    assert!(inside(Point::new(0.5, 0.5), &cs, FillRule::NonZero));
    assert!(inside(Point::new(0.5, 0.5), &cs, FillRule::EvenOdd));
    assert_eq!(winding_number(Point::new(2.0, 2.0), &cs), 0);
    assert_eq!(crossings(Point::new(2.0, 2.0), &cs), 2);
    // Same-direction nesting is solid under NonZero.
    let same = [square(0.0, 0.0, 4.0), square(1.0, 1.0, 2.0)];
    assert!(inside(Point::new(2.0, 2.0), &same, FillRule::NonZero));
}

#[test]
fn contour_area_with_rules_exact() {
    let c = square(0.0, 0.0, 10.0);
    approx(
        contour_area_with_rule(std::slice::from_ref(&c), FillRule::NonZero),
        100.0,
    );
    approx(
        contour_area_with_rule(std::slice::from_ref(&c), FillRule::EvenOdd),
        100.0,
    );
    let rev = c.reversed();
    approx(
        contour_area_with_rule(std::slice::from_ref(&rev), FillRule::NonZero),
        -100.0,
    );
    approx(
        contour_area_with_rule(std::slice::from_ref(&rev), FillRule::EvenOdd),
        100.0,
    );
    approx(contour_area_with_rule(&[], FillRule::NonZero), 0.0);
}

#[test]
fn same_point_public_tolerance_is_relative() {
    assert!(same_point_public(
        Point::new(0.0, 0.0),
        Point::new(1e-7, -1e-7)
    ));
    assert!(!same_point_public(
        Point::new(0.0, 0.0),
        Point::new(1e-3, 0.0)
    ));
    assert!(same_point_public(
        Point::new(1000.0, 1000.0),
        Point::new(1000.0 + 1e-3, 1000.0)
    ));
    assert!(!same_point_public(
        Point::new(1000.0, 1000.0),
        Point::new(1000.0 + 0.1, 1000.0)
    ));
}

#[test]
fn transform_segments_meet_scaling_and_centring() {
    let segs = [
        Segment::MoveTo(1.0, 2.0),
        Segment::LineTo(2.0, 3.0),
        Segment::CubicTo(1.0, 0.0, 2.0, 0.0, 3.0, 3.0),
        Segment::QuadraticTo(1.0, 4.0, 4.0, 4.0),
        Segment::Close,
    ];
    let out = transform_segments(
        &segs,
        (0.0, 0.0, 10.0, 10.0),
        Rect::new(5.0, 6.0, 20.0, 20.0),
    );
    assert_eq!(out[0], Segment::MoveTo(7.0, 10.0));
    assert_eq!(out[1], Segment::LineTo(9.0, 12.0));
    assert_eq!(out[4], Segment::Close);

    // meet: scale = min(20/10, 10/10) = 1, centred horizontally at x+5.
    let out = transform_segments(
        &segs,
        (0.0, 0.0, 10.0, 10.0),
        Rect::new(0.0, 0.0, 20.0, 10.0),
    );
    assert_eq!(out[0], Segment::MoveTo(6.0, 2.0));

    // viewBox offset is subtracted before scaling.
    let out = transform_segments(
        &[Segment::MoveTo(12.0, 22.0)],
        (10.0, 20.0, 10.0, 10.0),
        Rect::new(0.0, 0.0, 20.0, 20.0),
    );
    assert_eq!(out[0], Segment::MoveTo(4.0, 4.0));

    // Invalid viewBox / dst.
    assert!(
        transform_segments(&segs, (0.0, 0.0, 0.0, 10.0), Rect::new(0.0, 0.0, 1.0, 1.0)).is_empty()
    );
    assert!(
        transform_segments(&segs, (0.0, 0.0, 10.0, 10.0), Rect::new(0.0, 0.0, 0.0, 1.0)).is_empty()
    );
}

#[test]
fn flatten_and_tessellate_square_exact() {
    let segs = [
        Segment::MoveTo(0.0, 0.0),
        Segment::LineTo(10.0, 0.0),
        Segment::LineTo(10.0, 10.0),
        Segment::LineTo(0.0, 10.0),
        Segment::Close,
    ];
    let flat = flatten(&segs, 0.25);
    assert_eq!(flat.len(), 1);
    assert_eq!(flat[0].len(), 4);
    approx(abs_area(flat[0].points()), 100.0);
    assert!(flatten(&[], 0.25).is_empty());
    assert!(flatten(&[Segment::MoveTo(1.0, 2.0)], 0.25).is_empty());
    // Non-positive tolerance falls back to TOLERANCE.
    assert_eq!(flatten(&segs, -1.0).len(), 1);
    // Curves produce more points than a straight line.
    let curve = [
        Segment::MoveTo(0.0, 0.0),
        Segment::QuadraticTo(5.0, 10.0, 10.0, 0.0),
        Segment::LineTo(0.0, 0.0),
    ];
    assert!(flatten(&curve, 0.25)[0].len() > 3);

    approx(area_of(&flat, FillRule::NonZero), 100.0);
    let mesh = triangulate(&flat, FillRule::NonZero).expect("square triangulates");
    assert!(!mesh.is_empty());
    assert_eq!(mesh.triangles * 3, mesh.vertices.len());
    assert!(mesh.triangles >= 2);
    let mut total = 0.0f32;
    for tri in mesh.vertices.chunks_exact(3) {
        total += abs_area(&[tri[0].position, tri[1].position, tri[2].position]);
    }
    approx(total, 100.0);

    // Degenerate inputs return the typed error, not a panic.
    assert_eq!(
        triangulate(&[], FillRule::NonZero).err(),
        Some(TriMeshError::NoUsableContour)
    );
    let line = Contour::new(vec![
        Point::ZERO,
        Point::new(1.0, 0.0),
        Point::new(2.0, 0.0),
    ]);
    assert_eq!(
        triangulate(std::slice::from_ref(&line), FillRule::NonZero).err(),
        Some(TriMeshError::NoUsableContour)
    );
}

#[test]
fn stroke_style_defaults_and_outline_exact() {
    let s = StrokeStyle::default();
    approx(s.width, 1.0);
    assert_eq!(s.cap, LineCap::Butt);
    assert_eq!(s.join, LineJoin::Miter);
    approx(s.miter_limit, 4.0);

    let open = stroke_outline(
        &[Point::new(0.0, 0.0), Point::new(10.0, 0.0)],
        false,
        &StrokeStyle {
            width: 2.0,
            ..Default::default()
        },
    );
    assert_eq!(open.len(), 1);
    approx(abs_area(open[0].points()), 20.0);

    let closed = stroke_outline(
        &[
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(0.0, 10.0),
        ],
        true,
        &StrokeStyle {
            width: 2.0,
            ..Default::default()
        },
    );
    assert_eq!(closed.len(), 2);
    let total: f32 = closed.iter().map(|c| abs_area(c.points())).sum();
    approx(total, 144.0 + 64.0);

    // Non-positive / non-finite width produces nothing.
    assert!(stroke_outline(
        &[Point::ZERO, Point::new(1.0, 0.0)],
        false,
        &StrokeStyle {
            width: 0.0,
            ..Default::default()
        }
    )
    .is_empty());
    assert!(stroke_outline(
        &[Point::ZERO, Point::new(1.0, 0.0)],
        true,
        &StrokeStyle {
            width: 1.0,
            ..Default::default()
        }
    )
    .is_empty());
}

// ---------------------------------------------------------------------------
// filter
// ---------------------------------------------------------------------------

#[test]
fn filter_outsets_exact() {
    approx(SIGMA_TO_RADIUS, 3.0);
    let blur = Filter::Blur {
        sigma_x: 2.0,
        sigma_y: 4.0,
    };
    assert_eq!(
        blur.outsets(),
        Outset {
            left: 6.0,
            top: 12.0,
            right: 6.0,
            bottom: 12.0,
        }
    );
    // Negative / non-finite sigma is clamped to zero.
    assert!(Filter::Blur {
        sigma_x: -1.0,
        sigma_y: f32::NAN
    }
    .outsets()
    .is_zero());

    let shadow = Filter::DropShadow {
        color: Color::rgb(0.0, 0.0, 0.0),
        offset: Point::new(4.0, -2.0),
        sigma: 2.0,
    };
    assert_eq!(
        shadow.outsets(),
        Outset {
            left: 2.0,
            top: 8.0,
            right: 10.0,
            bottom: 4.0,
        }
    );
    // Non-shadow filters never expand the offscreen rect.
    assert!(Filter::Refraction {
        strength: 9.0,
        dispersion: 1.0,
        bezel: 2.0,
        ior: 1.5,
    }
    .outsets()
    .is_zero());
}

#[test]
fn outset_union_and_zero() {
    let a = Outset {
        left: 1.0,
        top: 2.0,
        right: 3.0,
        bottom: 4.0,
    };
    let b = Outset {
        left: 5.0,
        top: 1.0,
        right: 2.0,
        bottom: 6.0,
    };
    assert_eq!(
        a.union(b),
        Outset {
            left: 5.0,
            top: 2.0,
            right: 3.0,
            bottom: 6.0,
        }
    );
    assert!(Outset::default().is_zero());
    assert!(!a.is_zero());
    assert_eq!(a.union(Outset::default()), a);
}

#[test]
fn filter_chain_identity_bounds_and_pixel_offset() {
    let none = FilterChain::none();
    assert!(none.is_identity());
    assert!(none.filters().is_empty());
    assert!(none.outsets().is_zero());
    assert!(none.pixel_offset().is_none());

    let mut chain = FilterChain::single(Filter::Blur {
        sigma_x: 1.0,
        sigma_y: 2.0,
    })
    .then(Filter::DropShadow {
        color: Color::rgb(0.0, 0.0, 0.0),
        offset: Point::new(1.0, 1.0),
        sigma: 1.0,
    });
    assert!(!chain.is_identity());
    assert_eq!(chain.filters().len(), 2);
    assert!(chain.pixel_offset().is_none());

    // blur: (3,6,3,6); shadow: (2,2,4,4) => union (3,6,4,6).
    let out = chain.outsets();
    approx(out.left, 3.0);
    approx(out.top, 6.0);
    approx(out.right, 4.0);
    approx(out.bottom, 6.0);
    let content = Rect::new(10.0, 20.0, 100.0, 200.0);
    assert_eq!(
        chain.bounds_for(content),
        Rect::new(7.0, 14.0, 107.0, 212.0)
    );
    assert_eq!(chain.origin_in(content), Point::new(7.0, 14.0));

    // Zero-sigma blur is identity.
    assert!(FilterChain::single(Filter::Blur {
        sigma_x: 0.0,
        sigma_y: 0.0
    })
    .is_identity());
    // A PixelOffset chain is recognised only when it is the sole filter.
    let po = FilterChain::single(Filter::PixelOffset {
        amount: 5.0,
        bezel: 2.0,
    });
    assert_eq!(po.pixel_offset(), Some((5.0, 2.0)));
    chain = po.then(Filter::Blur {
        sigma_x: 1.0,
        sigma_y: 1.0,
    });
    assert!(chain.pixel_offset().is_none());
}

#[test]
fn refraction_pure_functions_exact() {
    approx(refraction::glass_surface_height(0.0), 0.0);
    approx(refraction::glass_surface_height(1.0), 1.0);
    approx(refraction::glass_surface_height(0.5), 0.9375f32.powf(0.25));
    // ior = 1 => no refraction at any depth.
    approx(refraction::displacement(0.5, 3.0, 4.0, 1.0), 0.0);
    // t = 0 => no height => no displacement.
    approx(refraction::displacement(0.0, 3.0, 4.0, 1.5), 0.0);
    // Degenerate inputs.
    approx(refraction::displacement(0.5, 3.0, 0.0, 1.5), 0.0);
    approx(refraction::displacement(0.5, 3.0, 4.0, 0.0), 0.0);
    approx(refraction::displacement(f32::NAN, 3.0, 4.0, 1.5), 0.0);
    // Contract: displacement is bounded by thickness.
    let max = refraction::max_displacement(3.0, 4.0, 1.5);
    assert!(max > 0.0 && max <= 3.0, "max displacement {max}");
}

#[test]
fn blend_mode_default_is_src_over() {
    assert_eq!(BlendMode::default(), BlendMode::SrcOver);
    assert!(BlendMode::SrcOver.is_separable());
    assert!(BlendMode::SrcOver.needs_destination());
    assert!(!BlendMode::Clear.needs_destination());
    assert!(!BlendMode::Src.needs_destination());
    assert_eq!(BlendMode::COUNT, 29);
    assert!(BlendMode::SrcOver.is_coeff());
    assert_eq!(
        BlendMode::SrcOver.as_coeff(),
        Some((Coeff::One, Coeff::OneMinusSrcAlpha))
    );
    assert!(BlendMode::Screen.as_coeff().is_some());
    assert!(!BlendMode::Multiply.is_coeff());
    assert!(BlendMode::Multiply.as_coeff().is_none());
    assert!(BlendMode::Overlay.is_separable());
    assert!(!BlendMode::Hue.is_separable());
}

// ---------------------------------------------------------------------------
// decoration
// ---------------------------------------------------------------------------

#[test]
fn highlight_presets_exact() {
    let d = Highlight::directional();
    approx(d.width, 0.5);
    approx(d.blur_radius, 0.25);
    approx(d.alpha, 1.0);
    approx(d.angle_deg, 45.0);
    approx(d.falloff, 1.0);
    assert_eq!(d.kind, HighlightKind::Directional);
    assert_eq!(d.blend, BlendMode::Plus);
    approx(d.color.a, 0.5);
    assert!(!d.is_identity());

    let a = Highlight::ambient();
    assert_eq!(a.kind, HighlightKind::Ambient);
    assert_eq!(a.blend, BlendMode::SrcOver);
    approx(a.color.a, 0.38);
    approx(a.ambient_intensity, 0.38);

    let p = Highlight::plain();
    assert_eq!(p.kind, HighlightKind::Plain);
    assert_eq!(p.blend, BlendMode::Plus);
    approx(p.color.a, 0.38);
}

#[test]
fn highlight_stroke_width_and_identity() {
    let mut h = Highlight::directional();
    h.width = 0.5;
    approx(h.stroke_width(10.0), 2.0); // ceil(0.5) * 2
    h.width = 3.0;
    approx(h.stroke_width(10.0), 6.0); // ceil(min(3,5)) * 2
    approx(h.stroke_width(4.0), 4.0); // clamped to min_side/2 = 2 => ceil(2)*2
    h.alpha = 0.0;
    assert!(h.is_identity());
    h.alpha = 1.0;
    h.width = 0.0;
    assert!(h.is_identity());
    h.width = 1.0;
    h.color = Color::rgba(1.0, 1.0, 1.0, 0.0);
    assert!(h.is_identity());
}

#[test]
fn shadows_outsets_and_identity_exact() {
    let s = OuterShadow {
        radius: 4.0,
        offset: Point::new(2.0, -1.0),
        color: Color::rgba(0.0, 0.0, 0.0, 0.5),
        alpha: 1.0,
        hollow_inside: false,
    };
    assert_eq!(
        s.outset(),
        Outset {
            left: 8.0,
            top: 11.0,
            right: 12.0,
            bottom: 9.0,
        }
    );
    assert!(!s.is_identity());
    let glass = OuterShadow::glass();
    approx(glass.radius, 24.0);
    assert_eq!(glass.offset, Point::new(0.0, 4.0));
    let control = OuterShadow::control();
    approx(control.radius, 4.0);

    let inner = InnerShadow::glass();
    approx(inner.radius, 24.0);
    assert_eq!(inner.offset, Point::new(0.0, 24.0));
    approx(inner.color.a, 0.15);
    assert!(!inner.is_identity());
    let control_i = InnerShadow::control();
    approx(control_i.radius, 4.0);
}

#[test]
fn decorations_identity_and_outsets_exact() {
    assert_eq!(Decorations::none(), Decorations::default());
    assert!(Decorations::none().is_identity());
    assert!(Decorations::none().outsets().is_zero());
    let glass = Decorations::glass();
    assert!(!glass.is_identity());
    assert!(glass.highlight.is_some());
    assert!(glass.shadow.is_some());
    assert!(glass.inner_shadow.is_some());
    let o = glass.outsets();
    approx(o.left, 60.0); // radius 24 * 2.5, offset.x = 0
    approx(o.top, 60.0 - 4.0);
    approx(o.right, 60.0);
    approx(o.bottom, 60.0 + 4.0);

    let p = Decorations::control_with_progress(0.0);
    let h = p.highlight.unwrap();
    approx(h.alpha, 0.0);
    assert!(h.is_identity());
    let i = p.inner_shadow.unwrap();
    approx(i.radius, 0.0);
    assert!(i.is_identity());
    // progress is clamped.
    let p = Decorations::control_with_progress(2.0);
    approx(p.highlight.unwrap().alpha, 1.0);
    let p = Decorations::control_with_progress(-1.0);
    approx(p.inner_shadow.unwrap().alpha, 0.0);
    // The shadow is constant and still active at progress 0.
    assert!(!p.is_identity());
}
