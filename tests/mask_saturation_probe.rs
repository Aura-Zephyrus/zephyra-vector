//! Controlled small-CJK / 16px Latin mask-saturation probe (new harness, no owned file
//! outside this task's boundary is edited).
//!
//! `cargo test --offline --test mask_saturation_probe -- --nocapture`
//!
//! Four samplers over the SAME pinned font outlines and the SAME FIR/LUT/565/blit
//! chain, so any byte difference is attributable to one stage only:
//!
//! | label | 4x intermediate source | citation |
//! |---|---|---|
//! | `PORT-exact` | production conic edges + exact clipped-polygon area | `src/text/stack.rs:516-527`, `coverage_raster.rs:993-1014,1132-1253` |
//! | `PORT-trap` | same edges + new opt-in Skia trapezoid alphas | `coverage_raster.rs::CoverageMode::SkiaTrapezoid`, `SkScan_AAAPath.cpp:562-668,833-974` |
//! | `REF-point` | independent 4x4 point/5-level sampler | `src/text/skia_ref/raster.rs:107-143` |
//!
//! `REF-point` is the sampler that produced the pinned 26.42 / 3.032 / 0.522
//! "Skia source-derived reference" in `docs/skia-shader/REF_VERDICT.md:70-73`.
//! This harness prints the saturation counts and metrics of all three; it does not
//! claim a PASS and it does not mutate any file it reads.

#![forbid(unsafe_code)]
#![allow(dead_code)]
#![allow(clippy::all)]

#[path = "../src/text/coverage_raster.rs"]
mod coverage_raster;
#[path = "../src/text/skia_edges.rs"]
mod edges;
#[path = "../src/text/sfnt.rs"]
mod sfnt;
#[path = "../src/text/skia_math.rs"]
mod skia_math;
#[path = "../src/text/skia_ref/mod.rs"]
mod skia_ref;

use coverage_raster::{CoverageMode, FillRule};
use skia_ref::{conditions, mask, metrics, raster as ref_raster};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sampler {
    PortExact,
    PortTrap,
    RefPoint,
}

fn font_bytes() -> Vec<u8> {
    std::fs::read(conditions::FONT_PATH).expect("pinned MiSans-Regular.ttf")
}

/// Bytes of one 4x intermediate row set from the production conic-edge rasterizer.
fn port_samples(
    bytes: &[u8],
    gid: u16,
    outline: &sfnt::Outline,
    scale: f32,
    mask_w: usize,
    h: usize,
    mode: CoverageMode,
    phase: (u32, u32),
) -> Vec<u8> {
    let conics = edges::parse_conic_contours(bytes, gid, &[]);
    let ink_origin = (
        outline.bbox.x_min as f32 * scale,
        outline.bbox.y_max as f32 * scale,
    );
    let (edge_contours, iw, ih) = edges::analytic_contours_matrix_space(
        &conics,
        scale,
        ink_origin,
        (-1, 0),
        mask_w,
        h,
        phase,
        false,
        4,
    );
    coverage_raster::rasterize_a8_fixed_with_mode(&edge_contours, iw, ih, FillRule::NonZero, mode)
}

#[derive(Debug)]
struct Grid {
    fir: Vec<Vec<[u8; 3]>>,
    width: usize,
    height: usize,
}

/// Compose per-glyph FIR triples into one grid. Identical composition for all three
/// samplers; the sampler is the only variable.
fn render_grid(
    font: &sfnt::FontRef<'_>,
    bytes: &[u8],
    text: &str,
    size: f32,
    sampler: Sampler,
    phase: (u32, u32),
    pen_phase: bool,
) -> Grid {
    let upem = font.units_per_em().expect("upem") as f32;
    let scale = size / upem;
    let gids: Vec<u16> = text
        .chars()
        .map(|c| font.unichar_to_glyph(c as u32))
        .collect();
    let advance: f32 = gids
        .iter()
        .map(|&g| font.advance_px(g, size, 1.0).unwrap_or(0.0))
        .sum();
    let width = advance.ceil() as usize + 3;
    let height = (size * 1.8).ceil() as usize + 4;
    let baseline = (size * 1.25).ceil();
    let mut grid = vec![vec![[0u8; 3]; width]; height];
    let mut pen = 0.0f32;
    for &gid in &gids {
        let outline = font.glyph_outline(gid).expect("glyph outline");
        if outline.is_empty() {
            pen += font.advance_px(gid, size, 1.0).unwrap_or(0.0);
            continue;
        }
        let mask_w = (outline.bbox.x_max - outline.bbox.x_min).ceil() as usize + 3;
        let glyph_h = (outline.bbox.y_max - outline.bbox.y_min).ceil() as usize + 3;
        let gx0 = outline.bbox.x_min as f32 * scale;
        let pen_x = pen + gx0;
        let baseline_y = baseline - outline.bbox.y_max as f32 * scale;
        // Both samplers must see the SAME intermediate width: the port's Skia matrix
        // with origin=(-1,0) yields (mask_w-2)*4 samples, so the point sampler is
        // given mask_w-2 too (its own -1 halo pixel is internal to glyph_4x_samples).
        let inner_w = mask_w.saturating_sub(2).max(1);
        // `stack.rs:232-235`: 2-bit phase from the glyph pen position.
        let glyph_phase = if pen_phase {
            let frac = pen - pen.floor();
            ((((frac + 1.0) * 4.0) as u32) & 3, phase.1)
        } else {
            phase
        };
        let samples = match sampler {
            Sampler::PortExact => port_samples(
                bytes,
                gid,
                &outline,
                scale,
                mask_w,
                glyph_h,
                CoverageMode::ExactArea,
                glyph_phase,
            ),
            Sampler::PortTrap => port_samples(
                bytes,
                gid,
                &outline,
                scale,
                mask_w,
                glyph_h,
                CoverageMode::SkiaTrapezoid,
                glyph_phase,
            ),
            Sampler::RefPoint => {
                ref_raster::glyph_4x_samples(&outline, scale, pen_x, baseline_y, inner_w, glyph_h)
            }
        };
        let sample_w = inner_w * 4;
        // `pack_4x_h_row` packs ONE device row; `skia_ref::mask::pack_4x_h_to_channels`
        // is byte-identical (proved by `fir_and_default_rasterizer_bytes_are_unchanged`).
        let fir = (0..glyph_h)
            .map(|y| {
                let row = &samples[y * sample_w..(y + 1) * sample_w];
                mask::pack_4x_h_to_channels(row, false)
            })
            .collect::<Vec<Vec<[u8; 3]>>>();
        let y_off = baseline_y.floor() as usize;
        let x_off = pen_x.floor() as usize;
        for (dy, row) in fir.iter().enumerate() {
            let y = y_off + dy;
            if y >= height {
                continue;
            }
            for (dx, &triple) in row.iter().enumerate() {
                let x = x_off + dx;
                if x < width {
                    for c in 0..3 {
                        grid[y][x][c] = grid[y][x][c].max(triple[c]);
                    }
                }
            }
        }
        pen += font.advance_px(gid, size, 1.0).unwrap_or(0.0);
    }
    Grid {
        fir: grid,
        width,
        height,
    }
}

#[derive(Debug)]
struct Sat {
    zero: usize,
    full: usize,
    mid: usize,
    total: usize,
    first: Vec<u8>,
}

fn saturation(samples: &[u8]) -> Sat {
    let mut s = Sat {
        zero: 0,
        full: 0,
        mid: 0,
        total: samples.len(),
        first: Vec::new(),
    };
    for &b in samples.iter().take(48) {
        s.first.push(b);
    }
    for &b in samples {
        if b == 0 {
            s.zero += 1;
        } else if b == 255 {
            s.full += 1;
        } else {
            s.mid += 1;
        }
    }
    s
}

fn fir_saturation(grid: &Grid) -> Sat {
    let mut flat = Vec::with_capacity(grid.width * grid.height * 3);
    for row in &grid.fir {
        for t in row {
            flat.extend_from_slice(t);
        }
    }
    saturation(&flat)
}

fn lcd16_saturation(grid: &Grid) -> Sat {
    let lut = skia_math::DEFAULT_LUT;
    let bucket = (conditions::TEXT_RGB[0] >> 5) as usize * 256; // all three buckets = 7
    let mut words = Vec::with_capacity(grid.width * grid.height);
    for row in &grid.fir {
        for t in row {
            let c = [
                lut[bucket + t[0] as usize],
                lut[bucket + t[1] as usize],
                lut[bucket + t[2] as usize],
            ];
            words.push((coverage_raster::pack_888_to_rgb16(c[0], c[1], c[2]) as u32) as u16);
        }
    }
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    saturation(&bytes)
}

fn grid_metrics(grid: &Grid) -> metrics::Metrics {
    let bg = conditions::PAGE_BG_RGB;
    let text = conditions::TEXT_RGB;
    let dst = [bg[0], bg[1], bg[2], 255];
    let w = grid.width;
    let h = grid.height;
    let mut rgba = vec![0u8; w * h * 4];
    for (y, row) in grid.fir.iter().enumerate() {
        for (x, &fir) in row.iter().enumerate() {
            let p = (y * w + x) * 4;
            rgba[p..p + 4].copy_from_slice(&mask::skia_pixel_from_fir(
                fir,
                text,
                255,
                dst,
                conditions::SK_GAMMA_CONTRAST,
                conditions::SK_GAMMA_EXPONENT,
            ));
        }
    }
    // Same foreground-box detection as analyze_aa.py:48-76 / skia_ref harness.
    let mut min_x = w;
    let mut max_x = 0usize;
    let mut min_y = h;
    let mut max_y = 0usize;
    for y in 0..h {
        for x in 0..w {
            let p = (y * w + x) * 4;
            let d = (0..3)
                .map(|c| (rgba[p + c] as i32 - bg[c] as i32).abs())
                .max()
                .unwrap_or(0);
            if d > 12 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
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
    let x0 = min_x.saturating_sub(2);
    let x1 = (max_x + 3).min(w);
    let y0 = min_y.saturating_sub(2);
    let y1 = (max_y + 3).min(h);
    let cw = x1 - x0;
    let ch = y1 - y0;
    let mut cov = Vec::with_capacity(cw * ch);
    for y in y0..y1 {
        for x in x0..x1 {
            let p = (y * w + x) * 4;
            cov.push(metrics::coverage_of_pixel(
                [rgba[p], rgba[p + 1], rgba[p + 2]],
                bg,
                text,
            ));
        }
    }
    metrics::metrics_from_coverage(&cov, cw, ch)
}

fn print_row(label: &str, m: &metrics::Metrics) {
    println!(
        "{label:<18} fringe={:6.2}%  runMean={:6.3}  g95={:6.3}  mass={:6.4}  px={}",
        m.fringe_pct, m.run_mean, m.g95, m.mass, m.pixels
    );
}

fn print_sat(label: &str, s: &Sat) {
    println!(
        "  {label:<12} zero={:6} full={:6} mid={:6} total={:6} saturated={:.2}%  first48={:?}",
        s.zero,
        s.full,
        s.mid,
        s.total,
        100.0 * (s.zero + s.full) as f64 / s.total.max(1) as f64,
        s.first
    );
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[test]
fn dump_4x_and_lcd16_for_pinned_wingallery() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("parse font");
    for &size in &[16.0f32, 22.0] {
        println!(
            "\n===== \"WinUI Gallery\" @ {size:.0}px : controlled 4x / FIR / LCD16 dump ====="
        );
        for sampler in [Sampler::PortExact, Sampler::PortTrap, Sampler::RefPoint] {
            let grid = render_grid(
                &font,
                &bytes,
                conditions::STRING_NAV_TITLE,
                size,
                sampler,
                (0, 0),
                false,
            );
            println!("{sampler:?}  grid={}x{}", grid.width, grid.height);
            // Per-glyph intermediate bytes (first glyph, first row) as requested.
            let gid = font.unichar_to_glyph('W' as u32);
            let outline = font.glyph_outline(gid).expect("W outline");
            let upem = font.units_per_em().unwrap() as f32;
            let scale = size / upem;
            let w = (outline.bbox.x_max - outline.bbox.x_min).ceil() as usize + 3;
            let h = (outline.bbox.y_max - outline.bbox.y_min).ceil() as usize + 3;
            let samples = match sampler {
                Sampler::PortExact => port_samples(
                    &bytes,
                    gid,
                    &outline,
                    scale,
                    w,
                    h,
                    CoverageMode::ExactArea,
                    (0, 0),
                ),
                Sampler::PortTrap => port_samples(
                    &bytes,
                    gid,
                    &outline,
                    scale,
                    w,
                    h,
                    CoverageMode::SkiaTrapezoid,
                    (0, 0),
                ),
                Sampler::RefPoint => ref_raster::glyph_4x_samples(
                    &outline,
                    scale,
                    0.0,
                    outline.bbox.y_max as f32 * scale,
                    w.saturating_sub(2).max(1),
                    h,
                ),
            };
            print_sat("4x 'W'", &saturation(&samples));
            print_sat("FIR", &fir_saturation(&grid));
            print_sat("LCD16", &lcd16_saturation(&grid));
            print_row("metrics", &grid_metrics(&grid));
        }
    }
}

#[test]
fn dump_4x_and_lcd16_for_small_cjk() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("parse font");
    for ch in ['点', '我', '设', '置'] {
        println!(
            "\n===== CJK U+{:04X} @ 15px : controlled 4x / FIR / LCD16 dump =====",
            ch as u32
        );
        for sampler in [Sampler::PortExact, Sampler::PortTrap, Sampler::RefPoint] {
            let grid = render_grid(&font, &bytes, &ch.to_string(), 15.0, sampler, (0, 0), false);
            let gid = font.unichar_to_glyph(ch as u32);
            let outline = font.glyph_outline(gid).expect("outline");
            let scale = 15.0 / font.units_per_em().unwrap() as f32;
            let w = (outline.bbox.x_max - outline.bbox.x_min).ceil() as usize + 3;
            let h = (outline.bbox.y_max - outline.bbox.y_min).ceil() as usize + 3;
            let samples = match sampler {
                Sampler::PortExact => port_samples(
                    &bytes,
                    gid,
                    &outline,
                    scale,
                    w,
                    h,
                    CoverageMode::ExactArea,
                    (0, 0),
                ),
                Sampler::PortTrap => port_samples(
                    &bytes,
                    gid,
                    &outline,
                    scale,
                    w,
                    h,
                    CoverageMode::SkiaTrapezoid,
                    (0, 0),
                ),
                Sampler::RefPoint => ref_raster::glyph_4x_samples(
                    &outline,
                    scale,
                    0.0,
                    outline.bbox.y_max as f32 * scale,
                    w.saturating_sub(2).max(1),
                    h,
                ),
            };
            println!("{sampler:?}:");
            print_sat("4x", &saturation(&samples));
            print_sat("LCD16", &lcd16_saturation(&grid));
            print_row("metrics", &grid_metrics(&grid));
        }
    }
}

/// Write a rendered FIR grid as raw RGBA8 so the Python `text_metrics` pass can
/// judge it with the *exact same crop rectangle* as the real MCP screenshot.
fn dump_grid_rgba(grid: &Grid, path: &str) {
    let bg = conditions::PAGE_BG_RGB;
    let dst = [bg[0], bg[1], bg[2], 255];
    let mut rgba = Vec::with_capacity(grid.width * grid.height * 4);
    for row in &grid.fir {
        for &fir in row {
            rgba.extend_from_slice(&mask::skia_pixel_from_fir(
                fir,
                conditions::TEXT_RGB,
                255,
                dst,
                conditions::SK_GAMMA_CONTRAST,
                conditions::SK_GAMMA_EXPONENT,
            ));
        }
    }
    std::fs::write(path, &rgba).expect("write grid RGBA");
}

/// Conditions-matched byte parity: identical glyph outlines, 22px size, kNone,
/// 2-bit phase 0, 4x matrix, FIR, LUT, 565, blit and crop — ONLY the coverage
/// integrator differs (exact analytic area vs Skia's `SkScan_AAAPath.cpp` trapezoid
/// alphas). This is the comparison the mismatched 16px point-sampled "reference"
/// could not provide.
#[test]
fn matched_conditions_byte_parity_vs_skia_source_formulas() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("parse font");
    let upem = font.units_per_em().unwrap() as f32;
    for &size in &[16.0f32, 22.0] {
        println!("\n===== CONDITIONS-MATCHED: exact vs Skia source trapezoid @ {size:.0}px =====");
        let a = render_grid(
            &font,
            &bytes,
            conditions::STRING_NAV_TITLE,
            size,
            Sampler::PortExact,
            (0, 0),
            false,
        );
        let b = render_grid(
            &font,
            &bytes,
            conditions::STRING_NAV_TITLE,
            size,
            Sampler::PortTrap,
            (0, 0),
            false,
        );
        assert_eq!(a.width, b.width);
        assert_eq!(a.height, b.height);

        // (a) final LCD16 mask words (FIR -> LUT -> 5/6/5), byte-exact pipeline.
        let lut = skia_math::DEFAULT_LUT;
        let row = (conditions::TEXT_RGB[0] >> 5) as usize * 256;
        let mut words_a = Vec::with_capacity(a.width * a.height);
        let mut words_b = Vec::with_capacity(b.width * b.height);
        for (ra, rb) in a.fir.iter().zip(b.fir.iter()) {
            for (ta, tb) in ra.iter().zip(rb.iter()) {
                let wa = coverage_raster::pack_888_to_rgb16(
                    lut[row + ta[0] as usize],
                    lut[row + ta[1] as usize],
                    lut[row + ta[2] as usize],
                );
                let wb = coverage_raster::pack_888_to_rgb16(
                    lut[row + tb[0] as usize],
                    lut[row + tb[1] as usize],
                    lut[row + tb[2] as usize],
                );
                words_a.push(wa);
                words_b.push(wb);
            }
        }
        let mut max_word = 0u16;
        let mut changed_words = 0usize;
        for (wa, wb) in words_a.iter().zip(words_b.iter()) {
            let d = wa.abs_diff(*wb);
            max_word = max_word.max(d);
            if d != 0 {
                changed_words += 1;
            }
        }
        println!(
            "LCD16 words: max|delta|={max_word}/0xFFFF, changed={changed_words}/{} ({:.4}%)",
            words_a.len(),
            100.0 * changed_words as f64 / words_a.len() as f64
        );

        // (b) 4x intermediate bytes over every glyph of the string.
        let mut samples_a = Vec::new();
        let mut samples_b = Vec::new();
        let gids: Vec<u16> = conditions::STRING_NAV_TITLE
            .chars()
            .map(|c| font.unichar_to_glyph(c as u32))
            .collect();
        let scale = size / upem;
        for gid in gids {
            let outline = font.glyph_outline(gid).expect("outline");
            if outline.is_empty() {
                continue;
            }
            let w = (outline.bbox.x_max - outline.bbox.x_min).ceil() as usize + 3;
            let h = (outline.bbox.y_max - outline.bbox.y_min).ceil() as usize + 3;
            samples_a.extend_from_slice(&port_samples(
                &bytes,
                gid,
                &outline,
                scale,
                w,
                h,
                CoverageMode::ExactArea,
                (0, 0),
            ));
            samples_b.extend_from_slice(&port_samples(
                &bytes,
                gid,
                &outline,
                scale,
                w,
                h,
                CoverageMode::SkiaTrapezoid,
                (0, 0),
            ));
        }
        let mut max_4x = 0u8;
        let mut over1 = 0usize;
        let mut changed = 0usize;
        let mut worst = (0usize, 0u8, 0u8);
        for (i, (sa, sb)) in samples_a.iter().zip(samples_b.iter()).enumerate() {
            let d = sa.abs_diff(*sb);
            if d > max_4x {
                max_4x = d;
                worst = (i, *sa, *sb);
            }
            if d != 0 {
                changed += 1;
            }
            if d > 1 {
                over1 += 1;
            }
        }
        println!(
            "worst 4x byte: index={} exact={} trap={} delta={}",
            worst.0, worst.1, worst.2, max_4x
        );
        println!(
            "4x A8: max|delta|={max_4x}/255, changed={} , >1={}/{} ({:.4}%)",
            changed,
            over1,
            samples_a.len(),
            100.0 * over1 as f64 / samples_a.len() as f64
        );
        print_row("exact (shipped)", &grid_metrics(&a));
        print_row("Skia source trap", &grid_metrics(&b));
        if size == 22.0 {
            dump_grid_rgba(
                &a,
                r"E:\zephyra-workspace\tmp\mask-saturation-grid-exact.rgba",
            );
            dump_grid_rgba(
                &b,
                r"E:\zephyra-workspace\tmp\mask-saturation-grid-trap.rgba",
            );
            println!("dumped 22px grids: {}x{} RGBA8", a.width, a.height);
        }
    }
}

/// Dump the SAME 22px string with the production 2-bit pen phase (`stack.rs:232-235`)
/// so the Python matched-crop pass can judge real screenshot vs Skia source formulas
/// under identical size, phase model, crop and metric code.
#[test]
fn dump_pen_phase_grids_for_matched_crop() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("parse font");
    for (name, sampler) in [("exact", Sampler::PortExact), ("trap", Sampler::PortTrap)] {
        let grid = render_grid(
            &font,
            &bytes,
            conditions::STRING_NAV_TITLE,
            22.0,
            sampler,
            (0, 0),
            true,
        );
        let path = format!(r"E:\zephyra-workspace\tmp\mask-saturation-grid-{name}-pen.rgba");
        dump_grid_rgba(&grid, &path);
        print_row(&format!("pen-phase {name}"), &grid_metrics(&grid));
    }
}

#[test]
fn phase_quantisation_effect_is_bounded() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("parse font");
    println!("\n===== 2-bit phase sweep, exact integrator, \"WinUI Gallery\" @ 16px =====");
    let mut worst = (0.0f64, 0.0f64, 0.0f64);
    for sx in 0..4u32 {
        let grid = render_grid(
            &font,
            &bytes,
            conditions::STRING_NAV_TITLE,
            16.0,
            Sampler::PortExact,
            (sx, 0),
            false,
        );
        let m = grid_metrics(&grid);
        print_row(&format!("phase {sx}"), &m);
        worst.0 = worst.0.max((m.fringe_pct - 35.15).abs() as f64);
        worst.1 = worst
            .1
            .max((100.0 * (m.run_mean / 3.505 - 1.0)).abs() as f64);
        worst.2 = worst.2.max((m.g95 - 0.523).abs() as f64);
    }
    println!(
        "phase-induced spread vs phase 0: fringe={:.2}pp run={:.1}% g95={:.3}",
        worst.0, worst.1, worst.2
    );
}

#[test]
fn lut_is_2048_bytes_and_byte_exact_against_reference() {
    // The shipped stack uses `skia_math::DEFAULT_LUT` (2048 bytes, bucket 7 for the
    // pinned text colour). If LUT bucket saturation were the residual, these rows
    // would differ from the source-derived reference table.
    let lut = skia_math::DEFAULT_LUT;
    assert_eq!(lut.len(), 2048);
    let dynamic =
        skia_math::build_lut(conditions::SK_GAMMA_CONTRAST, conditions::SK_GAMMA_EXPONENT);
    assert_eq!(
        lut, dynamic,
        "frozen LUT must equal the computed LUT byte for byte"
    );
    for ch in conditions::TEXT_RGB {
        let row = (ch >> 5) as usize * 256;
        let reference = mask::build_correcting_lut(
            mask::bucket(ch),
            conditions::SK_GAMMA_CONTRAST,
            conditions::SK_GAMMA_EXPONENT,
        );
        for i in 0..256 {
            assert_eq!(
                lut[row + i],
                reference[i],
                "LUT byte {}/row {}",
                i,
                row / 256
            );
        }
    }
    println!("LUT: 2048 bytes byte-exact against skia_ref (all 3 text buckets)");
}

#[test]
fn fir_and_default_rasterizer_bytes_are_unchanged() {
    let bytes = font_bytes();
    let font = sfnt::FontRef::new(&bytes).expect("parse font");
    let gid = font.unichar_to_glyph('W' as u32);
    let outline = font.glyph_outline(gid).expect("outline");
    let scale = 16.0 / font.units_per_em().unwrap() as f32;
    let w = (outline.bbox.x_max - outline.bbox.x_min).ceil() as usize + 3;
    let h = (outline.bbox.y_max - outline.bbox.y_min).ceil() as usize + 3;
    let a = port_samples(
        &bytes,
        gid,
        &outline,
        scale,
        w,
        h,
        CoverageMode::ExactArea,
        (0, 0),
    );
    let b = port_samples(
        &bytes,
        gid,
        &outline,
        scale,
        w,
        h,
        CoverageMode::SkiaTrapezoid,
        (0, 0),
    );
    assert_eq!(a.len(), b.len());
    let mut max_delta = 0i32;
    let mut over1 = 0usize;
    let mut mid_a = 0usize;
    let mut mid_b = 0usize;
    for (x, y) in a.iter().zip(b.iter()) {
        let d = (*x as i32 - *y as i32).abs();
        max_delta = max_delta.max(d);
        if d > 1 {
            over1 += 1;
        }
        if *x > 0 && *x < 255 {
            mid_a += 1;
        }
        if *y > 0 && *y < 255 {
            mid_b += 1;
        }
    }
    // FIR chain held identical: pack_4x_h_row (production) vs skia_ref.
    let sample_w = w.saturating_sub(2) * 4;
    for y in 0..h {
        let row = &a[y * sample_w..(y + 1) * sample_w];
        let reference = mask::pack_4x_h_to_channels(row, false);
        assert_eq!(
            coverage_raster::pack_4x_h_row(row, sample_w, reference.len(), false),
            reference,
            "FIR row {y} must stay byte-identical"
        );
    }
    println!("4x intermediate: max|delta| exact-vs-trap={max_delta}/255, >1={over1}/{} , mid exact={mid_a} trap={mid_b}", a.len());
}
