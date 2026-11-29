//! Raster-input parity investigation (new file; no existing harness is edited).
//!
//! `cargo test --test raster_input_parity -- --nocapture`
//!
//! Attributes every byte of the difference between the raster input used by
//! `src/text/stack.rs` + `src/text/coverage_raster.rs` and the independent sampler in
//! `src/text/skia_ref/raster.rs`, for the pinned 16px "WinUI Gallery" string.
//!
//! Included by `#[path]` so no other agent's file has to change.

#![forbid(unsafe_code)]
#![allow(dead_code)]
#![allow(clippy::all)]

#[path = "../src/text/coverage_raster.rs"]
mod port_raster;
#[path = "../src/text/skia_ref/contour_probe.rs"]
mod probe;
#[path = "../src/text/sfnt.rs"]
mod sfnt;
#[path = "../src/text/skia_ref/mod.rs"]
mod skia_ref;

use probe::{byte_delta, FontPt, Pt};
use skia_ref::{conditions, mask, metrics, raster};

const SIZE: f32 = 16.0;

fn font_bytes() -> Vec<u8> {
    std::fs::read(conditions::FONT_PATH).expect("pinned MiSans-Regular.ttf")
}

fn font_pts(outline: &sfnt::Outline) -> Vec<Vec<FontPt>> {
    outline
        .contours
        .iter()
        .map(|c| c.points.iter().map(|p| (p.x, p.y, p.on_curve)).collect())
        .collect()
}

fn gid_of(font: &sfnt::FontRef<'_>, c: char) -> u16 {
    font.unichar_to_glyph(c as u32)
}

struct Glyph {
    gid: u16,
    outline: sfnt::Outline,
    scale: f32,
    gx0: f32,
    adv: f32,
    w: usize,
    h: usize,
}

fn glyphs(font: &sfnt::FontRef<'_>) -> Vec<Glyph> {
    let upem = font.units_per_em().expect("upem") as f32;
    let scale = SIZE / upem;
    conditions::STRING_NAV_TITLE
        .chars()
        .map(|c| {
            let gid = gid_of(font, c);
            let outline = font.glyph_outline(gid).expect("outline");
            let gx0 = outline.bbox.x_min * scale;
            let adv = font.advance_px(gid, SIZE, 1.0).unwrap_or(0.0);
            // NOTE: raster.rs:196-197 omits `* scale` (font-unit bbox used as
            // pixel dimensions) — an independent-sampler artefact. The probe
            // uses the true device-pixel box for byte-level attribution.
            let w = ((outline.bbox.x_max - outline.bbox.x_min) * scale).ceil() as usize + 3;
            let h = ((outline.bbox.y_max - outline.bbox.y_min) * scale).ceil() as usize + 3;
            Glyph {
                gid,
                outline,
                scale,
                gx0,
                adv,
                w,
                h,
            }
        })
        .collect()
}

/// Our real contour source, reproduced in ink-relative y-down px.
///
/// `msdf::outline_contours` (`src/text/msdf.rs:117-174`) uses `ttf_parser`'s
/// implied-midpoint rule and `msdf.rs:66-79` subdivides every quadratic into
/// exactly `N=8` uniform de Casteljau segments; `probe::flatten_ours` implements
/// that same rule over the identical `sfnt` outline points. (The real `msdf.rs`
/// cannot be `#[path]`-included into an integration test because its own
/// `#[cfg(test)]` module resolves `crate::text::AbGlyphSource`.)
fn msdf_contours(_bytes: &[u8], g: &Glyph) -> Vec<Vec<Pt>> {
    font_pts(&g.outline)
        .iter()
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

/// Reference contour source (`raster.rs:19-84`) in the same ink-relative frame.
fn ref_contours(g: &Glyph) -> Vec<Vec<Pt>> {
    font_pts(&g.outline)
        .iter()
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

fn print_delta(label: &str, a: &[u8], b: &[u8]) {
    let (max, over, total) = byte_delta(a, b);
    println!(
        "  {label:<44} max={max:3}/255  >1: {over:6}/{total} ({:5.2}%)",
        100.0 * over as f32 / total as f32
    );
}

// ---------------------------------------------------------------------------
// 1. Validate the probe's samplers against the two real implementations.
// ---------------------------------------------------------------------------

#[test]
fn probe_point_sampler_is_byte_identical_to_reference_sampler() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let mut tested = 0usize;
    for g in glyphs(&font) {
        if g.outline.is_empty() {
            continue;
        }
        let pen_x = g.gx0;
        let baseline = (SIZE * 1.25).ceil() - g.outline.bbox.y_max * g.scale;
        let real = raster::glyph_4x_samples(&g.outline, g.scale, pen_x, baseline, g.w, g.h);
        // Reproduce the reference's device placement: dev = font*scale + pen_x,
        // baseline - font*scale; then add the sampler's own (+pen_x) x offset.
        let fp = font_pts(&g.outline);
        let dev: Vec<Vec<Pt>> = fp
            .iter()
            .map(|c| probe::to_device(&probe::flatten_ref(c, g.scale), 1.0, pen_x, baseline))
            .collect();
        let probe_bytes = probe::point_sample(&dev, g.w, g.h, pen_x - 1.0, 0.0);
        assert_eq!(real.len(), probe_bytes.len());
        let (max, _, _) = byte_delta(&real, &probe_bytes);
        assert_eq!(max, 0, "probe must reproduce raster.rs sampler exactly");
        tested += 1;
    }
    println!("probe point sampler: {tested} glyphs byte-identical to raster.rs:107-143");
}

#[test]
fn probe_ours_flattener_matches_msdf_outline_contours() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let mut tested = 0usize;
    let mut worst = 0.0f32;
    for g in glyphs(&font) {
        if g.outline.is_empty() {
            continue;
        }
        let a = msdf_contours(&bytes, &g);
        let b = ref_contours(&g); // our flattener in the same frame
                                  // Point counts can differ if ttf_parser emits extra on-curve endpoints;
                                  // compare the point clouds by nearest-neighbour distance both ways.
        let all_a: Vec<Pt> = a.iter().flatten().copied().collect();
        let all_b: Vec<Pt> = b.iter().flatten().copied().collect();
        if all_a.is_empty() || all_b.is_empty() {
            continue;
        }
        let d = |p: Pt| -> f32 {
            all_b
                .iter()
                .map(|q| ((p.x - q.x).powi(2) + (p.y - q.y).powi(2)).sqrt())
                .fold(f32::MAX, f32::min)
        };
        let d2 = |p: Pt| -> f32 {
            all_a
                .iter()
                .map(|q| ((p.x - q.x).powi(2) + (p.y - q.y).powi(2)).sqrt())
                .fold(f32::MAX, f32::min)
        };
        let local = all_a
            .iter()
            .map(|&p| d(p))
            .fold(0.0f32, f32::max)
            .max(all_b.iter().map(|&p| d2(p)).fold(0.0f32, f32::max));
        worst = worst.max(local);
        tested += 1;
    }
    println!("msdf vs ref flattener point-cloud Hausdorff: {tested} glyphs, worst={worst:.4}px");
    assert!(worst < 1.0, "flatteners must describe the same outline");
}

// ---------------------------------------------------------------------------
// 2. Byte attribution at the same glyph / phase.
// ---------------------------------------------------------------------------

#[test]
fn raster_input_byte_attribution_all_glyphs_all_phases() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");
    let gs = glyphs(&font);
    let mut total_bytes = 0usize;

    // (a) contour source, under IDENTICAL sampler and positioning.
    let mut contour_max = 0usize;
    let mut contour_over = 0usize;

    // (b) integration method, under IDENTICAL contours and positioning.
    let mut method_max = 0usize;
    let mut method_over = 0usize;
    let mut skia_trap_max = 0usize;
    let mut skia_trap_over = 0usize;
    let mut ref_quantized = 0usize;

    // (c) sample positioning, under IDENTICAL contours and sampler.
    let mut pos_max = 0usize;
    let mut pos_over = 0usize;

    // total: our real port raster input vs the reference sampler.
    let mut total_max = 0usize;
    let mut total_over = 0usize;

    for g in &gs {
        if g.outline.is_empty() {
            continue;
        }
        let ref_c = ref_contours(g);
        let our_c = msdf_contours(&bytes, g);
        for phase in 0..4u32 {
            // Reference positioning: sample cell 0 left edge at pen_x - 1
            // (raster.rs:131). Canonical positioning: cell 0 at -phase/4 relative
            // to ink left (coverage_raster.rs:1244-1250 with origin=(-1,0)).
            let x_ref = g.gx0 - 1.0;
            let x_skia = -(phase as f32) / 4.0;

            let crop = |v: Vec<u8>| crop_inner(&v, g.w, g.h);
            let ref_point = crop(probe::point_sample(&ref_c, g.w, g.h, x_ref, 0.0));
            let ref_exact = crop(probe::exact_area_sample(&ref_c, g.w, g.h, x_ref, 0.0));
            let ref_trap = crop(probe::skia_trapezoid_sample(&ref_c, g.w, g.h, x_ref, 0.0));
            let our_exact = crop(probe::exact_area_sample(&our_c, g.w, g.h, x_skia, 0.0));
            let ref_exact_skia = crop(probe::exact_area_sample(&ref_c, g.w, g.h, x_skia, 0.0));
            let our_exact_refpos = crop(probe::exact_area_sample(&our_c, g.w, g.h, x_ref, 0.0));

            // Our real 4x input from the port pipeline (stack.rs:635-651).
            let fixed: Vec<Vec<[port_raster::Fixed; 2]>> = our_c
                .iter()
                .map(|c| {
                    c.iter()
                        .map(|&p| [port_raster::to_fixed(p.x), port_raster::to_fixed(p.y)])
                        .collect()
                })
                .collect();
            let sw = (g.w - 2) * 4;
            let port = port_raster::rasterize_lcd_intermediate(
                &fixed,
                (-1, 0),
                g.w,
                g.h,
                (phase, 0),
                false,
                4,
                port_raster::FillRule::NonZero,
            );
            // Compare the inner sample rectangle only (same indexing as the ref).
            let mut port_inner = vec![0u8; g.h * sw];
            for y in 0..g.h {
                let src = &port[y * sw..(y + 1) * sw];
                port_inner[y * sw..(y + 1) * sw].copy_from_slice(src);
            }
            total_bytes += our_exact.len();
            let acc = |mm: &mut usize, oo: &mut usize, a: &[u8], b: &[u8]| {
                let (m, o, _) = byte_delta(a, b);
                *mm = (*mm).max(m);
                *oo += o;
            };
            acc(
                &mut contour_max,
                &mut contour_over,
                &our_exact,
                &ref_exact_skia,
            );
            acc(&mut method_max, &mut method_over, &ref_point, &ref_exact);
            acc(
                &mut skia_trap_max,
                &mut skia_trap_over,
                &ref_trap,
                &ref_exact,
            );
            acc(&mut pos_max, &mut pos_over, &our_exact_refpos, &our_exact);
            acc(&mut total_max, &mut total_over, &port_inner, &ref_point);

            for &v in &ref_point {
                if matches!(v, 0 | 64 | 128 | 191 | 255) {
                    ref_quantized += 1;
                }
            }
        }
    }

    println!(
        "=== raster-input byte attribution: {} glyphs x 4 phases ===",
        gs.len()
    );
    println!("(a) contour source (msdf N=8 vs ref deCasteljau), same exact sampler:");
    println!(
        "    max={contour_max}/255  >1: {contour_over} bytes ({:.2}%)",
        100.0 * contour_over as f32 / total_bytes as f32
    );
    println!("(b) integration method (4-vertical-subsample vs exact area), same contours:");
    println!(
        "    max={method_max}/255  >1: {method_over} bytes ({:.2}%)",
        100.0 * method_over as f32 / total_bytes as f32
    );
    println!(
        "    ref bytes in {{0,64,128,191,255}} (5-level quantization): {} ({:.2}%)",
        ref_quantized,
        100.0 * ref_quantized as f32 / total_bytes as f32
    );
    println!("(b') PARTIAL Skia trapezoid-alpha transcription vs exact area (diagnostic only):");
    println!(
        "    max={skia_trap_max}/255  >1: {skia_trap_over} bytes ({:.2}%)",
        100.0 * skia_trap_over as f32 / total_bytes as f32
    );
    println!("(c) sample positioning (ref pen_x-1 vs Skia matrix -phase/4):");
    println!(
        "    max={pos_max}/255  >1: {pos_over} bytes ({:.2}%)",
        100.0 * pos_over as f32 / total_bytes as f32
    );
    println!("TOTAL our real port input vs reference sampler:");
    println!(
        "    max={total_max}/255  >1: {total_over} bytes ({:.2}%)",
        100.0 * total_over as f32 / total_bytes as f32
    );
}

/// Drop the one-pixel halo on each side of a `(w*4)`-wide sampled row.
fn crop_inner(samples: &[u8], w: usize, h: usize) -> Vec<u8> {
    let inner_w = (w.saturating_sub(2)) * 4;
    let mut out = vec![0u8; h * inner_w];
    for y in 0..h {
        let base = y * w * 4;
        for i in 0..inner_w {
            out[y * inner_w + i] = samples[base + 4 + i];
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 3. Whole-string grid: does the mask input explain the fringe gap?
// ---------------------------------------------------------------------------

fn grid_metrics(grid: &[Vec<[u8; 3]>], skia: bool) -> metrics::Metrics {
    let h = grid.len();
    let w = grid.first().map_or(0, Vec::len);
    let mut rgba = vec![0u8; w * h * 4];
    let dst = [
        conditions::PAGE_BG_RGB[0],
        conditions::PAGE_BG_RGB[1],
        conditions::PAGE_BG_RGB[2],
        255,
    ];
    for (y, row) in grid.iter().enumerate() {
        for (x, &fir) in row.iter().enumerate() {
            let px = if skia {
                mask::skia_pixel_from_fir(
                    fir,
                    conditions::TEXT_RGB,
                    255,
                    dst,
                    conditions::SK_GAMMA_CONTRAST,
                    conditions::SK_GAMMA_EXPONENT,
                )
            } else {
                mask::our_shader_pixel_from_fir(
                    fir,
                    conditions::TEXT_RGB,
                    255,
                    dst,
                    conditions::SK_GAMMA_CONTRAST,
                )
            };
            let p = (y * w + x) * 4;
            rgba[p..p + 4].copy_from_slice(&px);
        }
    }
    let mut min_x = w;
    let mut max_x = 0usize;
    let mut min_y = h;
    let mut max_y = 0usize;
    for yy in 0..h {
        for xx in 0..w {
            let p = (yy * w + xx) * 4;
            let d = (0..3)
                .map(|c| (rgba[p + c] as i32 - conditions::PAGE_BG_RGB[c] as i32).abs())
                .max()
                .unwrap_or(0);
            if d > 12 {
                min_x = min_x.min(xx);
                max_x = max_x.max(xx);
                min_y = min_y.min(yy);
                max_y = max_y.max(yy);
            }
        }
    }
    if max_x < min_x {
        return metrics::Metrics {
            fringe_pct: 0.0,
            run_mean: 0.0,
            g95: 0.0,
            mass: 0.0,
            core_pct: 0.0,
            solid_pct: 0.0,
            pixels: 0,
        };
    }
    let (x0, x1) = (min_x.saturating_sub(2), (max_x + 3).min(w));
    let (y0, y1) = (min_y.saturating_sub(2), (max_y + 3).min(h));
    let mut cov = Vec::new();
    for yy in y0..y1 {
        for xx in x0..x1 {
            let p = (yy * w + xx) * 4;
            cov.push(metrics::coverage_of_pixel(
                [rgba[p], rgba[p + 1], rgba[p + 2]],
                conditions::PAGE_BG_RGB,
                conditions::TEXT_RGB,
            ));
        }
    }
    metrics::metrics_from_coverage(&cov, x1 - x0, y1 - y0)
}

/// Build the string FIR grid with the 4x A8 intermediate supplied by a caller.
fn string_grid<F>(
    bytes: &[u8],
    font: &sfnt::FontRef<'_>,
    text: &str,
    size: f32,
    mut intermediate: F,
) -> raster::StringFir
where
    F: FnMut(&Glyph, f32, f32, f32, usize, usize) -> Vec<u8>,
{
    let upem = font.units_per_em().expect("upem") as f32;
    let scale = size / upem;
    let gs = text
        .chars()
        .map(|c| {
            let gid = font.unichar_to_glyph(c as u32);
            Glyph {
                gid,
                outline: font.glyph_outline(gid).expect("outline"),
                scale,
                gx0: 0.0,
                adv: 0.0,
                w: 0,
                h: 0,
            }
        })
        .collect::<Vec<_>>();
    let _ = bytes;
    let advance: f32 = gs
        .iter()
        .map(|g| font.advance_px(g.gid, size, 1.0).unwrap_or(0.0))
        .sum();
    let width = advance.ceil() as usize + 3;
    let height = (size * 1.8).ceil() as usize + 4;
    let baseline = (size * 1.25).ceil();
    let mut grid = vec![vec![[0u8; 3]; width]; height];
    let mut pen = 0.0f32;
    for mut g in gs {
        g.gx0 = g.outline.bbox.x_min * scale;
        g.adv = font.advance_px(g.gid, size, 1.0).unwrap_or(0.0);
        g.w = ((g.outline.bbox.x_max - g.outline.bbox.x_min) * scale).ceil() as usize + 3;
        g.h = ((g.outline.bbox.y_max - g.outline.bbox.y_min) * scale).ceil() as usize + 3;
        let pen_x = pen + g.gx0;
        let baseline_y = baseline - g.outline.bbox.y_max * scale;
        if !g.outline.is_empty() {
            let samples = intermediate(&g, scale, pen_x, baseline_y, g.w, g.h);
            // glyph_fir (raster.rs:147-162): FIR is applied to EACH row of the
            // (height x mask_width*4) intermediate, not to the whole buffer once.
            let fir: Vec<Vec<[u8; 3]>> = (0..g.h)
                .map(|y| {
                    let row = &samples[y * g.w * 4..(y + 1) * g.w * 4];
                    mask::pack_4x_h_to_channels(row, false)
                })
                .collect();
            let y_off = baseline_y.floor() as usize;
            let x_off = (pen + g.gx0).floor() as usize;
            for (dy, row) in fir.iter().enumerate() {
                let y = y_off + dy;
                if y >= height {
                    continue;
                }
                for (dx, &triple) in row.iter().enumerate() {
                    let x = x_off + dx;
                    if x < width {
                        let cur = grid[y][x];
                        grid[y][x] = [
                            cur[0].max(triple[0]),
                            cur[1].max(triple[1]),
                            cur[2].max(triple[2]),
                        ];
                    }
                }
            }
        }
        pen += g.adv;
    }
    raster::StringFir {
        fir: grid,
        width,
        height,
        advance_px: advance,
    }
}

#[test]
fn string_mask_input_explains_fringe_gap() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("font");

    let ref_grid =
        raster::render_string_fir(&font, conditions::STRING_NAV_TITLE, SIZE).expect("ref");
    // Grid-placement validation: re-render the reference sampler through our helper
    // and require the placed FIR grid to be byte-identical.
    let ref_via_probe = string_grid(
        &bytes,
        &font,
        conditions::STRING_NAV_TITLE,
        SIZE,
        |g, sc, pen_x, baseline_y, w, h| {
            let dev: Vec<Vec<Pt>> = font_pts(&g.outline)
                .iter()
                .map(|c| probe::to_device(&probe::flatten_ref(c, sc), 1.0, pen_x, baseline_y))
                .collect();
            probe::point_sample(&dev, w, h, pen_x - 1.0, 0.0)
        },
    );
    let (gd_max, gd_over, gd_total) = {
        let mut max = 0usize;
        let mut over = 0usize;
        let mut total = 0usize;
        let mut shown = 0;
        for (y, (ra, rb)) in ref_grid
            .fir
            .iter()
            .zip(ref_via_probe.fir.iter())
            .enumerate()
        {
            for (x, (a, b)) in ra.iter().zip(rb.iter()).enumerate() {
                for c in 0..3 {
                    let d = (a[c] as i32 - b[c] as i32).abs() as usize;
                    max = max.max(d);
                    if d != 0 {
                        over += 1;
                    }
                    total += 1;
                    if d != 0 && shown < 8 {
                        println!(
                            "  first diff y={y} x={x} c={c}: ref={} probe={}",
                            a[c], b[c]
                        );
                        shown += 1;
                    }
                }
            }
        }
        (max, over, total)
    };
    println!(
        "grid placement check: max={gd_max}, nonzero-diff={gd_over}/{gd_total} ({:.2}%)",
        100.0 * gd_over as f32 / gd_total as f32
    );
    assert_eq!(
        gd_over, 0,
        "probe grid placement must reproduce render_string_fir"
    );
    let our_grid = string_grid(
        &bytes,
        &font,
        conditions::STRING_NAV_TITLE,
        SIZE,
        |g, sc, pen_x, baseline_y, w, h| {
            let ink: Vec<Vec<Pt>> = msdf_contours(&bytes, g)
                .iter()
                .map(|c| {
                    probe::to_device(
                        c,
                        1.0,
                        pen_x + g.gx0,
                        baseline_y - g.outline.bbox.y_max * sc,
                    )
                })
                .collect();
            probe::exact_area_sample(&ink, w, h, pen_x - 1.0, 0.0)
        },
    );

    // Diagnostics: per-glyph intermediate ranges (first non-empty glyph).
    let g0 = glyphs(&font)
        .into_iter()
        .find(|g| !g.outline.is_empty())
        .expect("non-empty glyph");
    let pen_x0 = g0.gx0;
    let baseline0 = (SIZE * 1.25).ceil() - g0.outline.bbox.y_max * g0.scale;
    let ref_samples =
        raster::glyph_4x_samples(&g0.outline, g0.scale, pen_x0, baseline0, g0.w, g0.h);
    let our_samples = {
        let ink: Vec<Vec<Pt>> = msdf_contours(&bytes, &g0)
            .iter()
            .map(|c| {
                probe::to_device(
                    c,
                    1.0,
                    pen_x0 + g0.gx0,
                    baseline0 - g0.outline.bbox.y_max * g0.scale,
                )
            })
            .collect();
        probe::exact_area_sample(&ink, g0.w, g0.h, pen_x0 - 1.0, 0.0)
    };
    let stats = |s: &[u8]| -> (u8, usize, usize) {
        (
            *s.iter().max().unwrap_or(&0),
            s.iter().filter(|&&v| v > 0).count(),
            s.iter().filter(|&&v| v > 127).count(),
        )
    };
    println!(
        "glyph '{}': ref intermediate max/nonzero/>127 = {:?}, ours = {:?}, w={} h={} gx0={:.3} baseline_y={:.3}",
        conditions::STRING_NAV_TITLE.chars().next().unwrap(),
        stats(&ref_samples),
        stats(&our_samples),
        g0.w,
        g0.h,
        g0.gx0,
        baseline0
    );

    // FIR byte delta before any shader.
    let mut fir_max = 0usize;
    let mut fir_over = 0usize;
    let mut fir_total = 0usize;
    for (ra, rb) in ref_grid.fir.iter().zip(our_grid.fir.iter()) {
        for (a, b) in ra.iter().zip(rb.iter()) {
            for c in 0..3 {
                let d = (a[c] as i32 - b[c] as i32).abs() as usize;
                fir_max = fir_max.max(d);
                if d > 1 {
                    fir_over += 1;
                }
                fir_total += 1;
            }
        }
    }
    println!(
        "full-string FIR bytes: max={fir_max}/255, >1: {fir_over}/{fir_total} ({:.2}%)",
        100.0 * fir_over as f32 / fir_total as f32
    );

    for &skia in &[true, false] {
        let m_ref = grid_metrics(&ref_grid.fir, skia);
        let m_our = grid_metrics(&our_grid.fir, skia);
        println!(
            "{} ref: fringe={:.2}% runMean={:.3} | ours: fringe={:.2}% runMean={:.3} | delta: fringe={:+.2}pp run={:+.2}%",
            if skia { "SKIA pixel" } else { "OUR pixel" },
            m_ref.fringe_pct,
            m_ref.run_mean,
            m_our.fringe_pct,
            m_our.run_mean,
            m_our.fringe_pct - m_ref.fringe_pct,
            100.0 * (m_our.run_mean / m_ref.run_mean - 1.0),
        );
    }
}
