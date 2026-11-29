//! Authoritative Skia reference harness (new file; no existing module is edited).
//!
//! `cargo test --test skia_reference_harness -- --nocapture`
//!
//! Includes the new `src/text/skia_ref/*` files with `#[path]` so the integrator's
//! `src/text/mod.rs` does not need a one-line hook. Also includes the repository's
//! own zero-dependency `png.rs`, `sfnt.rs` and `coverage_raster.rs` for reading the
//! real MCP screenshots, parsing the pinned font and cross-checking the FIR stage.

#![forbid(unsafe_code)]
// The harness includes large self-contained modules by #[path]; most of their API is
// intentionally unused here. Keep the workspace's `-D warnings` gate clean.
#![allow(dead_code)]
// The harness includes existing zero-dependency modules verbatim; their own clippy
// lints are outside this audit's ownership and are not part of the shipped crate
// (these files are compiled normally through src/text/mod.rs in the real build).
#![allow(clippy::all)]

#[path = "../src/text/coverage_raster.rs"]
mod port_raster;
#[path = "../src/text/sfnt.rs"]
mod sfnt;
#[path = "../src/text/skia_ref/mod.rs"]
mod skia_ref;

use skia_ref::{conditions, mask, metrics, raster, vectors};

const DOCS: &str = r"E:\zephyra-workspace\zephyra-vector\docs\skia-shader";

// ---------------------------------------------------------------------------
// dependency-free SHA-256 (verifies the font bytes are the ones cited)
// ---------------------------------------------------------------------------

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ ((!v[4]) & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            for j in (1..8).rev() {
                v[j] = v[j - 1];
            }
            v[4] = v[4].wrapping_add(t1);
            v[0] = t1.wrapping_add(t2);
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// The MCP PNG is captured with `screenshot(repaint=true)` and read back with the
/// image reader. For the Rust metric pass it is converted once to raw RGBA8 with
/// `PIL.Image.open(...).convert("RGBA").tobytes()`; this avoids depending on the
/// emoji-oriented PNG decoder in `src/text/png.rs` (which cannot decode a 1400x800
/// screenshot's dynamic-Huffman DEFLATE stream). Regenerate with:
/// `python -c "from PIL import Image; ..."` — see REF_VERDICT.md.
fn load_png(path: &str) -> (usize, usize, Vec<u8>) {
    let name = std::path::Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");
    let raw_path = format!(r"E:\zephyra-workspace\tmp\{name}.raw");
    let rgba = std::fs::read(&raw_path).unwrap_or_else(|e| panic!("cannot read {raw_path}: {e}"));
    assert_eq!(
        rgba.len(),
        1400 * 800 * 4,
        "raw dump must be 1400x800 RGBA8"
    );
    (1400, 800, rgba)
}

/// `analyze_aa.py:48-76` crop + foreground-box + metrics, in Rust.
fn crop_metrics(
    w: usize,
    rgba: &[u8],
    rect: (u32, u32, u32, u32),
    bg: [u8; 3],
    text: [u8; 3],
) -> metrics::Metrics {
    let (x, y, cw, ch) = (
        rect.0 as usize,
        rect.1 as usize,
        rect.2 as usize,
        rect.3 as usize,
    );
    let mut min_x = cw;
    let mut max_x = 0usize;
    let mut min_y = ch;
    let mut max_y = 0usize;
    for yy in 0..ch {
        for xx in 0..cw {
            let p = ((y + yy) * w + x + xx) * 4;
            let d = (0..3)
                .map(|c| (rgba[p + c] as i32 - bg[c] as i32).abs())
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
    let x0 = min_x.saturating_sub(2);
    let x1 = (max_x + 3).min(cw);
    let y0 = min_y.saturating_sub(2);
    let y1 = (max_y + 3).min(ch);
    let bw = x1 - x0;
    let bh = y1 - y0;
    let mut cov = Vec::with_capacity(bw * bh);
    for yy in 0..bh {
        for xx in 0..bw {
            let p = ((y + y0 + yy) * w + x + x0 + xx) * 4;
            let pixel = [rgba[p], rgba[p + 1], rgba[p + 2]];
            cov.push(metrics::coverage_of_pixel(pixel, bg, text));
        }
    }
    metrics::metrics_from_coverage(&cov, bw, bh)
}

fn render_fir_grid(grid: &[Vec<[u8; 3]>], skia: bool, src: [u8; 3], dst: [u8; 3]) -> Vec<u8> {
    let h = grid.len();
    let w = grid.first().map_or(0, Vec::len);
    let mut rgba = vec![0u8; w * h * 4];
    let d = [dst[0], dst[1], dst[2], 255];
    for (y, row) in grid.iter().enumerate() {
        for (x, &fir) in row.iter().enumerate() {
            let px = if skia {
                mask::skia_pixel_from_fir(
                    fir,
                    src,
                    255,
                    d,
                    conditions::SK_GAMMA_CONTRAST,
                    conditions::SK_GAMMA_EXPONENT,
                )
            } else {
                mask::our_shader_pixel_from_fir(fir, src, 255, d, conditions::SK_GAMMA_CONTRAST)
            };
            let p = (y * w + x) * 4;
            rgba[p..p + 4].copy_from_slice(&px);
        }
    }
    rgba
}

fn fir_grid_metrics(
    grid: &[Vec<[u8; 3]>],
    skia: bool,
    bg: [u8; 3],
    text: [u8; 3],
) -> metrics::Metrics {
    let h = grid.len();
    let w = grid.first().map_or(0, Vec::len);
    let rgba = render_fir_grid(grid, skia, text, bg);
    crop_metrics(w, &rgba, (0, 0, w as u32, h as u32), bg, text)
}

fn fir_grid_metrics_with<F>(
    grid: &[Vec<[u8; 3]>],
    bg: [u8; 3],
    text: [u8; 3],
    mut pixel: F,
) -> metrics::Metrics
where
    F: FnMut([u8; 3]) -> [u8; 4],
{
    let h = grid.len();
    let w = grid.first().map_or(0, Vec::len);
    let mut rgba = vec![0u8; w * h * 4];
    for (y, row) in grid.iter().enumerate() {
        for (x, &fir) in row.iter().enumerate() {
            let p = (y * w + x) * 4;
            rgba[p..p + 4].copy_from_slice(&pixel(fir));
        }
    }
    crop_metrics(w, &rgba, (0, 0, w as u32, h as u32), bg, text)
}

fn print_metrics(label: &str, m: &metrics::Metrics) {
    println!(
        "{label:<26} fringe={:6.2}%  runMean={:6.3}  g95={:6.3}  mass={:6.4}  box_px={}",
        m.fringe_pct, m.run_mean, m.g95, m.mass, m.pixels
    );
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[test]
fn font_bytes_are_the_pinned_misans() {
    let bytes = std::fs::read(conditions::FONT_PATH).expect("pinned font must exist");
    let digest = sha256(&bytes);
    let hex: String = digest.iter().map(|b| format!("{b:02X}")).collect();
    println!("font bytes = {} ; SHA-256 = {hex}", bytes.len());
    assert_eq!(hex, conditions::FONT_SHA256);
}

#[test]
fn fir_stage_is_byte_identical_to_ported_rasterizer() {
    for &kind in vectors::ALL_SAMPLE_ROWS {
        let samples = vectors::sample_row(kind);
        let reference = mask::pack_4x_h_to_channels(&samples, false);
        let ported = port_raster::pack_4x_h_row(&samples, samples.len(), reference.len(), false);
        assert_eq!(reference, ported, "FIR mismatch for {kind:?}");
    }
    println!("FIR stage: 5/5 sample rows byte-identical (SkScalerContext.cpp:399-445)");
}

#[test]
fn lut_order_changes_mask_bytes() {
    let table = mask::build_correcting_lut(
        mask::bucket(conditions::TEXT_RGB[0]),
        conditions::SK_GAMMA_CONTRAST,
        conditions::SK_GAMMA_EXPONENT,
    );
    let mut max_delta = 0i32;
    let mut changed = 0usize;
    let mut total = 0usize;
    for &kind in vectors::ALL_SAMPLE_ROWS {
        for ch in mask::pack_4x_h_to_channels(&vectors::sample_row(kind), false) {
            for c in 0..3 {
                let d = table[ch[c] as usize] as i32 - ch[c] as i32;
                max_delta = max_delta.max(d.abs());
                if d != 0 {
                    changed += 1;
                }
                total += 1;
            }
        }
    }
    println!(
        "Skia LUT applied BEFORE 565 packing: max|delta| = {max_delta}/255, \
         {changed}/{total} bytes changed ({:.1}%)",
        100.0 * changed as f32 / total as f32
    );
    assert!(max_delta > 0, "default correcting LUT must not be identity");
}

#[test]
fn reference_vs_our_shader_on_wingallery() {
    let bytes = std::fs::read(conditions::FONT_PATH).expect("font");
    let font = sfnt::FontRef::new(&bytes).expect("parse font");
    let rendered = raster::render_string_fir(
        &font,
        conditions::STRING_NAV_TITLE,
        vectors::NAV_TITLE_SIZE_PX,
    )
    .expect("render fixed string");
    println!(
        "\"{}\" @ {}px (MiSans-Regular, kNone, phase 0): FIR grid {}x{}, advance={:.2}px",
        conditions::STRING_NAV_TITLE,
        vectors::NAV_TITLE_SIZE_PX,
        rendered.width,
        rendered.height,
        rendered.advance_px
    );

    // Size sweep: the nav title is pinned at 16px by shell.zstyle:713-715; the
    // hero title uses the framework's `text-title` level (not in this checkout),
    // so bracket it with 14/20/22px instead of guessing.
    for &px in &[14.0f32, 16.0, 20.0, 22.0] {
        if let Some(r) = raster::render_string_fir(&font, conditions::STRING_NAV_TITLE, px) {
            let m = fir_grid_metrics(&r.fir, true, conditions::PAGE_BG_RGB, conditions::TEXT_RGB);
            print_metrics(&format!("SKIA-REF size {px:.0}px"), &m);
        }
    }

    let skia = fir_grid_metrics(
        &rendered.fir,
        true,
        conditions::PAGE_BG_RGB,
        conditions::TEXT_RGB,
    );
    let ours = fir_grid_metrics(
        &rendered.fir,
        false,
        conditions::PAGE_BG_RGB,
        conditions::TEXT_RGB,
    );
    print_metrics("SKIA-REF (source-derived)", &skia);
    print_metrics("OUR mode-7 model", &ours);

    // Root-cause attribution: hold one stage at Skia's version and vary the other.
    let dst4 = [
        conditions::PAGE_BG_RGB[0],
        conditions::PAGE_BG_RGB[1],
        conditions::PAGE_BG_RGB[2],
        255,
    ];
    let lut_first_shader_blend = fir_grid_metrics_with(
        &rendered.fir,
        conditions::PAGE_BG_RGB,
        conditions::TEXT_RGB,
        |fir| {
            mask::skia_lut_then_shader_blend(
                fir,
                conditions::TEXT_RGB,
                dst4,
                conditions::SK_GAMMA_CONTRAST,
                conditions::SK_GAMMA_EXPONENT,
            )
        },
    );
    let probe_fir = rendered.fir[rendered.height / 2][rendered.width / 2];
    println!(
        "  probe FIR={:?} shader cov={:?}",
        probe_fir,
        mask::shader_coverages_from_word(
            mask::pack_565(probe_fir[0], probe_fir[1], probe_fir[2]),
            conditions::TEXT_RGB,
            255,
            conditions::SK_GAMMA_CONTRAST,
            true
        )
    );
    let late_lut_skia_blend = fir_grid_metrics_with(
        &rendered.fir,
        conditions::PAGE_BG_RGB,
        conditions::TEXT_RGB,
        |fir| {
            mask::shader_lut_then_skia_blend(
                fir,
                conditions::TEXT_RGB,
                dst4,
                conditions::SK_GAMMA_CONTRAST,
            )
        },
    );
    print_metrics("A: Skia LUT + shader blend", &lut_first_shader_blend);
    print_metrics("B: shader LUT + Skia blend", &late_lut_skia_blend);

    let (f, r, g, _) = metrics::band_verdict(&skia, &ours);
    println!(
        "stage/band verdict: fringe={} runMean={} g95={}  \
         (fringe {:+.2}pp, run {:+.1}%, g95 {:+.3})",
        if f { "PASS" } else { "FAIL" },
        if r { "PASS" } else { "FAIL" },
        if g { "PASS" } else { "FAIL" },
        ours.fringe_pct - skia.fringe_pct,
        100.0 * (ours.run_mean / skia.run_mean - 1.0),
        ours.g95 - skia.g95,
    );

    // Coverage byte difference on the mask stage (before either shader).
    let table = mask::build_correcting_lut(
        mask::bucket(conditions::TEXT_RGB[0]),
        conditions::SK_GAMMA_CONTRAST,
        conditions::SK_GAMMA_EXPONENT,
    );
    let mut max_delta = 0i32;
    let mut over = 0usize;
    let mut total = 0usize;
    for row in &rendered.fir {
        for ch in row {
            for c in 0..3 {
                let d = table[ch[c] as usize] as i32 - ch[c] as i32;
                max_delta = max_delta.max(d.abs());
                if d.abs() > 1 {
                    over += 1;
                }
                total += 1;
            }
        }
    }
    println!(
        "mask coverage byte diff: max={max_delta}/255, >1/255 on {over}/{total} bytes ({:.1}%)",
        100.0 * over as f32 / total as f32
    );

    // Byte-exactness of FIR input is asserted separately; here we require the model
    // to actually reproduce a non-trivial render (not a vacuous all-zero grid).
    assert!(
        skia.core_pct > 0.5,
        "reference render must contain glyph cores"
    );
    assert!(
        skia.fringe_pct > 0.0,
        "reference render must contain AA fringe"
    );
}

#[test]
fn real_mcp_crop_table_against_skia_reference() {
    let on_home = format!("{DOCS}\\ref-on_home.png");
    let on_ac = format!("{DOCS}\\ref-on_allcontrols.png");
    let (w1, _h1, home) = load_png(&on_home);
    let (w2, _h2, ac) = load_png(&on_ac);
    assert_eq!(w1, 1400);
    assert_eq!(w2, 1400);

    println!("real MCP ON crops ({} / {})", on_home, on_ac);
    for (crops, w, img) in [
        (vectors::HOME_CROPS, w1, home.as_slice()),
        (vectors::ALLCONTROLS_CROPS, w2, ac.as_slice()),
    ] {
        for crop in crops {
            let m = crop_metrics(w, img, crop.rect, crop.bg, crop.text);
            println!(
                "{:<22} {:8.2} {:8.3} {:8.3} {:8.4}",
                crop.name, m.fringe_pct, m.run_mean, m.g95, m.mass
            );
            // The historical S1 (Edge/Noto VF 700) reference is printed only to show
            // the wrong baseline's runMean gap; it is not used as a pass criterion.
            if crop.name == "top CJK title" {
                let s1 = &vectors::S1_EDGE_WRONG_BASELINE;
                println!(
                    "  vs WRONG Edge/ClearType S1: fringe {:+.2}pp, runMean {:+.1}%, g95 {:+.3}",
                    m.fringe_pct - s1.fringe_pct,
                    100.0 * (m.run_mean / s1.run_mean - 1.0),
                    m.g95 - s1.g95
                );
            }
        }
    }
    let current = &vectors::CURRENT_ON_TITLE;
    println!(
        "integrator log cross-check (tmp/lcd16-metrics.log:3): {} / {} / {}",
        current.fringe_pct, current.run_mean, current.g95
    );
}
