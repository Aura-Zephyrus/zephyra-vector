//! Independent, dependency-free reconstruction of Skia's 4x horizontal A8
//! intermediate for hint-free (`kNone`) TrueType outlines.
//!
//! Source pins used here:
//! - `SkScalerContext.cpp:611-681` — 4x horizontal intermediate A8, translated by
//!   `-(bounds.left+1)` (`:635-639`), anti-aliased path fill (`:615-616,675-681`).
//! - `SkScalerContext.cpp:352-447` — FIR reconstruction (implemented in `mask.rs`).
//! - `SkFont.cpp:204-218,268-292` — advances accumulated in logical order.
//!
//! The SFNT parser is the repository's own pure-Rust `sfnt.rs`, included by the test
//! harness with `#[path]`; it is not called from the ported text stack.

use super::mask;
use crate::sfnt::{FontRef, Outline, OutlinePoint};

/// Flatten a TrueType contour into device-space points. Consecutive off-curve
/// control points are split by their implied on-curve midpoint; each quadratic is
/// subdivided (de Casteljau) until the chord error is below 0.02 px or 10 levels.
fn flatten_contour(
    points: &[OutlinePoint],
    scale: f32,
    pen_x: f32,
    baseline: f32,
) -> Vec<(f32, f32)> {
    let n = points.len();
    if n < 2 {
        return Vec::new();
    }
    let dev = |p: OutlinePoint| -> (f32, f32) { (p.x * scale + pen_x, baseline - p.y * scale) };
    let mid = |a: OutlinePoint, b: OutlinePoint| -> OutlinePoint {
        OutlinePoint {
            x: (a.x + b.x) * 0.5,
            y: (a.y + b.y) * 0.5,
            on_curve: true,
        }
    };
    let start_idx = points.iter().position(|p| p.on_curve).unwrap_or(0);
    let mut out = Vec::with_capacity(n * 12);
    for step in 0..n {
        let i = (start_idx + step) % n;
        let cur = points[i];
        if !cur.on_curve {
            continue;
        }
        let a = dev(cur);
        let j = (i + 1) % n;
        let next = points[j];
        if next.on_curve {
            out.push(a);
            continue;
        }
        let (ctrl_raw, end_raw) = if points[(j + 1) % n].on_curve {
            (next, points[(j + 1) % n])
        } else {
            (next, mid(next, points[(j + 1) % n]))
        };
        let c = dev(ctrl_raw);
        let b = dev(end_raw);
        flatten_quad(a, c, b, &mut out, 0);
    }
    out
}

fn flatten_quad(
    a: (f32, f32),
    c: (f32, f32),
    b: (f32, f32),
    out: &mut Vec<(f32, f32)>,
    depth: usize,
) {
    let m0 = ((a.0 + c.0) * 0.5, (a.1 + c.1) * 0.5);
    let m1 = ((c.0 + b.0) * 0.5, (c.1 + b.1) * 0.5);
    let mid = ((m0.0 + m1.0) * 0.5, (m0.1 + m1.1) * 0.5);
    let chord = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
    let err = (mid.0 - chord.0).abs() + (mid.1 - chord.1).abs();
    if depth >= 10 || err < 0.02 {
        out.push(a);
        out.push(mid);
        out.push(b);
        return;
    }
    flatten_quad(a, m0, mid, out, depth + 1);
    flatten_quad(mid, m1, b, out, depth + 1);
}

/// Nonzero-winding point-in-polygon test.
fn inside(segments: &[[(f32, f32); 2]], x: f32, y: f32) -> bool {
    let mut winding = 0i32;
    for &[a, b] in segments {
        if (a.1 <= y && b.1 > y) || (b.1 <= y && a.1 > y) {
            let t = (y - a.1) / (b.1 - a.1);
            let xi = a.0 + t * (b.0 - a.0);
            if x < xi {
                if b.1 > a.1 {
                    winding += 1;
                } else {
                    winding -= 1;
                }
            }
        }
    }
    winding != 0
}

/// One glyph's 4x intermediate A8 samples, in the layout used by
/// `mask::pack_4x_h_to_channels`: `height` rows of `4 * (mask_width)` bytes.
pub fn glyph_4x_samples(
    outline: &Outline,
    scale: f32,
    pen_x: f32,
    baseline: f32,
    mask_width: usize,
    height: usize,
) -> Vec<u8> {
    let mut segs: Vec<[(f32, f32); 2]> = Vec::new();
    for contour in &outline.contours {
        let pts = flatten_contour(&contour.points, scale, pen_x, baseline);
        for pair in pts.windows(2) {
            segs.push([pair[0], pair[1]]);
        }
        if pts.len() > 2 {
            segs.push([pts[pts.len() - 1], pts[0]]);
        }
    }
    let mut out = vec![0u8; height * mask_width * 4];
    for y in 0..height {
        for x in 0..mask_width {
            for k in 0..4usize {
                // SkScalerContext.cpp:635-639: sample j maps to device
                // x = glyph_left + (j+0.5)/4, with one halo pixel at each side.
                let sx = (x as f32 - 1.0) + (k as f32 + 0.5) / 4.0 + pen_x;
                let mut inside_count = 0u32;
                for v in 0..4u32 {
                    let sy = y as f32 + (v as f32 + 0.5) / 4.0;
                    if inside(&segs, sx, sy) {
                        inside_count += 1;
                    }
                }
                out[y * mask_width * 4 + x * 4 + k] = ((inside_count * 255 + 2) / 4) as u8;
            }
        }
    }
    out
}

/// FIR triples for one glyph (including the one-pixel halo).
pub fn glyph_fir(
    outline: &Outline,
    scale: f32,
    pen_x: f32,
    baseline: f32,
    mask_width: usize,
    height: usize,
) -> Vec<Vec<[u8; 3]>> {
    let samples = glyph_4x_samples(outline, scale, pen_x, baseline, mask_width, height);
    (0..height)
        .map(|y| {
            let row = &samples[y * mask_width * 4..(y + 1) * mask_width * 4];
            mask::pack_4x_h_to_channels(row, false)
        })
        .collect()
}

/// Reference FIR grid for a fixed Latin string, rendered at `size_px` with hinting
/// kNone, 2-bit phase 0 and integer pen positions (matching `stack.rs:490-495`).
pub struct StringFir {
    pub fir: Vec<Vec<[u8; 3]>>,
    pub width: usize,
    pub height: usize,
    pub advance_px: f32,
}

pub fn render_string_fir(font: &FontRef<'_>, text: &str, size_px: f32) -> Option<StringFir> {
    let upem = font.units_per_em().ok()? as f32;
    let scale = size_px / upem;
    let gids: Vec<u16> = text
        .chars()
        .map(|c| font.unichar_to_glyph(c as u32))
        .collect();
    let advance: f32 = gids
        .iter()
        .map(|&g| font.advance_px(g, size_px, 1.0).unwrap_or(0.0))
        .sum();
    let width = advance.ceil() as usize + 3;
    let height = (size_px * 1.8).ceil() as usize + 4;
    let baseline = (size_px * 1.25).ceil();
    let mut grid = vec![vec![[0u8; 3]; width]; height];
    let mut pen = 0.0f32;
    for &gid in &gids {
        let outline = font.glyph_outline(gid).ok()?;
        if outline.is_empty() {
            pen += font.advance_px(gid, size_px, 1.0).unwrap_or(0.0);
            continue;
        }
        let gx0 = outline.bbox.x_min * scale;
        let mask_width = (outline.bbox.x_max - outline.bbox.x_min).ceil() as usize + 3;
        let glyph_height = (outline.bbox.y_max - outline.bbox.y_min).ceil() as usize + 3;
        let pen_x = pen + gx0;
        let baseline_y = baseline - outline.bbox.y_max * scale;
        let fir = glyph_fir(&outline, scale, pen_x, baseline_y, mask_width, glyph_height);
        let y_off = baseline_y.floor() as usize;
        let x_off = (pen + gx0).floor() as usize;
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
        pen += font.advance_px(gid, size_px, 1.0).unwrap_or(0.0);
    }
    Some(StringFir {
        fir: grid,
        width,
        height,
        advance_px: advance,
    })
}
