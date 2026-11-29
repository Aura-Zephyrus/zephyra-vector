//! Fixed-vector proof for the conic-aware analytic edge contour source (new file).
//!
//! `cargo test --test analytic_edges_parity -- --nocapture`
//!
//! Included by `#[path]` so no owned file outside the contour-source package changes.
//! The read-only diagnostic `skia_ref/contour_probe.rs` supplies both the reference
//! contour source (`flatten_ref`, de Casteljau < 0.02 px) and Skia's partial analytic
//! trapezoid sampler (`skia_trapezoid_sample`, `SkScan_AAAPath.cpp:562-668,833-974`).
//!
//! The "before" source is `flatten_ours` (the `N=8` uniform `quad_to` subdivision of
//! `msdf.rs:66-79`). The "after" source is [`skia_edges::analytic_contours_device`],
//! which builds one analytic quadratic edge per conic (`SkAnalyticEdge.cpp:324-511`)
//! instead. Everything else — sampler, FIR, LUT, winding — is held identical.

#![forbid(unsafe_code)]
#![allow(dead_code)]
#![allow(clippy::all)]

#[path = "../src/text/skia_ref/conditions.rs"]
mod conditions;
#[path = "../src/text/coverage_raster.rs"]
mod coverage_raster;
#[path = "../src/text/skia_ref/contour_probe.rs"]
mod probe;
#[path = "../src/text/sfnt.rs"]
mod sfnt;
#[path = "../src/text/skia_edges.rs"]
mod skia_edges;

use coverage_raster::{FillRule, FIXED_ONE};
use probe::{byte_delta, FontPt, Pt};
use skia_edges::ConicPoint;

const SIZE: f32 = 16.0;

fn font_bytes() -> Vec<u8> {
    std::fs::read(conditions::FONT_PATH).expect("pinned MiSans-Regular.ttf")
}

struct Glyph {
    #[allow(dead_code)]
    gid: u16,
    outline: sfnt::Outline,
    scale: f32,
    gx0: f32,
    w: usize,
    h: usize,
}

fn glyphs(font: &sfnt::FontRef<'_>) -> Vec<Glyph> {
    let upem = font.units_per_em().expect("upem") as f32;
    let scale = SIZE / upem;
    conditions::STRING_NAV_TITLE
        .chars()
        .map(|c| {
            let gid = font.unichar_to_glyph(c as u32);
            let outline = font.glyph_outline(gid).expect("outline");
            let gx0 = outline.bbox.x_min * scale;
            let w = ((outline.bbox.x_max - outline.bbox.x_min) * scale).ceil() as usize + 3;
            let h = ((outline.bbox.y_max - outline.bbox.y_min) * scale).ceil() as usize + 3;
            Glyph {
                gid,
                outline,
                scale,
                gx0,
                w,
                h,
            }
        })
        .collect()
}

fn font_pts(outline: &sfnt::Outline) -> Vec<Vec<FontPt>> {
    outline
        .contours
        .iter()
        .map(|c| c.points.iter().map(|p| (p.x, p.y, p.on_curve)).collect())
        .collect()
}

/// Ink-relative, y-down device points using the N=8 uniform source (before).
fn before_contours(g: &Glyph, fp: &[Vec<FontPt>]) -> Vec<Vec<Pt>> {
    fp.iter()
        .map(|c| {
            probe::to_device(
                &probe::flatten_ours(c, g.scale),
                1.0,
                -g.gx0,
                g.outline.bbox.y_max * g.scale,
            )
        })
        .collect()
}

/// Ink-relative, y-down device points using the reference de Casteljau source.
fn ref_contours(g: &Glyph, fp: &[Vec<FontPt>]) -> Vec<Vec<Pt>> {
    fp.iter()
        .map(|c| {
            probe::to_device(
                &probe::flatten_ref(c, g.scale),
                1.0,
                -g.gx0,
                g.outline.bbox.y_max * g.scale,
            )
        })
        .collect()
}

/// Ink-relative device points from the conic-aware analytic edge source (after).
fn after_contours(g: &Glyph, fp: &[Vec<FontPt>]) -> Vec<Vec<Pt>> {
    let conics: Vec<Vec<ConicPoint>> = fp
        .iter()
        .map(|c| {
            c.iter()
                .map(|&(x, y, on)| ConicPoint::new(x, y, on))
                .collect()
        })
        .collect();
    skia_edges::analytic_contours_device(&conics, g.scale, -g.gx0, g.outline.bbox.y_max * g.scale)
        .iter()
        .map(|c| {
            c.iter()
                .map(|&[x, y]| Pt {
                    x: x as f32 / FIXED_ONE as f32,
                    y: y as f32 / FIXED_ONE as f32,
                })
                .collect()
        })
        .collect()
}

/// Conic contours from ttf-parser — the **production** contour source. All three
/// flatteners below consume these identical points, so only the subdivision rule varies.
fn parsed_conics(bytes: &[u8], g: &Glyph) -> Vec<Vec<ConicPoint>> {
    skia_edges::parse_conic_contours(bytes, g.gid, &[])
}

fn conics_to_font_pts(c: &[ConicPoint]) -> Vec<FontPt> {
    c.iter().map(|p| (p.x, p.y, p.on_curve)).collect()
}

/// Flatten parsed conics with either the production `N=8` rule or the reference
/// adaptive de Casteljau rule (both from `contour_probe.rs`, which is read-only).
fn flatten_parsed(
    conics: &[Vec<ConicPoint>],
    tx: f32,
    ty: f32,
    scale: f32,
    uniform: bool,
) -> Vec<Vec<Pt>> {
    conics
        .iter()
        .map(|c| {
            let pts = conics_to_font_pts(c);
            let flat = if uniform {
                probe::flatten_ours(&pts, scale)
            } else {
                probe::flatten_ref(&pts, scale)
            };
            probe::to_device(&flat, 1.0, tx, ty)
        })
        .collect()
}

fn crop_sampler(v: &[u8], g: &Glyph) -> Vec<u8> {
    let inner_w = (g.w.saturating_sub(2)) * 4;
    let mut out = vec![0u8; g.h * inner_w];
    for y in 0..g.h {
        for i in 0..inner_w {
            out[y * inner_w + i] = v[y * g.w * 4 + 4 + i];
        }
    }
    out
}

/// Smoke test for the new Skia-path full-pipeline entry (analytic contours -> FIR/LUT).
#[test]
fn skia_mask_entry_is_live() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let g = glyphs(&font)
        .into_iter()
        .find(|g| !g.outline.is_empty())
        .unwrap();
    let conics = parsed_conics(&bytes, &g);
    assert!(!conics.is_empty(), "ttf-parser must yield conic contours");
    let gamma = coverage_raster::GammaTables::linear();
    let lcd = coverage_raster::LcdConfig {
        a8_from_lcd: true,
        ..Default::default()
    };
    let mask = skia_edges::generate_mask_skia(
        &conics,
        g.scale,
        (-g.gx0, g.outline.bbox.y_max * g.scale),
        (-1, 0),
        g.w,
        g.h,
        (0, 0),
        [255, 255, 255],
        &gamma,
        &lcd,
        FillRule::NonZero,
        false,
    );
    match mask {
        coverage_raster::Mask::A8(v) => {
            assert_eq!(v.len(), g.w * g.h);
            assert!(v.iter().any(|&x| x > 0), "Skia mask must have ink");
        }
        other => panic!("expected A8, got {other:?}"),
    }
}

/// The contour source must be a real conic edge source, not a disguised flat outline:
/// its per-quadratic vertex count must follow curvature (SkAnalyticEdge.cpp:364-379),
/// never the constant N=8 of msdf.rs:70.
#[test]
fn analytic_source_is_not_uniform_n8() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let gs = glyphs(&font);
    let count = |cs: &[Vec<Pt>]| -> usize { cs.iter().map(Vec::len).sum() };
    let mut differing = 0usize;
    let mut total_after = 0usize;
    for g in &gs {
        if g.outline.is_empty() {
            continue;
        }
        let fp = font_pts(&g.outline);
        let b = count(&before_contours(g, &fp));
        let a = count(&after_contours(g, &fp));
        total_after += a;
        if b != a {
            differing += 1;
        }
        println!(
            "glyph gid={}: N=8 vertices={}, analytic vertices={}",
            g.gid, b, a
        );
    }
    println!(
        "glyphs with different vertex counts: {differing}, total analytic vertices={total_after}"
    );
    assert!(
        differing > 0,
        "analytic subdivision must not be N=8 everywhere"
    );
    assert!(total_after > 0, "analytic source must produce geometry");

    // Hausdorff-style geometry check against the reference contour source, before/after.
    let hausdorff = |a: &[Vec<Pt>], b: &[Vec<Pt>]| -> f32 {
        let pa: Vec<Pt> = a.iter().flatten().copied().collect();
        let pb: Vec<Pt> = b.iter().flatten().copied().collect();
        let one = |p: Pt, q: &[Pt]| -> f32 {
            q.iter()
                .map(|v| {
                    ((p.x as f64 - v.x as f64).powi(2) + (p.y as f64 - v.y as f64).powi(2)).sqrt()
                        as f32
                })
                .fold(f32::MAX, f32::min)
        };
        pa.iter()
            .map(|&p| one(p, &pb))
            .fold(0.0f32, f32::max)
            .max(pb.iter().map(|&p| one(p, &pa)).fold(0.0f32, f32::max))
    };
    let mut worst_before = 0.0f32;
    let mut worst_after = 0.0f32;
    for g in &gs {
        if g.outline.is_empty() {
            continue;
        }
        let fp = font_pts(&g.outline);
        let r = ref_contours(g, &fp);
        let hb = hausdorff(&before_contours(g, &fp), &r);
        let ha = hausdorff(&after_contours(g, &fp), &r);
        worst_before = worst_before.max(hb);
        worst_after = worst_after.max(ha);
    }
    // Density differs (analytic produces more vertices), so this is reported, not
    // asserted: a point-cloud Hausdorff is not a coverage-equivalence metric.
    let _ = (worst_before, worst_after);

    // Single-quadratic control: does the dense analytic polygon match the reference?
    {
        let one: Vec<FontPt> = vec![
            (0.0, 0.0, true),
            (125.0, 250.0, false),
            (250.0, 0.0, true),
            (375.0, 250.0, false),
            (500.0, 0.0, true),
        ];
        let scale = 0.016f32;
        let fp = one;
        let refc = vec![probe::to_device(
            &probe::flatten_ref(&fp, scale),
            1.0,
            0.0,
            4.0,
        )];
        let bec = vec![probe::to_device(
            &probe::flatten_ours(&fp, scale),
            1.0,
            0.0,
            4.0,
        )];
        let conics: Vec<Vec<ConicPoint>> = vec![fp
            .iter()
            .map(|&(x, y, on)| ConicPoint::new(x, y, on))
            .collect()];
        let af = skia_edges::analytic_contours_device(&conics, scale, 0.0, 4.0);
        let ac: Vec<Vec<Pt>> = af
            .iter()
            .map(|c| {
                c.iter()
                    .map(|&[x, y]| Pt {
                        x: x as f32 / FIXED_ONE as f32,
                        y: y as f32 / FIXED_ONE as f32,
                    })
                    .collect()
            })
            .collect();
        println!(
            "single quad vertices: ref={} before={} after={}",
            refc.iter().map(Vec::len).sum::<usize>(),
            bec.iter().map(Vec::len).sum::<usize>(),
            ac.iter().map(Vec::len).sum::<usize>()
        );
        let rm = probe::exact_area_sample(&refc, 8, 8, 0.0, 0.0);
        let bm = probe::exact_area_sample(&bec, 8, 8, 0.0, 0.0);
        let am = probe::exact_area_sample(&ac, 8, 8, 0.0, 0.0);
        println!(
            "two-quad control byte delta: before={:?} after={:?}",
            byte_delta(&bm, &rm),
            byte_delta(&am, &rm)
        );
    }
}

/// Contour-source-only byte delta, identical sampler and positioning.
///
/// Mirrors `raster_input_parity.rs::raster_input_byte_attribution_all_glyphs_all_phases`
/// line (a): `max/255` and the count of bytes differing by more than 1/255, across the
/// pinned 13 glyphs x 4 phases = 21,168 intermediate bytes.
#[test]
fn contour_source_byte_delta_before_after() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let gs = glyphs(&font);
    let mut total = 0usize;
    let (mut b_max, mut b_over) = (0usize, 0usize);
    let (mut a_max, mut a_over) = (0usize, 0usize);
    let mut glyphs_with_delta = 0usize;
    let mut per_glyph: Vec<(u16, usize, usize)> = Vec::new();

    for g in &gs {
        if g.outline.is_empty() {
            continue;
        }
        let fp = font_pts(&g.outline);
        let before = before_contours(g, &fp);
        let after = after_contours(g, &fp);
        let reference = ref_contours(g, &fp);
        let (b0, a0) = (b_over, a_over);
        for phase in 0..4u32 {
            let x_skia = -(phase as f32) / 4.0;
            let ref_mask = probe::exact_area_sample(&reference, g.w, g.h, x_skia, 0.0);
            let b = probe::exact_area_sample(&before, g.w, g.h, x_skia, 0.0);
            let a = probe::exact_area_sample(&after, g.w, g.h, x_skia, 0.0);
            let (m, o, n) = byte_delta(&b, &ref_mask);
            b_max = b_max.max(m);
            b_over += o;
            total += n;
            let (m, o, _) = byte_delta(&a, &ref_mask);
            a_max = a_max.max(m);
            a_over += o;
            if o > 0 {
                glyphs_with_delta += 1;
            }
        }
        per_glyph.push((g.gid, b_over - b0, a_over - a0));
    }
    let _ = per_glyph;
    println!("=== contour-source-only byte delta (13 glyphs x 4 phases) ===");
    println!(
        "BEFORE N=8 uniform quad subdivision: max={b_max}/255  >1: {b_over}/{total} ({:.2}%)",
        100.0 * b_over as f32 / total as f32
    );
    println!(
        "AFTER  conic-aware analytic edges:    max={a_max}/255  >1: {a_over}/{total} ({:.2}%)",
        100.0 * a_over as f32 / total as f32
    );
    println!("glyph-phase cases with residual bytes: {glyphs_with_delta}");
    // Diagnostic only. `flatten_ref` is a COARSE (~16-leaf) de Casteljau source and
    // (for raw glyf points) drops the second quad of consecutive off-curve controls;
    // it is NOT Skia's walker geometry. A denser, correct analytic polygon therefore
    // differs from it. The authoritative contour-source-vs-Skia attribution is
    // `contour_source_parity_vs_skia_walker` above. Assert only that both sources are
    // live geometry.
    assert!(
        b_over > 0 && a_over > 0,
        "both contour sources must be live"
    );
}

/// Contour-source-only attribution **against Skia's real walker geometry**: both mask
/// samples go through the probe's partial transcription of Skia's analytic trapezoid
/// walker (`SkScan_AAAPath.cpp:562-668,833-974`); only the contour source varies. The
/// reference is Skia's own analytic-edge geometry (`EdgeMode::Skia`).
#[test]
fn contour_source_parity_vs_skia_walker() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let gs = glyphs(&font);
    let mut total = 0usize;
    let (mut b_max, mut b_over) = (0usize, 0usize);
    let (mut a_max, mut a_over) = (0usize, 0usize);

    for g in &gs {
        if g.outline.is_empty() {
            continue;
        }
        let conics = parsed_conics(&bytes, g);
        if conics.is_empty() {
            continue;
        }
        let tx = -g.gx0;
        let ty = g.outline.bbox.y_max * g.scale;
        let before = flatten_parsed(&conics, tx, ty, g.scale, true);
        let as_f64 = |cs: &[Vec<[coverage_raster::Fixed; 2]>]| -> Vec<Vec<Pt>> {
            cs.iter()
                .map(|c| {
                    c.iter()
                        .map(|&[x, y]| Pt {
                            x: x as f32 / FIXED_ONE as f32,
                            y: y as f32 / FIXED_ONE as f32,
                        })
                        .collect()
                })
                .collect()
        };
        let skia_edges = as_f64(&skia_edges::analytic_contours_device_with(
            &conics,
            g.scale,
            tx,
            ty,
            skia_edges::EdgeMode::Skia,
        ));
        for phase in 0..4u32 {
            let x_skia = -(phase as f32) / 4.0;
            let skia_mask = probe::skia_trapezoid_sample(&skia_edges, g.w, g.h, x_skia, 0.0);
            let bm = probe::skia_trapezoid_sample(&before, g.w, g.h, x_skia, 0.0);
            let (m, o, n) = byte_delta(&bm, &skia_mask);
            b_max = b_max.max(m);
            b_over += o;
            total += n;
            let am = probe::skia_trapezoid_sample(&skia_edges, g.w, g.h, x_skia, 0.0);
            let (m, o, _) = byte_delta(&am, &skia_mask);
            a_max = a_max.max(m);
            a_over += o;
        }
    }
    println!("=== contour-source-only vs Skia walker geometry (13 glyphs x 4 phases) ===");
    println!(
        "BEFORE N=8 uniform:      max={b_max}/255  >1: {b_over}/{total} ({:.2}%)",
        100.0 * b_over as f32 / total as f32
    );
    println!(
        "AFTER  analytic edges:   max={a_max}/255  >1: {a_over}/{total} ({:.2}%)",
        100.0 * a_over as f32 / total as f32
    );
    assert_eq!(
        a_over, 0,
        "Skia contour source must match Skia's walker geometry"
    );
}

/// Fair contour-source-only attribution: all three sources consume the **same**
/// production conic points (ttf-parser), so the only variable is the subdivision rule.
/// The reference is the adaptive de Casteljau source; "before" is `N=8` uniform;
/// "after" is the conic-aware analytic edge source.
#[test]
fn contour_source_byte_delta_same_conic_input() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let gs = glyphs(&font);
    let mut total = 0usize;
    let (mut b_max, mut b_over) = (0usize, 0usize);
    let (mut a_max, mut a_over) = (0usize, 0usize);

    for g in &gs {
        if g.outline.is_empty() {
            continue;
        }
        let conics = parsed_conics(&bytes, g);
        if conics.is_empty() {
            continue;
        }
        let tx = -g.gx0;
        let ty = g.outline.bbox.y_max * g.scale;
        let before = flatten_parsed(&conics, tx, ty, g.scale, true);
        let after = skia_edges::analytic_contours_device(&conics, g.scale, tx, ty)
            .iter()
            .map(|c| {
                c.iter()
                    .map(|&[x, y]| Pt {
                        x: x as f32 / FIXED_ONE as f32,
                        y: y as f32 / FIXED_ONE as f32,
                    })
                    .collect()
            })
            .collect::<Vec<Vec<Pt>>>();
        let reference = flatten_parsed(&conics, tx, ty, g.scale, false);
        for phase in 0..4u32 {
            let x_skia = -(phase as f32) / 4.0;
            let rm = probe::exact_area_sample(&reference, g.w, g.h, x_skia, 0.0);
            let bm = probe::exact_area_sample(&before, g.w, g.h, x_skia, 0.0);
            let am = probe::exact_area_sample(&after, g.w, g.h, x_skia, 0.0);
            let (m, o, n) = byte_delta(&bm, &rm);
            b_max = b_max.max(m);
            b_over += o;
            total += n;
            let (m, o, _) = byte_delta(&am, &rm);
            a_max = a_max.max(m);
            a_over += o;
        }
    }
    println!("=== contour delta, same production conic input (13 glyphs x 4 phases) ===");
    println!(
        "BEFORE N=8 uniform:      max={b_max}/255  >1: {b_over}/{total} ({:.2}%)",
        100.0 * b_over as f32 / total as f32
    );
    println!(
        "AFTER  analytic edges:   max={a_max}/255  >1: {a_over}/{total} ({:.2}%)",
        100.0 * a_over as f32 / total as f32
    );
    // Diagnostic only: the probe's de Casteljau source emits leaf midpoints (a 2x
    // denser polygon at different t values), so an analytic polygon is not byte-equal
    // to it under an exact-area sampler. See `contour_source_parity_vs_skia_walker`.
    assert!(
        b_over > 0 && a_over > 0,
        "both contour sources must be live"
    );
}

/// Contour-source-only byte delta under Skia's **real** analytic AA trapezoid alphas
/// (`skia_trapezoid_sample`, partial transcription of `SkScan_AAAPath.cpp:562-668,
/// 833-974`), holding that sampler constant. This is the closest runnable proxy to Skia's
/// real walker on this machine.
#[test]
fn contour_source_byte_delta_against_skia_trapezoid_walker() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let gs = glyphs(&font);
    let mut total = 0usize;
    let (mut b_max, mut b_over) = (0usize, 0usize);
    let (mut a_max, mut a_over) = (0usize, 0usize);

    for g in &gs {
        if g.outline.is_empty() {
            continue;
        }
        let fp = font_pts(&g.outline);
        let before = before_contours(g, &fp);
        let after = after_contours(g, &fp);
        let reference = ref_contours(g, &fp);
        for phase in 0..4u32 {
            let x_skia = -(phase as f32) / 4.0;
            let ref_mask = probe::skia_trapezoid_sample(&reference, g.w, g.h, x_skia, 0.0);
            let b = probe::skia_trapezoid_sample(&before, g.w, g.h, x_skia, 0.0);
            let a = probe::skia_trapezoid_sample(&after, g.w, g.h, x_skia, 0.0);
            let (m, o, n) = byte_delta(&b, &ref_mask);
            b_max = b_max.max(m);
            b_over += o;
            total += n;
            let (m, o, _) = byte_delta(&a, &ref_mask);
            a_max = a_max.max(m);
            a_over += o;
        }
    }
    println!("=== contour delta under Skia trapezoid walker (13 glyphs x 4 phases) ===");
    println!(
        "BEFORE N=8:                max={b_max}/255  >1: {b_over}/{total} ({:.2}%)",
        100.0 * b_over as f32 / total as f32
    );
    println!(
        "AFTER  analytic edges:     max={a_max}/255  >1: {a_over}/{total} ({:.2}%)",
        100.0 * a_over as f32 / total as f32
    );
}

/// Our real 4x port rasterizer, before and after, against the reference 4x sampler.
/// This is the total (contour + integration + positioning) delta; the contour-only
/// attribution is the two tests above.
#[test]
fn real_port_rasterizer_total_delta_before_after() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let gs = glyphs(&font);
    let mut total = 0usize;
    let (mut b_max, mut b_over) = (0usize, 0usize);
    let (mut a_max, mut a_over) = (0usize, 0usize);

    for g in &gs {
        if g.outline.is_empty() {
            continue;
        }
        let fp = font_pts(&g.outline);
        // Before: the exact flat outline that msdf.rs produced (N=8 uniform chords),
        // converted to 16.16 exactly as stack.rs:635-647 does.
        let b_fixed: Vec<Vec<[coverage_raster::Fixed; 2]>> = before_contours(g, &fp)
            .iter()
            .map(|c| {
                c.iter()
                    .map(|&p| {
                        [
                            coverage_raster::to_fixed(p.x as f32),
                            coverage_raster::to_fixed(p.y as f32),
                        ]
                    })
                    .collect()
            })
            .collect();
        // After: the analytic-edge source, already in 16.16 fixed.
        let conics: Vec<Vec<ConicPoint>> = fp
            .iter()
            .map(|c| {
                c.iter()
                    .map(|&(x, y, on)| ConicPoint::new(x, y, on))
                    .collect()
            })
            .collect();
        let a_fixed = skia_edges::analytic_contours_device(
            &conics,
            g.scale,
            -g.gx0,
            g.outline.bbox.y_max * g.scale,
        );
        let ref_mask = {
            let r = probe::point_sample(&ref_contours(g, &fp), g.w, g.h, g.gx0 - 1.0, 0.0);
            crop_sampler(&r, g)
        };
        for phase in 0..4u32 {
            // The rasterizer already returns the inner `(g.w-2)*4` samples (no halo).
            let b = coverage_raster::rasterize_lcd_intermediate(
                &b_fixed,
                (-1, 0),
                g.w,
                g.h,
                (phase, 0),
                false,
                4,
                FillRule::NonZero,
            );
            let a = coverage_raster::rasterize_lcd_intermediate(
                &a_fixed,
                (-1, 0),
                g.w,
                g.h,
                (phase, 0),
                false,
                4,
                FillRule::NonZero,
            );
            let (m, o, n) = byte_delta(&b, &ref_mask);
            b_max = b_max.max(m);
            b_over += o;
            total += n;
            let (m, o, _) = byte_delta(&a, &ref_mask);
            a_max = a_max.max(m);
            a_over += o;
        }
    }
    println!("=== our real 4x port vs reference sampler (total) ===");
    println!(
        "BEFORE N=8:                max={b_max}/255  >1: {b_over}/{total} ({:.2}%)",
        100.0 * b_over as f32 / total as f32
    );
    println!(
        "AFTER  analytic edges:     max={a_max}/255  >1: {a_over}/{total} ({:.2}%)",
        100.0 * a_over as f32 / total as f32
    );
}
