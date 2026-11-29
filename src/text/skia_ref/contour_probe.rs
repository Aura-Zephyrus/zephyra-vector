//! Raster-input parity probe: controlled 4x A8 samplers over identical contours.
//!
//! This module is a **new helper** in the reference module. It never calls the ported
//! text stack; it exists only to attribute byte differences between the raster input
//! used by `src/text/stack.rs` + `src/text/coverage_raster.rs` and the independent
//! sampler in `src/text/skia_ref/raster.rs`.
//!
//! Citations (both sides):
//! - Our contour source: `src/text/msdf.rs:117-174` (min-aligned, y-down, `ttf_parser`
//!   callbacks) with quadratic subdivision `N=8` at `msdf.rs:66-79`; converted to 16.16
//!   at `src/text/stack.rs:635-647`; 4x matrix at `coverage_raster.rs:1222-1260`;
//!   exact cell-area coverage at `coverage_raster.rs:1045-1166,1168-1195`.
//! - Skia reference contour source: `src/text/skia_ref/raster.rs:19-84` (de Casteljau,
//!   chord error < 0.02 px / 10 levels), sampler at `raster.rs:86-143` (nonzero winding
//!   point-in-polygon, **four vertical subsamples averaged to 5 A8 levels**).
//! - Real Skia source (present on this machine): 4x matrix
//!   `E:\example\skia\src\core\SkScalerContext.cpp:611-681,635-639`; analytic AA alpha
//!   `SkScan_AAAPath.cpp:561-602` (`trapezoid_to_alpha`, `partial_triangle_to_alpha`,
//!   `fixed_to_alpha`), `:617-668` (`compute_alpha_above/below_line`), `:735-974`
//!   (`blit_aaa_trapezoid_row` / `blit_trapezoid_row`), `:97-99` (saturating add).
//!   **Correction to the handed-down evidence:** `SkScan_AAAPath.cpp` is NOT absent
//!   here — it is present and 71925 bytes. Its real coverage is *approximate*
//!   (`SkScan_AAAPath.cpp:576-579`: "Approximating..."), not exact shoelace area.
//!   `skia_trapezoid_sample` below is only a PARTIAL scalar transcription of those
//!   formulas (single-cell branch); it is a diagnostic upper bound on the
//!   analytic-formula effect, NOT a byte-exact Skia rasterizer.
//!
//! The probe is deliberately self-contained (no `super::` imports) so it can be
//! included with `#[path]` by any harness without touching another agent's file.

#![forbid(unsafe_code)]
#![allow(dead_code)] // source-transcribed helpers are kept for attribution even if unused

/// A device-space point in pixels, y down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

/// Input point in font units: `(x, y, on_curve)`. `y` is up (TrueType convention).
pub type FontPt = (f32, f32, bool);

/// One contour step in font units, y-down: a straight endpoint or a quadratic
/// `(start, control, end)`. Emitted in original traversal order, exactly like
/// `skia_ref/raster.rs:37-60` and `ttf_parser`'s `OutlineBuilder` callbacks.
enum Stroke {
    Line(Pt),
    Quad(Pt, Pt, Pt),
}

fn strokes(points: &[FontPt]) -> Vec<Stroke> {
    let n = points.len();
    if n < 2 {
        return Vec::new();
    }
    let dev = |p: FontPt| Pt {
        x: p.0,
        y: -p.1, // font units, y-down
    };
    let mid = |a: FontPt, b: FontPt| -> FontPt { ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5, true) };
    let start = points.iter().position(|p| p.2).unwrap_or(0);
    let mut out = Vec::new();
    for step in 0..n {
        let cur = points[(start + step) % n];
        if !cur.2 {
            continue;
        }
        let j = (start + step + 1) % n;
        let next = points[j];
        if next.2 {
            out.push(Stroke::Line(dev(cur)));
            continue;
        }
        let (ctrl, end) = if points[(j + 1) % n].2 {
            (next, points[(j + 1) % n])
        } else {
            (next, mid(next, points[(j + 1) % n]))
        };
        out.push(Stroke::Quad(dev(cur), dev(ctrl), dev(end)));
    }
    out
}

/// Flatten with the Skia-reference rule (`skia_ref/raster.rs:64-84`): recursive
/// de Casteljau until chord error < 0.02 **device px** or 10 levels; each leaf
/// emits `a, mid, b`. Points are returned already scaled (font units x `scale`).
pub fn flatten_ref(points: &[FontPt], scale: f32) -> Vec<Pt> {
    let mut out = Vec::new();
    for s in strokes(points) {
        match s {
            Stroke::Line(p) => out.push(Pt {
                x: p.x * scale,
                y: p.y * scale,
            }),
            Stroke::Quad(a, c, b) => leaf(
                Pt {
                    x: a.x * scale,
                    y: a.y * scale,
                },
                Pt {
                    x: c.x * scale,
                    y: c.y * scale,
                },
                Pt {
                    x: b.x * scale,
                    y: b.y * scale,
                },
                &mut out,
                0,
            ),
        }
    }
    out
}

fn leaf(a: Pt, c: Pt, b: Pt, out: &mut Vec<Pt>, depth: usize) {
    let m0 = Pt {
        x: (a.x + c.x) * 0.5,
        y: (a.y + c.y) * 0.5,
    };
    let m1 = Pt {
        x: (c.x + b.x) * 0.5,
        y: (c.y + b.y) * 0.5,
    };
    let m = Pt {
        x: (m0.x + m1.x) * 0.5,
        y: (m0.y + m1.y) * 0.5,
    };
    let chord = Pt {
        x: (a.x + b.x) * 0.5,
        y: (a.y + b.y) * 0.5,
    };
    let err = (m.x - chord.x).abs() + (m.y - chord.y).abs();
    if depth >= 10 || err < 0.02 {
        out.push(a);
        out.push(m);
        out.push(b);
        return;
    }
    leaf(a, m0, m, out, depth + 1);
    leaf(m, m1, b, out, depth + 1);
}

/// Flatten with our contour-source rule (`msdf.rs:66-79`): exactly 8 uniform
/// de Casteljau steps per quadratic (the `ttf_parser` `quad_to` callback subdivides
/// each quad into `N=8` points, in addition to its own implied-midpoint splitting).
pub fn flatten_ours(points: &[FontPt], scale: f32) -> Vec<Pt> {
    let mut out = Vec::new();
    for s in strokes(points) {
        match s {
            Stroke::Line(p) => out.push(Pt {
                x: p.x * scale,
                y: p.y * scale,
            }),
            Stroke::Quad(a, c, b) => {
                for i in 1..=8u32 {
                    let t = i as f32 / 8.0;
                    let u = 1.0 - t;
                    out.push(Pt {
                        x: (u * u * a.x + 2.0 * u * t * c.x + t * t * b.x) * scale,
                        y: (u * u * a.y + 2.0 * u * t * c.y + t * t * b.y) * scale,
                    });
                }
            }
        }
    }
    out
}

/// Map points from font units (y-down) to device px: `x*scale + tx`, `y*scale + ty`.
pub fn to_device(pts: &[Pt], scale: f32, tx: f32, ty: f32) -> Vec<Pt> {
    pts.iter()
        .map(|p| Pt {
            x: p.x * scale + tx,
            y: p.y * scale + ty,
        })
        .collect()
}

/// Nonzero-winding point-in-polygon, transcribed from `skia_ref/raster.rs:86-103`.
fn inside(segs: &[[Pt; 2]], x: f32, y: f32) -> bool {
    let mut winding = 0i32;
    for &[a, b] in segs {
        if (a.y <= y && b.y > y) || (b.y <= y && a.y > y) {
            let t = (y - a.y) / (b.y - a.y);
            let xi = a.x + t * (b.x - a.x);
            if x < xi {
                if b.y > a.y {
                    winding += 1;
                } else {
                    winding -= 1;
                }
            }
        }
    }
    winding != 0
}

fn segments(contours: &[Vec<Pt>]) -> Vec<[Pt; 2]> {
    let mut segs = Vec::new();
    for c in contours {
        if c.len() < 2 {
            continue;
        }
        for p in c.windows(2) {
            segs.push([p[0], p[1]]);
        }
        if c.len() > 2 {
            segs.push([c[c.len() - 1], c[0]]);
        }
    }
    segs
}

/// The Skia-reference sampler generalized over sample origin. `x0` is the device x
/// of the left edge of intermediate sample 0; `y0` is the device y of row 0.
/// With `x0 = pen_x - 1, y0 = 0` this is byte-identical to
/// `skia_ref/raster.rs::glyph_4x_samples` (`:126-143`).
pub fn point_sample(contours: &[Vec<Pt>], w: usize, h: usize, x0: f32, y0: f32) -> Vec<u8> {
    let segs = segments(contours);
    let mut out = vec![0u8; h * w * 4];
    for y in 0..h {
        for x in 0..w {
            for k in 0..4usize {
                let sx = x0 + x as f32 + (k as f32 + 0.5) / 4.0;
                let mut count = 0u32;
                for v in 0..4u32 {
                    let sy = y0 + y as f32 + (v as f32 + 0.5) / 4.0;
                    if inside(&segs, sx, sy) {
                        count += 1;
                    }
                }
                out[y * w * 4 + x * 4 + k] = ((count * 255 + 2) / 4) as u8;
            }
        }
    }
    out
}

// ---- exact analytic area (f64 reference for `coverage_raster.rs:1045-1195`) ----

fn clip_axis(poly: &[[f64; 2]], axis: usize, bound: f64, greater: bool) -> Vec<[f64; 2]> {
    let n = poly.len();
    if n == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n + 2);
    for i in 0..n {
        let cur = poly[i];
        let prev = poly[(i + n - 1) % n];
        let cin = if greater {
            cur[axis] >= bound
        } else {
            cur[axis] <= bound
        };
        let pin = if greater {
            prev[axis] >= bound
        } else {
            prev[axis] <= bound
        };
        if cin != pin {
            let den = cur[axis] - prev[axis];
            if den != 0.0 {
                let t = (bound - prev[axis]) / den;
                out.push([
                    prev[0] + (cur[0] - prev[0]) * t,
                    prev[1] + (cur[1] - prev[1]) * t,
                ]);
            }
        }
        if cin {
            out.push(cur);
        }
    }
    out
}

fn signed_area(poly: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum * 0.5
}

/// Exact clipped cell area, transcription of `coverage_raster.rs:993-1014` in f64.
/// Cell width 1/4 px (one intermediate sample), height `band_h` px.
fn cell_area_exact(quad: &[[f64; 2]], cell: [f64; 4]) -> f64 {
    let mut poly = quad.to_vec();
    poly = clip_axis(&poly, 0, cell[0], true);
    if poly.is_empty() {
        return 0.0;
    }
    poly = clip_axis(&poly, 0, cell[2], false);
    if poly.is_empty() {
        return 0.0;
    }
    poly = clip_axis(&poly, 1, cell[1], true);
    if poly.is_empty() {
        return 0.0;
    }
    poly = clip_axis(&poly, 1, cell[3], false);
    if poly.is_empty() {
        return 0.0;
    }
    signed_area(&poly).abs()
}

/// Common winding walk: sub-bands at every edge Y-event, one global winding
/// accumulator across all contours (`coverage_raster.rs:1081-1152`).
/// Returns spans as `(x_top_l, x_top_r, x_bot_l, x_bot_r, y_top, y_bot)` in device px.
pub fn filled_spans(contours: &[Vec<Pt>], h: usize) -> Vec<[f64; 6]> {
    let mut edges: Vec<[Pt; 2]> = Vec::new();
    let mut y_min = f32::MAX;
    let mut y_max = f32::MIN;
    for c in contours {
        for p in c {
            y_min = y_min.min(p.y);
            y_max = y_max.max(p.y);
        }
        if c.len() < 3 {
            continue;
        }
        for i in 0..c.len() {
            let a = c[i];
            let b = c[(i + 1) % c.len()];
            if a.y != b.y {
                edges.push([a, b]);
            }
        }
    }
    let mut spans = Vec::new();
    if y_min > y_max || edges.is_empty() {
        return spans;
    }
    let y_begin = (y_min.floor() as i64).max(0);
    let y_end = ((y_max.ceil() as i64) as usize).min(h) as i64;
    for y in y_begin..y_end {
        let y0 = y as f64;
        let y1 = y0 + 1.0;
        let mut ys = vec![y0, y1];
        for e in &edges {
            let lo = e[0].y.min(e[1].y) as f64;
            let hi = e[0].y.max(e[1].y) as f64;
            if lo > y0 && lo < y1 {
                ys.push(lo);
            }
            if hi > y0 && hi < y1 {
                ys.push(hi);
            }
        }
        ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
        ys.dedup();
        for band in ys.windows(2) {
            let (ya, yb) = (band[0], band[1]);
            if ya == yb {
                continue;
            }
            let mut crossings: Vec<(f64, f64, i32)> = Vec::new();
            for e in &edges {
                let lo = e[0].y.min(e[1].y) as f64;
                let hi = e[0].y.max(e[1].y) as f64;
                if lo <= ya && hi >= yb {
                    let t0 = (ya - e[0].y as f64) / (e[1].y as f64 - e[0].y as f64);
                    let t1 = (yb - e[0].y as f64) / (e[1].y as f64 - e[0].y as f64);
                    crossings.push((
                        e[0].x as f64 + t0 * (e[1].x as f64 - e[0].x as f64),
                        e[0].x as f64 + t1 * (e[1].x as f64 - e[0].x as f64),
                        if e[1].y > e[0].y { 1 } else { -1 },
                    ));
                }
            }
            crossings.sort_by(|a, b| {
                a.0.partial_cmp(&b.0)
                    .unwrap()
                    .then(a.1.partial_cmp(&b.1).unwrap())
            });
            let mut winding = 0i32;
            let mut start: Option<(f64, f64)> = None;
            for &(xl0, xl1, dir) in crossings.iter() {
                if winding == 0 {
                    start = Some((xl0, xl1));
                }
                winding += dir;
                if winding == 0 {
                    if let Some((a0, a1)) = start.take() {
                        spans.push([a0, xl0, a1, xl1, ya, yb]);
                    }
                }
            }
        }
    }
    spans
}

/// Exact cell-area sampler with the same positioning convention as
/// `point_sample` (cell `i` spans `[x0+i/4, x0+(i+1)/4]` x `[y0+y, y0+y+1]`).
/// This is the source-faithful analogue of `coverage_raster.rs` analytic area;
/// it differs from Skia only by using exact shoelace area instead of the
/// approximate trapezoid alphas of `SkScan_AAAPath.cpp:561-602`.
pub fn exact_area_sample(contours: &[Vec<Pt>], w: usize, h: usize, x0: f32, y0: f32) -> Vec<u8> {
    let spans = filled_spans(contours, h);
    let mut area = vec![0.0f64; h * w * 4];
    for s in spans {
        let c0 = ((s[0].min(s[2]) - x0 as f64) * 4.0).floor() as i64;
        let c1 = ((s[1].max(s[3]) - x0 as f64) * 4.0).ceil() as i64;
        let quad = [[s[0], s[4]], [s[1], s[4]], [s[3], s[5]], [s[2], s[5]]];
        let row0 = (s[4] - y0 as f64).floor() as i64;
        let c0 = c0.max(0);
        let c1 = c1.min((w * 4) as i64);
        let row = row0.clamp(0, h as i64 - 1);
        for i in c0..c1 {
            let cell = [
                x0 as f64 + i as f64 / 4.0,
                s[4],
                x0 as f64 + (i + 1) as f64 / 4.0,
                s[5],
            ];
            area[(row as usize) * w * 4 + i as usize] += cell_area_exact(&quad, cell);
        }
    }
    // Each intermediate cell is 1/4 px wide x 1 px tall = 0.25 px^2. Skia's
    // rasterizer works in matrix-transformed space where the cell is 1x1, so
    // normalize the physical area by the cell area before fixed_to_alpha.
    area.iter()
        .map(|&a| (255.0 * (4.0 * a).min(1.0) + 0.5).floor() as u8)
        .collect()
}

// ---- Skia's *actual* analytic AA trapezoid formulas (SkScan_AAAPath.cpp) ----

const ONE: i64 = 1 << 16;

fn to_fixed(x: f64) -> i64 {
    (x * ONE as f64 + 0.5).floor() as i64
}

/// `SkScan_AAAPath.cpp:562-566`: `(l1+l2)/2 >> 8`.
fn trapezoid_to_alpha(l1: i64, l2: i64) -> i64 {
    ((l1 + l2) / 2) >> 8
}

/// `SkScan_AAAPath.cpp:569-586`: lossy triangle approximation.
fn partial_triangle_to_alpha(a: i64, b: i64) -> i64 {
    (((a >> 11) * (a >> 11) * (b >> 11)) >> 8) & 0xFF
}

/// `SkScan_AAAPath.cpp:588-594` with fixed-point partial height.
fn get_partial_alpha(alpha: i64, partial_height: i64) -> i64 {
    ((alpha * partial_height + ONE / 2) / ONE).min(255)
}

/// `fixed_to_alpha`, `SkScan_AAAPath.cpp:599-602`.
fn fixed_to_alpha(f: i64) -> i64 {
    get_partial_alpha(0xFF, f)
}

fn sat_add(a: i64, b: i64) -> i64 {
    (a + b).min(255) // safely_add_alpha, :97-99
}

/// `compute_alpha_below_line`, `SkScan_AAAPath.cpp:644-668`. Returns one alpha per
/// column from `floor(l)` up to `ceil(r)`; columns outside `[0,255]` are clamped.
fn compute_alpha_below_line(l: i64, r: i64, dy: i64, full: i64) -> Vec<i64> {
    let r_int = ((r + ONE - 1) / ONE).max(0) as usize; // SkFixedCeilToInt
    let mut out = vec![0i64; r_int.max(1)];
    if r_int == 0 {
        return out;
    }
    if r_int == 1 {
        out[0] = (((2 * ONE - l - r) >> 9).clamp(0, 255) * full) >> 8;
        return out;
    }
    let first = ONE - l;
    let last = r - ((r_int as i64 - 1) << 16);
    let first_h = (first * dy) / ONE; // SkFixedMul
    out[0] = ((first * first_h) >> 9).min(255);
    let mut alpha16 = first_h + dy / 2;
    for i in 1..r_int - 1 {
        out[i] = (alpha16 >> 8).min(255);
        alpha16 += dy;
    }
    out[r_int - 1] = (full - partial_triangle_to_alpha(last, dy)).max(0);
    out
}

/// `compute_alpha_above_line`, `SkScan_AAAPath.cpp:617-641`.
fn compute_alpha_above_line(l: i64, r: i64, dy: i64, full: i64) -> Vec<i64> {
    let r_int = ((r + ONE - 1) / ONE).max(0) as usize;
    let mut out = vec![0i64; r_int.max(1)];
    if r_int == 0 {
        return out;
    }
    if r_int == 1 {
        out[0] = (trapezoid_to_alpha(l, r).clamp(0, 255) * full) >> 8;
        return out;
    }
    let first = ONE - l;
    let last = r - ((r_int as i64 - 1) << 16);
    let first_h = (first * dy) / ONE;
    out[0] = ((first * first_h) >> 9).min(255);
    let mut alpha16 = first_h + dy / 2;
    for i in 1..r_int - 1 {
        out[i] = (alpha16 >> 8).min(255);
        alpha16 += dy;
    }
    out[r_int - 1] = (full - partial_triangle_to_alpha(last, dy)).max(0);
    out
}

/// `blit_trapezoid_row`'s single-cell branch, `SkScan_AAAPath.cpp:833-858,874-884,
/// 923-933`: when a trapezoid covers one column the alpha is
/// `get_partial_alpha(trapezoid_to_alpha(ur-ul, lr-ll), fullAlpha)`.
/// This is the case for every 1/4-px-wide intermediate cell of the 4x matrix,
/// so the multi-column fast paths (`:885-910,934-974`) are not needed here.
fn trapezoid_cell_alpha(ul: i64, ur: i64, ll: i64, lr: i64, full: i64) -> i64 {
    if ul > ur {
        return 0;
    }
    if ll > lr {
        // approximate_intersection, :604-614 (deliberately coarse)
        let x = (ul.max(ll) + ur.min(lr)) / 2;
        return get_partial_alpha(trapezoid_to_alpha(x - ul, x - ul).min(255), full);
    }
    if ul == ur && ll == lr {
        return 0;
    }
    let a = trapezoid_to_alpha(ur - ul, lr - ll).clamp(0, 255);
    // blit_single_alpha's u8 overload, SkScan_AAAPath.cpp:592-594,678-683:
    // `(alpha * fullAlpha) >> 8` (NOT the fixed-point partialHeight overload).
    (a * full) >> 8
}

/// Source-derived Skia analytic sampler: same contours, same winding walk, but
/// coverage from `SkScan_AAAPath.cpp` trapezoid alphas instead of exact shoelace
/// area. Differs from `exact_area_sample` by (typically) <=1/255 per byte.
pub fn skia_trapezoid_sample(
    contours: &[Vec<Pt>],
    w: usize,
    h: usize,
    x0: f32,
    y0: f32,
) -> Vec<u8> {
    let spans = filled_spans(contours, h);
    let mut mask = vec![0i64; h * w * 4];
    for s in spans {
        let dy = to_fixed(s[5] - s[4]);
        if dy <= 0 {
            continue;
        }
        let full = fixed_to_alpha(dy);
        let c0 = (((s[0].min(s[2]) - x0 as f64) * 4.0).floor() as i64).max(0);
        let c1 = (((s[1].max(s[3]) - x0 as f64) * 4.0).ceil() as i64).min((w * 4) as i64);
        let row = ((s[4] - y0 as f64).floor() as i64).clamp(0, h as i64 - 1);
        for i in c0..c1 {
            let left_px = x0 as f64 + i as f64 / 4.0;
            let right_px = left_px + 0.25;
            let cl = |v: f64| -> i64 { to_fixed((v - left_px).max(0.0).min(0.25)) };
            let ul = cl(s[0]);
            let ur = cl(s[1]);
            let ll = cl(s[2]);
            let lr = cl(s[3]);
            let a = trapezoid_cell_alpha(ul, ur, ll, lr, full);
            mask[row as usize * w * 4 + i as usize] =
                sat_add(mask[row as usize * w * 4 + i as usize], a);
            let _ = right_px;
        }
    }
    mask.into_iter().map(|v| v as u8).collect()
}

/// Byte-difference statistics: `(max_delta, bytes_over_1, total_bytes)`.
pub fn byte_delta(a: &[u8], b: &[u8]) -> (usize, usize, usize) {
    assert_eq!(a.len(), b.len());
    let mut max = 0usize;
    let mut over = 0usize;
    for (x, y) in a.iter().zip(b.iter()) {
        let d = (*x as i32 - *y as i32).abs() as usize;
        max = max.max(d);
        if d > 1 {
            over += 1;
        }
    }
    (max, over, a.len())
}
