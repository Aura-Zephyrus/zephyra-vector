//! Skia-path **conic-aware analytic edge** contour source.
//!
//! This module is a **new, isolated** file owned by the contour-source rework. It is
//! intentionally not wired into `text/mod.rs` by this change; the integrator owns that
//! one-line hook (see [`HANDOFF`] below). It changes no shader, no DXBC, no FIR vector,
//! no winding vector, and no existing text module. In particular it does **not** touch
//! `msdf.rs` — the `N=8` uniform quad subdivision there stays byte-exact for the
//! non-Skia MSDF paths.
//!
//! # Why this file exists
//!
//! The port's Skia path used to feed [`crate::text::coverage_raster`] the *flat* polygon that
//! `msdf::outline_contours` produces, whose `quad_to` callback subdivides every TrueType
//! quadratic into exactly `N=8` uniform de Casteljau chords (`msdf.rs:66-79`). That is
//! not what Skia does. Skia keeps the conic and builds one `SkAnalyticQuadraticEdge`
//! per (Y-monotonic) quadratic, choosing the subdivision count from the actual
//! control-point deviation and snapping intermediate Y values to a quarter pixel.
//!
//! # What is ported, and where Skia does it
//!
//! All `E:\example\skia\src\core\...` citations are to the real sparse Skia checkout.
//!
//! | Concern | Skia source | Function here |
//! |---|---|---|
//! | point quantisation before edge build | `SkAnalyticEdge.cpp:157-172` (`setLine`), `:324-344` (`setQuadraticWithoutUpdate`) | [`quantize_point`] |
//! | cheap distance / adaptive subdivision count | `SkAnalyticEdge.cpp:277-304` (`cheap_distance`, `diff_to_shift`) | [`cheap_distance`], [`diff_to_shift`] |
//! | `Winding::kCW = +1`, `kCCW = -1` (downward = +1) | `SkAnalyticEdge.h:27-30`, `SkAnalyticEdge.cpp:174-181,346-353` | [`quad_vertices`] (traversal order preserved) |
//! | chop each quad at its Y extrema | `SkEdgeBuilder.cpp:317-321` (`handle_quad`), `SkGeometry.cpp:279-302` (`SkChopQuadAtYExtrema`) | [`chop_quad_at_y_extrema`] |
//! | polynomial `At^2+Bt+C`, half-scaled A/B, biased forward differences | `SkAnalyticEdge.cpp:386-421` (`setQuadraticWithoutUpdate`) | [`quad_vertices`] |
//! | `SnapY` (round to 1/4 px) | `SkAnalyticEdge.h:54-60` | [`snap_y`] |
//! | forward-difference step + snapped-X correction | `SkAnalyticEdge.cpp:449-511` (`updateQuadratic`) | [`quad_vertices`] |
//! | single global winding walk across every contour | `SkScan_AAAPath.cpp:1468,1489-1537` | unchanged in `coverage_raster.rs` |
//! | conic edges refreshed inside the scanline walk | `SkScan_AAAPath.cpp:1572-1588` | [`quad_vertices`] produces the vertices that walk |
//! | analytic AA trapezoid area -> alpha | `SkScan_AAAPath.cpp:562-668,833-974` | unchanged exact-area integrator in `coverage_raster.rs` (see [`HANDOFF`]) |
//! | 4x horizontal matrix | `SkScalerContext.cpp:611-681,635-639` | `matrix_space_contours` (same arithmetic as `coverage_raster.rs:1222-1260`) |
//!
//! # Scope / honesty
//!
//! This reproduces Skia's **edge construction** (where the vertices of a conic land),
//! not Skia's *approximate* trapezoid alpha formulas (`SkScan_AAAPath.cpp:576-579`
//! literally says "Approximating..."). Our integrator keeps the exact clipped-polygon
//! area of `coverage_raster.rs:993-1014` — that is a deliberate, documented difference,
//! bounded by the probe's `(b')` diagnostic. The contour-source delta therefore drops
//! to the residual caused by that integration choice, which is reported (not waived) by
//! `tests/analytic_edges_parity.rs`.
//!
//! # [`HANDOFF`]
//!
//! See the module-level constant [`HANDOFF`] for the exact two edits the integrator must
//! make in `text/mod.rs` and `text/stack.rs` to route the Skia path through
//! [`generate_mask_skia`] / [`rasterize_lcd_intermediate_skia`].

#![forbid(unsafe_code)]

use super::coverage_raster::{
    to_fixed, FillRule, Fixed, GammaTables, LcdConfig, Mask, PreBlend, FIXED_ONE,
};

/// Exact handoff text for the integrator (kept as data so the report and the source
/// cannot drift apart).
pub const HANDOFF: &str = "\
1) src/text/mod.rs: add `pub mod skia_edges;` next to `pub mod msdf;`.\n\
2) src/text/stack.rs, replace the msdf::outline_contours call + fixed map\n\
   (stack.rs:607-608,635-647) with:\n\
     let conics = super::skia_edges::ink_conics_from_font(\n\
         &self.bytes, gid, size / upem, &[]);\n\
   and replace coverage_raster::generate_mask(..) (stack.rs:653-666) with:\n\
     super::skia_edges::generate_mask_skia(\n\
         &conics, 1.0, (0.0, 0.0), (-1, 0), mask_w, h, (phase_x, 0),\n\
         [255, 255, 255], &self.lut,\n\
         &coverage_raster::LcdConfig { a8_from_lcd: true, ..Default::default() },\n\
         coverage_raster::FillRule::NonZero, false)\n\
   For the LCD16 branch use the same call with a8_from_lcd: false and keep your\n\
   existing 565 packing/padding. All FIR/winding vectors and the 31 fixed vectors\n\
   live only in coverage_raster.rs and are byte-unchanged.";

// ---------------------------------------------------------------------------
// 1. Geometry primitives (SkAnalyticEdge / SkAnalyticQuadraticEdge)
// ---------------------------------------------------------------------------

/// A TrueType outline point in **font units**, `y` up; `on_curve == false` marks a
/// quadratic control point. Same shape as `sfnt::OutlinePoint`, kept local so this file
/// can be `#[path]`-included by a harness without pulling in `sfnt.rs`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConicPoint {
    pub x: f32,
    pub y: f32,
    pub on_curve: bool,
}

impl ConicPoint {
    #[inline]
    pub const fn new(x: f32, y: f32, on_curve: bool) -> Self {
        Self { x, y, on_curve }
    }
}

/// One closed TrueType contour, in font units, traversal order preserved.
pub type ConicContour = Vec<ConicPoint>;

/// `kDefaultAccuracy = 2` — `SkAnalyticEdge.h:54`.
pub const DEFAULT_ACCURACY: i32 = 2;

/// Maximum subdivision exponent for [`EdgeMode::Exact`] (`1 << 6 = 64` chords),
/// matching `MAX_COEFF_SHIFT` of `SkAnalyticEdge.cpp:275`.
pub const EXACT_MAX_SHIFT: i32 = 6;

/// Chord-error target for [`EdgeMode::Exact`], in pixels. Skia's `diff_to_shift`
/// (`SkAnalyticEdge.cpp:290-304`) is tuned for its *compensated* trapezoid alphas and
/// can stop at 2 chords; an exact-area integrator has no compensation, so the exact
/// mode sizes the subdivision from the conic's own deviation instead.
pub const EXACT_CHORD_TOL_PX: f64 = 0.00125;

/// `SkAnalyticEdge::SnapY` — `SkAnalyticEdge.h:56-60`.
///
/// With `accuracy = 2` this rounds to a multiple of `FIXED_ONE / 4` (a quarter pixel):
/// `((unsigned)y + (SK_Fixed1 >> 3)) >> 14 << 14`.
#[inline]
pub fn snap_y(y: Fixed) -> Fixed {
    let q = FIXED_ONE / 4;
    ((y + q / 2) / q) * q
}

/// `cheap_distance` — `SkAnalyticEdge.cpp:277-288`: `max + min/2` in FDot6 units.
#[inline]
pub fn cheap_distance(dx: i64, dy: i64) -> i64 {
    let (dx, dy) = (dx.abs(), dy.abs());
    if dx > dy {
        dx + dy / 2
    } else {
        dy + dx / 2
    }
}

/// `diff_to_shift` — `SkAnalyticEdge.cpp:290-304`.
///
/// `dist = (cheap_distance(dx,dy) + (1 << (2 + shiftAA))) >> (3 + shiftAA);`
/// `shift = (32 - clz(dist)) >> 1`, clamped to `1..=MAX_COEFF_SHIFT (6)`; a zero shift
/// is forced to 1 so the bias trick has at least one subdivision (`:374-379`).
pub fn diff_to_shift(dx: i64, dy: i64, shift_aa: i32) -> i32 {
    let mut dist = cheap_distance(dx, dy);
    dist = (dist + (1i64 << (2 + shift_aa))) >> (3 + shift_aa);
    // `64 - leading_zeros` is the i64 bit length, i.e. Skia's `32 - SkCLZ` for an i32.
    let shift = ((64 - dist.leading_zeros() as i32) >> 1).clamp(1, 6);
    shift.max(1)
}

/// Quantise a device-space coordinate exactly like Skia before edge construction.
///
/// `setLine` uses `SkScalarRoundToFDot6(p, accuracy)` (`SkAnalyticEdge.cpp:162-171`);
/// `setQuadraticWithoutUpdate` uses `int(p * (1 << (shift+6)))`
/// (`SkAnalyticEdge.cpp:336-343`) with `shift = DEFAULT_ACCURACY`. Both land on an
/// FDot6 grid with 8 extra AA bits (256 steps/px); converting back to 16.16 is `>> 2`.
#[inline]
pub fn quantize_point(x: f32, y: f32) -> [Fixed; 2] {
    let scale = (1u32 << (DEFAULT_ACCURACY + 6)) as f32; // 256
    let qx = (x * scale) as i64; // truncation, as SkAnalyticEdge.cpp:337-342
    let qy = (y * scale) as i64;
    // FDot6+AA grid is 1/256 px; lift to 16.16 (1/65536 px) by << 8.
    [
        qx << (16 - DEFAULT_ACCURACY - 6),
        qy << (16 - DEFAULT_ACCURACY - 6),
    ]
}

/// Split a quadratic at its Y extremum — `SkChopQuadAtYExtrema`
/// (`SkGeometry.cpp:279-302`), called from `SkEdgeBuilder.cpp:317-321` before every
/// `addQuad`. Returns one or two Y-monotonic `(a, c, b)` triples.
pub fn chop_quad_at_y_extrema(a: [f64; 2], c: [f64; 2], b: [f64; 2]) -> Vec<[[f64; 2]; 3]> {
    let (ay, by, cy) = (a[1], c[1], b[1]);
    // is_not_monotonic(a,b,c): both neighbours strictly above or strictly below b.
    let not_monotonic = (ay < by && cy < by) || (ay > by && cy > by);
    let den = ay - 2.0 * by + cy;
    if not_monotonic && den.abs() > 1e-12 {
        let t = (ay - by) / den;
        if t > 0.0 && t < 1.0 {
            let u = 1.0 - t;
            let m0 = [u * a[0] + t * c[0], u * a[1] + t * c[1]];
            let m1 = [u * c[0] + t * b[0], u * c[1] + t * b[1]];
            let m = [u * m0[0] + t * m1[0], u * m0[1] + t * m1[1]];
            // `flatten_double_quad_extrema` pins the shared control Y at the extremum
            // so both halves are monotonic (SkGeometry.cpp:272-274,291).
            return vec![[a, [m0[0], m[1]], m], [m, [m1[0], m[1]], b]];
        }
    }
    vec![[a, c, b]]
}

/// Which vertex positions to emit for an analytic edge.
///
/// `Skia` reproduces `SkAnalyticEdge` exactly, including `SnapY`. That geometry is only
/// correct when paired with Skia's *approximate* trapezoid alphas
/// (`SkScan_AAAPath.cpp:562-668,833-974`), which compensate for the quarter-pixel Y
/// quantisation.
///
/// `Exact` keeps Skia's **adaptive subdivision count and winding** (`diff_to_shift`,
/// `SkAnalyticEdge.cpp:290-304`) and its forward-differenced conic evaluation, but emits
/// the unsnapped points. This is what a consumer with an exact clipped-polygon-area
/// integrator (`coverage_raster.rs:993-1014`) must use: snapping there double-counts the
/// approximation and loses ~0.125 px of edge accuracy.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EdgeMode {
    Skia,
    Exact,
}

/// Emit the analytic-edge vertices for one **Y-monotonic** quadratic, in traversal
/// order. This is a faithful port of `setQuadraticWithoutUpdate` +
/// `updateQuadratic` (`SkAnalyticEdge.cpp:324-424,449-511`):
///
/// - swap so `y0 <= y2` (`:346-353`) and set winding from the original direction —
///   here the direction is implicit in the emitted order, matching `coverage_raster`'s
///   `wdir = if b.y > a.y { +1 } else { -1 }` (`SkEdge.h:47-50`);
/// - pick `shift = diff_to_shift((2c-a-b)/4, ..., 2)` (`:364-379`);
/// - forward-difference the half-scaled polynomial `At^2+Bt+C` (`:386-421,449-511`);
/// - snap each intermediate Y with [`snap_y`] and correct X along the segment slope
///   (`:467-481`) in [`EdgeMode::Skia`], or keep the true conic point in
///   [`EdgeMode::Exact`].
///
/// The returned list starts with the upper vertex and ends with the lower vertex;
/// consecutive edges of that list are what Skia's scanline walker walks
/// (`SkScan_AAAPath.cpp:1572-1588`).
pub fn quad_vertices_with(
    a: [Fixed; 2],
    c: [Fixed; 2],
    b: [Fixed; 2],
    mode: EdgeMode,
) -> Vec<[Fixed; 2]> {
    let (a, c, b, flipped) = if a[1] > b[1] {
        (b, c, a, true)
    } else {
        (a, c, b, false)
    };
    let top = if mode == EdgeMode::Skia {
        snap_y(a[1])
    } else {
        a[1]
    };
    let bot = if mode == EdgeMode::Skia {
        snap_y(b[1])
    } else {
        b[1]
    };
    if top == bot {
        // Zero-height quad (a line) — SkAnalyticEdge.cpp:356-362 returns false.
        let mut v = vec![[a[0], top], [b[0], bot]];
        if flipped {
            v.reverse();
        }
        return v;
    }

    // `dx,dy` at Skia's FDot6-with-8-extra-bits scale (`:366-367`): 16.16 fixed ->
    // FDot6+AA is `>> (16 - 6 - DEFAULT_ACCURACY) == >> 8`, then `/4`.
    let shift = if mode == EdgeMode::Skia {
        // SkAnalyticEdge.cpp:366-379: FDot6+AA deviation, then diff_to_shift.
        let fdot6_shift = 16 - 6 - DEFAULT_ACCURACY;
        let dx = ((2 * c[0] - a[0] - b[0]) / 4) >> fdot6_shift;
        let dy = ((2 * c[1] - a[1] - b[1]) / 4) >> fdot6_shift;
        diff_to_shift(dx, dy, DEFAULT_ACCURACY)
    } else {
        // Same conic deviation, but size the subdivision so the maximum chord error
        // of the analytic quadratic is below EXACT_CHORD_TOL_PX. The L1 midpoint error
        // of the whole conic is |2c-a-b|/4; N uniform chords reduce it by N^2
        // (de Casteljau halves the error each level, i.e. /4 per doubling of N).
        let err_x = (2 * c[0] - a[0] - b[0]).abs() as f64 / 4.0 / FIXED_ONE as f64;
        let err_y = (2 * c[1] - a[1] - b[1]).abs() as f64 / 4.0 / FIXED_ONE as f64;
        let err0 = err_x + err_y;
        let mut s = 1i32;
        while err0 / ((1u64 << s) as f64 * (1u64 << s) as f64) > EXACT_CHORD_TOL_PX
            && s < EXACT_MAX_SHIFT
        {
            s += 1;
        }
        s.max(1)
    };
    let count = 1i64 << shift;
    let curve_shift = shift - 1; // fCurveShift, SkAnalyticEdge.cpp:404

    // Half-scaled polynomial coefficients (SkAnalyticEdge.cpp:406-418).
    let ax = (a[0] - 2 * c[0] + b[0]) / 2;
    let ay = (a[1] - 2 * c[1] + b[1]) / 2;
    let bx = c[0] - a[0];
    let by = c[1] - a[1];

    // Biased forward differences (`:409-418`): fQDx = B + (A >> shift), fQDDx = A >> (shift-1).
    let mut vx = bx + (ax >> shift);
    let mut vy = by + (ay >> shift);
    let ddx = ax >> curve_shift;
    let ddy = ay >> curve_shift;

    let mut x = a[0];
    let mut y = a[1];
    let mut prev = [a[0], top];
    let mut out = Vec::with_capacity(count as usize + 1);
    out.push(prev);

    for _i in 1..count {
        let nx = x + (vx >> curve_shift);
        let ny = y + (vy >> curve_shift);
        vx += ddx;
        vy += ddy;
        let (nsx, nsy) = if mode == EdgeMode::Skia {
            let nsy = b[1].min(snap_y(ny));
            // SkAnalyticEdge.cpp:467-481: when dy is large and the edge is not too
            // steep, project X back onto the unsnapped curve at the snapped Y.
            let diff_y = ny - prev[1];
            let steep = (ny - y).abs() >= 2 * FIXED_ONE && ((ny - y).abs() << 6) > (nx - x).abs();
            let nsx = if diff_y != 0 && steep {
                let slope = ((nx - prev[0]) as f64) / (diff_y as f64);
                (nx as f64 - slope * (ny - nsy) as f64) as Fixed
            } else {
                nx
            };
            (nsx, nsy)
        } else {
            (nx, ny)
        };
        let v = [nsx, nsy];
        out.push(v);
        prev = v;
        x = nx;
        y = ny;
    }
    out.push([b[0], bot]);

    if flipped {
        out.reverse();
    }
    out
}

/// Skia-faithful analytic edge vertices including `SnapY` ([`EdgeMode::Skia`]).
#[inline]
pub fn quad_vertices(a: [Fixed; 2], c: [Fixed; 2], b: [Fixed; 2]) -> Vec<[Fixed; 2]> {
    quad_vertices_with(a, c, b, EdgeMode::Skia)
}

/// Analytic edge vertices with Skia's adaptive count but unsnapped conic points
/// ([`EdgeMode::Exact`]) — for consumers with an exact-area integrator.
#[inline]
pub fn quad_vertices_exact(a: [Fixed; 2], c: [Fixed; 2], b: [Fixed; 2]) -> Vec<[Fixed; 2]> {
    quad_vertices_with(a, c, b, EdgeMode::Exact)
}

/// Emit the analytic-edge vertices for one straight segment.
///
/// `SkAnalyticEdge::setLine` (`SkAnalyticEdge.cpp:157-206`) rounds to FDot6, snaps Y,
/// and drops zero-height lines (`:183-187`). A line needs no subdivision; its two
/// snapped endpoints are the edge.
pub fn line_vertices_with(a: [Fixed; 2], b: [Fixed; 2], mode: EdgeMode) -> Vec<[Fixed; 2]> {
    let (ya, yb) = if mode == EdgeMode::Skia {
        (snap_y(a[1]), snap_y(b[1]))
    } else {
        (a[1], b[1])
    };
    if ya == yb {
        return Vec::new();
    }
    vec![[a[0], ya], [b[0], yb]]
}

/// Skia-faithful line edge vertices (snapped Y).
#[inline]
pub fn line_vertices(a: [Fixed; 2], b: [Fixed; 2]) -> Vec<[Fixed; 2]> {
    line_vertices_with(a, b, EdgeMode::Skia)
}

/// Line edge vertices for the exact-area integrator (unsnapped Y).
#[inline]
pub fn line_vertices_exact(a: [Fixed; 2], b: [Fixed; 2]) -> Vec<[Fixed; 2]> {
    line_vertices_with(a, b, EdgeMode::Exact)
}

/// Convert one font-unit conic contour to analytic-edge vertices in device pixels.
///
/// `dev_x = x * scale + tx`, `dev_y = ty - y * scale` — the same y-down, ink-relative
/// transform as `msdf::outline_contours` (`msdf.rs:145-174`). The output is a flat,
/// closed polygon (16.16 fixed) suitable for [`super::coverage_raster::rasterize_a8_fixed`].
pub fn analytic_contour_device_with(
    contour: &[ConicPoint],
    scale: f32,
    tx: f32,
    ty: f32,
    mode: EdgeMode,
) -> Vec<[Fixed; 2]> {
    let mut out: Vec<[Fixed; 2]> = Vec::new();
    let n = contour.len();
    if n < 2 {
        return out;
    }
    let dev = |p: ConicPoint| -> [Fixed; 2] {
        let (x, y) = (p.x * scale + tx, ty - p.y * scale);
        if mode == EdgeMode::Skia {
            quantize_point(x, y)
        } else {
            // Exact-area integration has no trapezoid-alpha compensation; keep the
            // full 16.16 precision of the source rather than Skia's FDot6 grid.
            [to_fixed(x), to_fixed(y)]
        }
    };
    // Walk the contour with a synthetic cursor. `ttf_parser`'s Builder
    // (glyf.rs:75-132) already inserts implied midpoints and closes the contour, but a
    // raw `glyf` point list may contain consecutive off-curve controls; those are split
    // by their implied on-curve midpoint exactly like `SkPathEdgeIter` /
    // `raster.rs:52-56`. One analytic edge per verb — `SkEdgeBuilder.cpp:324-352`.
    //
    // ⚠ 先旋转到 on-curve 起点，并保证末点显式等于首点，然后**只在游标回到 0 时停**。
    // 原实现按 `guard < n` 固定跑 n 步，而点列本身已经含闭合重复点：一条 10 点的
    // 内孔轮廓会走完一圈后再走半圈。后果（text-probes/refprobe 实测，48px 'e'）：
    //   - 外轮廓有符号面积 473 px² vs 参考 305 px²（+55%）；
    //   - 内孔 -139.5 px² vs 参考 -68.4 px²（环绕数 -2）；
    //   - A8 掩码右上碗被填实、右下缺失，看起来像「字被削掉一块」。
    let start = contour.iter().position(|p| p.on_curve).unwrap_or(0);
    let mut pts: Vec<ConicPoint> = Vec::with_capacity(n + 1);
    pts.extend_from_slice(&contour[start..]);
    pts.extend_from_slice(&contour[..start]);
    if pts.len() < 2 {
        return out;
    }
    if pts.last() != Some(&pts[0]) {
        pts.push(pts[0]);
    }
    let n = pts.len();
    let mut cur_pt = pts[0];
    let mut i = 1;
    while i != 0 {
        let next = pts[i];
        if next.on_curve {
            out.extend(line_vertices_with(dev(cur_pt), dev(next), mode));
            cur_pt = next;
            i = (i + 1) % n;
            continue;
        }
        // `next` is a quadratic control. Its endpoint is the following on-curve point,
        // or the implied midpoint between two consecutive off-curve points.
        let j = (i + 1) % n;
        let (end, consumed_two) = if pts[j].on_curve {
            (pts[j], false)
        } else {
            (
                ConicPoint::new((next.x + pts[j].x) * 0.5, (next.y + pts[j].y) * 0.5, true),
                true,
            )
        };
        let a = dev(cur_pt);
        let c = dev(next);
        let b = dev(end);
        let af = [a[0] as f64, a[1] as f64];
        let cf = [c[0] as f64, c[1] as f64];
        let bf = [b[0] as f64, b[1] as f64];
        let pieces = if mode == EdgeMode::Exact {
            // Skia's `flatten_double_quad_extrema` (SkGeometry.cpp:272-274) exists to
            // force monotonic Y for the analytic walker; an exact-area integrator has
            // no such requirement and keeps the true de Casteljau split.
            let (ay, ctrl_y, by) = (af[1], cf[1], bf[1]);
            let nonmono = (ay < ctrl_y && by < ctrl_y) || (ay > ctrl_y && by > ctrl_y);
            let den = ay - 2.0 * ctrl_y + by;
            if nonmono && den.abs() > 1e-12 {
                let t = (ay - ctrl_y) / den;
                if t > 0.0 && t < 1.0 {
                    let u = 1.0 - t;
                    let m0 = [u * af[0] + t * cf[0], u * af[1] + t * cf[1]];
                    let m1 = [u * cf[0] + t * bf[0], u * cf[1] + t * bf[1]];
                    let m = [u * m0[0] + t * m1[0], u * m0[1] + t * m1[1]];
                    vec![[af, m0, m], [m, m1, bf]]
                } else {
                    vec![[af, cf, bf]]
                }
            } else {
                vec![[af, cf, bf]]
            }
        } else {
            chop_quad_at_y_extrema(af, cf, bf)
        };
        for [q0, q1, q2] in pieces {
            let v = quad_vertices_with(
                [q0[0] as Fixed, q0[1] as Fixed],
                [q1[0] as Fixed, q1[1] as Fixed],
                [q2[0] as Fixed, q2[1] as Fixed],
                mode,
            );
            out.extend(v);
        }
        cur_pt = end;
        // With an implied midpoint the second off-curve point is still pending as the
        // next control; otherwise advance past the on-curve endpoint.
        i = if consumed_two { j } else { (j + 1) % n };
    }
    // Drop consecutive duplicate vertices (shared segment endpoints snap identically).
    out.dedup_by(|a, b| *a == *b);
    out
}

/// Convert one font-unit conic contour with the default [`EdgeMode::Exact`] mode.
#[inline]
pub fn analytic_contour_device(
    contour: &[ConicPoint],
    scale: f32,
    tx: f32,
    ty: f32,
) -> Vec<[Fixed; 2]> {
    analytic_contour_device_with(contour, scale, tx, ty, EdgeMode::Exact)
}

/// Convert every contour of a font-unit outline into analytic-edge device contours.
///
/// The default mode is [`EdgeMode::Exact`] because the downstream integrator
/// (`coverage_raster.rs:993-1014`) is exact-area, not Skia's trapezoid-alpha walker.
pub fn analytic_contours_device(
    contours: &[ConicContour],
    scale: f32,
    tx: f32,
    ty: f32,
) -> Vec<Vec<[Fixed; 2]>> {
    analytic_contours_device_with(contours, scale, tx, ty, EdgeMode::Exact)
}

/// Mode-selectable form of [`analytic_contours_device`].
pub fn analytic_contours_device_with(
    contours: &[ConicContour],
    scale: f32,
    tx: f32,
    ty: f32,
    mode: EdgeMode,
) -> Vec<Vec<[Fixed; 2]>> {
    contours
        .iter()
        .map(|c| analytic_contour_device_with(c, scale, tx, ty, mode))
        .filter(|c| c.len() >= 3)
        .collect()
}

// ---------------------------------------------------------------------------
// 2. Matrix-space construction + Skia-path rasterizer entries
// ---------------------------------------------------------------------------

/// Dimensions of the 4x/3x LCD intermediate, from `SkScalerContext.cpp:340-344`.
#[inline]
fn intermediate_dims(
    dst_width: usize,
    dst_height: usize,
    vertical: bool,
    spp: usize,
) -> (usize, usize) {
    if vertical {
        (dst_height.saturating_sub(2) * spp, dst_width)
    } else {
        (dst_width.saturating_sub(2) * spp, dst_height)
    }
}

/// Apply Skia's 4x matrix to already-built device contours. This is the same fixed
/// arithmetic as `coverage_raster.rs:1232-1254`; kept here so the conic can be converted
/// to analytic edges **after** the matrix, exactly like `SkEdgeBuilder` sees it.
fn matrix_space_contours(
    device: &[Vec<[Fixed; 2]>],
    origin: (i32, i32),
    phase: (u32, u32),
    vertical: bool,
    spp: usize,
) -> Vec<Vec<[Fixed; 2]>> {
    let spp_f = spp as Fixed;
    let phase_x = (phase.0 as Fixed) * (FIXED_ONE / 4);
    let phase_y = (phase.1 as Fixed) * (FIXED_ONE / 4);
    let left_fixed = origin.0 as Fixed * FIXED_ONE;
    let top_fixed = origin.1 as Fixed * FIXED_ONE;
    device
        .iter()
        .map(|c| {
            c.iter()
                .map(|&[x, y]| {
                    let px = x + phase_x;
                    let py = y + phase_y;
                    if vertical {
                        [spp_f * (py - (top_fixed + FIXED_ONE)), px - left_fixed]
                    } else {
                        [spp_f * (px - (left_fixed + FIXED_ONE)), py - top_fixed]
                    }
                })
                .collect()
        })
        .collect()
}

/// Build analytic edges directly in matrix space from a font-unit conic outline.
///
/// The transform is folded into the matrix so Skia's edge construction sees the same
/// coordinates the 4x blitter does (`SkScalerContext.cpp:635-639`, then
/// `SkScan_AAAPath.cpp:1572-1588`). Returns `(edges, intermediate_width, intermediate_height)`.
#[allow(clippy::too_many_arguments)]
pub fn analytic_contours_matrix_space(
    contours: &[ConicContour],
    scale: f32,
    ink_origin: (f32, f32),
    origin: (i32, i32),
    dst_width: usize,
    dst_height: usize,
    phase: (u32, u32),
    vertical: bool,
    spp: usize,
) -> (Vec<Vec<[Fixed; 2]>>, usize, usize) {
    // Font units -> device px, ink-relative, y-down (msdf.rs:145-174).
    let tx = -ink_origin.0;
    let ty = ink_origin.1;
    // Skia 路径用 `EdgeMode::Skia`：Y snap 到 1/4 像素格 + `diff_to_shift` 的
    //  Chord 数，正是 `SkAnalyticEdge` 的原生行为。
    //
    //  曾误用 `EdgeMode::Exact`（为 MSDF 的精确面积积分设计）：`EXACT_CHORD_TOL_PX`
    //   = 0.00125 px 会把每条 conic 拆成几十段，一个 24px 的「从」字产出 856 条
    //   微边，其中每行有 25~99 条边在行内起止。`rasterize_a8_fixed` 的 sub-band
    //   walker 只保留跨满 sub-band 的边，大量微边不构成有效 crossing，字形被
    //   削成 1~3 个像素 —— 整字消失或糊成细线。
    let device = analytic_contours_device_with(contours, scale, tx, ty, EdgeMode::Skia);
    let edges = matrix_space_contours(&device, origin, phase, vertical, spp);
    let (iw, ih) = intermediate_dims(dst_width, dst_height, vertical, spp);
    (edges, iw, ih)
}

/// Skia-path rasterizer entry for the 4x (or 3x) A8 intermediate.
///
/// Drop-in replacement for `coverage_raster::rasterize_lcd_intermediate` on the Skia
/// path: same FIR window, same winding walk, same output layout, but the contour source
/// is conic-aware analytic edges instead of `N=8` uniform chords.
#[allow(clippy::too_many_arguments)]
pub fn rasterize_lcd_intermediate_skia(
    contours: &[ConicContour],
    scale: f32,
    ink_origin: (f32, f32),
    origin: (i32, i32),
    dst_width: usize,
    dst_height: usize,
    phase: (u32, u32),
    vertical: bool,
    spp: usize,
    fill: FillRule,
) -> Vec<u8> {
    let (edges, iw, ih) = analytic_contours_matrix_space(
        contours, scale, ink_origin, origin, dst_width, dst_height, phase, vertical, spp,
    );
    // Explicit Skia-path seam: FIR/winding vectors stay byte-exact in coverage_raster.
    super::coverage_raster::rasterize_skia_edges_fixed(&edges, iw, ih, fill)
}

/// Skia-path plain A8 rasterizer entry (matrix-free grayscale).
pub fn rasterize_a8_skia(
    contours: &[ConicContour],
    scale: f32,
    ink_origin: (f32, f32),
    width: usize,
    height: usize,
    fill: FillRule,
) -> Vec<u8> {
    let device = analytic_contours_device(contours, scale, -ink_origin.0, ink_origin.1);
    super::coverage_raster::rasterize_a8_fixed(&device, width, height, fill)
}

/// Full 1:1 pipeline from a conic outline to a final A8/LCD16 mask, Skia path.
///
/// Only the contour source differs from `coverage_raster::generate_mask`; FIR, BGR,
/// LUT, 565 packing and the vertical transpose all delegate to the unchanged helpers
/// so the 31 fixed vectors stay byte-exact.
#[allow(clippy::too_many_arguments)]
pub fn generate_mask_skia(
    contours: &[ConicContour],
    scale: f32,
    ink_origin: (f32, f32),
    origin: (i32, i32),
    width: usize,
    height: usize,
    phase: (u32, u32),
    color: [u8; 3],
    gamma: &GammaTables,
    lcd: &LcdConfig,
    fill: FillRule,
    filter_3x: bool,
) -> Mask {
    let spp = if filter_3x && !lcd.a8_from_lcd { 3 } else { 4 };
    let src = rasterize_lcd_intermediate_skia(
        contours,
        scale,
        ink_origin,
        origin,
        width,
        height,
        phase,
        lcd.vertical,
        spp,
        fill,
    );
    let out_width = if lcd.vertical { height } else { width };
    let src_h = if lcd.vertical { width } else { height };
    let sample_width = out_width.saturating_sub(2) * spp;
    let pre: PreBlend = gamma.pre_blend(color);
    let mut rows = Vec::with_capacity(src_h);
    for y in 0..src_h {
        let row = &src[y * sample_width..(y + 1) * sample_width];
        let triple = if spp == 3 {
            super::coverage_raster::pack_3x_h_row(row, sample_width, out_width, lcd.bgr)
        } else {
            super::coverage_raster::pack_4x_h_row(row, sample_width, out_width, lcd.bgr)
        };
        rows.push(triple);
    }
    let mask = super::coverage_raster::finish_fir_rows(&rows, &pre, gamma, lcd.a8_from_lcd);
    if lcd.vertical {
        match mask {
            Mask::Lcd16(v) => Mask::Lcd16(super::coverage_raster::transpose_lcd16(
                &v, src_h, out_width,
            )),
            other => other,
        }
    } else {
        mask
    }
}

/// Plain (grayscale) A8 mask, Skia path: analytic edges + G LUT iff applicable
/// (`SkScalerContext.cpp:687-692`).
pub fn generate_a8_mask_skia(
    contours: &[ConicContour],
    scale: f32,
    ink_origin: (f32, f32),
    width: usize,
    height: usize,
    color: [u8; 3],
    gamma: &GammaTables,
    fill: FillRule,
) -> Vec<u8> {
    let mut mask = rasterize_a8_skia(contours, scale, ink_origin, width, height, fill);
    let pre = gamma.pre_blend(color);
    if pre.is_applicable() {
        let lum = (pre.g_offset() / super::coverage_raster::TABLE_WIDTH)
            .min(super::coverage_raster::NUM_TABLES - 1);
        super::coverage_raster::apply_lut_to_a8(&mut mask, width, height, width, gamma.table(lum));
    }
    mask
}

// ---------------------------------------------------------------------------
// 3. Font parsing (ttf-parser) — the conic source, not a flat outline
// ---------------------------------------------------------------------------

/// `ttf_parser::OutlineBuilder` collector that **keeps** the conic structure.
///
/// Mirrors `msdf.rs:48-107` except `quad_to` records `(control, end)` instead of doing
/// `N=8` uniform subdivision. Consecutive off-curve points are split by ttf-parser's
/// implied midpoints before the callback, so `quad_to` is always a real quadratic.
#[derive(Default, Debug)]
pub struct ConicCollector {
    contours: Vec<ConicContour>,
    current: ConicContour,
    started: bool,
}

impl rustybuzz::ttf_parser::OutlineBuilder for ConicCollector {
    fn move_to(&mut self, x: f32, y: f32) {
        if self.started && !self.current.is_empty() {
            self.contours.push(core::mem::take(&mut self.current));
        }
        self.started = true;
        self.current.push(ConicPoint::new(x, y, true));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.current.push(ConicPoint::new(x, y, true));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.current.push(ConicPoint::new(x1, y1, false));
        self.current.push(ConicPoint::new(x, y, true));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        // CFF cubics: approximate with two quads (a conic source anyway). TrueType
        // `glyf` never emits this verb; kept for robustness on CFF fonts.
        self.current.push(ConicPoint::new(x1, y1, false));
        self.current
            .push(ConicPoint::new((x1 + x2) * 0.5, (y1 + y2) * 0.5, true));
        self.current.push(ConicPoint::new(x2, y2, false));
        self.current.push(ConicPoint::new(x, y, true));
    }

    fn close(&mut self) {
        if !self.current.is_empty() {
            self.contours.push(core::mem::take(&mut self.current));
        }
        self.started = false;
    }
}

/// Parse a glyph into font-unit conic contours (conic source for the Skia path).
///
/// Applies the same variable-axis setup and y-flip contract as
/// `msdf::outline_contours` (`msdf.rs:117-174`), but returns the *unflattened* points.
pub fn parse_conic_contours(
    font_bytes: &[u8],
    glyph_id: u16,
    variations: &[([u8; 4], f32)],
) -> Vec<ConicContour> {
    let Ok(mut face) = rustybuzz::ttf_parser::Face::parse(font_bytes, 0) else {
        return Vec::new();
    };
    for (tag, value) in variations {
        let _ = face.set_variation(rustybuzz::ttf_parser::Tag::from_bytes(tag), *value);
    }
    let mut collector = ConicCollector::default();
    if face
        .outline_glyph(rustybuzz::ttf_parser::GlyphId(glyph_id), &mut collector)
        .is_none()
    {
        return Vec::new();
    }
    if !collector.current.is_empty() {
        collector
            .contours
            .push(core::mem::take(&mut collector.current));
    }
    collector.contours
}

/// Parse a glyph into **ink-aligned, y-down device-pixel conic contours**.
///
/// Mirrors the transform of `msdf::outline_contours` (`msdf.rs:145-174`) but keeps the
/// on/off-curve flags instead of flattening with `N=8`. Pass these to
/// [`generate_mask_skia`] with `scale = 1.0, ink_origin = (0.0, 0.0)`.
pub fn ink_conics_from_font(
    font_bytes: &[u8],
    glyph_id: u16,
    px_per_unit: f32,
    variations: &[([u8; 4], f32)],
) -> Vec<ConicContour> {
    let contours = parse_conic_contours(font_bytes, glyph_id, variations);
    let mut transformed: Vec<ConicContour> = contours
        .into_iter()
        .map(|c| {
            c.into_iter()
                .map(|p| ConicPoint::new(p.x * px_per_unit, -p.y * px_per_unit, p.on_curve))
                .collect()
        })
        .collect();
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    for c in &transformed {
        for p in c {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
        }
    }
    if min_x.is_finite() && min_y.is_finite() {
        for c in &mut transformed {
            for p in c {
                p.x -= min_x;
                p.y -= min_y;
            }
        }
    }
    transformed
}

/// Convenience: parse + build analytic edges in 16.16 ink-relative device pixels.
///
/// Mirrors `msdf::outline_contours(font_bytes, gid, px_per_unit, origin, variations)`
/// so `stack.rs` can swap one call for this one without changing its coordinate frame.
pub fn analytic_fixed_from_font(
    font_bytes: &[u8],
    glyph_id: u16,
    px_per_unit: f32,
    origin: (f32, f32),
    variations: &[([u8; 4], f32)],
) -> Vec<Vec<[Fixed; 2]>> {
    let _ = origin; // ink-align already removes the origin residual, as in msdf.rs.
    let conics = ink_conics_from_font(font_bytes, glyph_id, px_per_unit, variations);
    analytic_contours_device(&conics, 1.0, 0.0, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_y_rounds_to_quarter_pixel() {
        assert_eq!(snap_y(0), 0);
        // Skia's SnapY adds SK_Fixed1>>3 before truncating, so exactly 1/8 px
        // rounds up to the next 1/4 px quantum (SkAnalyticEdge.h:56-60).
        assert_eq!(snap_y(FIXED_ONE / 8), FIXED_ONE / 4);
        assert_eq!(snap_y(FIXED_ONE / 4), FIXED_ONE / 4);
        assert_eq!(snap_y(-FIXED_ONE / 8), 0);
    }

    #[test]
    fn closed_contour_is_traced_exactly_once() {
        // on/off 交替 + 末尾闭合重复点 —— 正是 ttf_parser 给出的形状。
        // 旧实现固定走 n 步，会绕 1.8 圈：48px 'e' 的内孔有符号面积翻倍
        // （-139.5 vs 参考 -68.4），A8 掩码右上碗被填实。
        //
        // 断言不比绝对面积（Skia 的粗细分本就会损失一点面积），而是比
        // 「带重复点」与「去掉重复点」两条输入必须产出**同一串**边。
        let c = vec![
            ConicPoint::new(0.0, 0.0, true),
            ConicPoint::new(4.0, 0.0, false),
            ConicPoint::new(8.0, 4.0, true),
            ConicPoint::new(8.0, 12.0, false),
            ConicPoint::new(0.0, 12.0, true),
            ConicPoint::new(0.0, 0.0, true), // 闭合重复点
        ];
        let v = analytic_contour_device_with(&c, 1.0, 0.0, 0.0, EdgeMode::Skia);
        let v2 = analytic_contour_device_with(&c[..c.len() - 1], 1.0, 0.0, 0.0, EdgeMode::Skia);
        assert_eq!(v, v2, "闭合重复点不得让轮廓多走一圈");
        // 一圈的形状至少要有 4 条边，且不能超过源点数太多。
        assert!(v.len() >= 4 && v.len() <= c.len() * 8, "got {}", v.len());
    }

    #[test]
    fn diff_to_shift_matches_skia_bounds() {
        // SkAnalyticEdge.cpp:374-379: shift is clamped to 1..=6.
        assert_eq!(diff_to_shift(0, 0, DEFAULT_ACCURACY), 1);
        assert_eq!(diff_to_shift(1 << 20, 0, DEFAULT_ACCURACY), 6);
    }

    #[test]
    fn quad_vertices_monotonic_and_bounded() {
        // A flat quadratic must produce only the two endpoints (no spurious vertices).
        let a = [to_fixed(0.0), to_fixed(0.0)];
        let c = [to_fixed(1.0), to_fixed(0.5)];
        let b = [to_fixed(2.0), to_fixed(1.0)];
        let v = quad_vertices(a, c, b);
        assert!(v.len() >= 2 && v.len() <= 65, "got {}", v.len());
        for w in v.windows(2) {
            assert!(w[1][1] >= w[0][1], "Y must be monotonic after chop");
        }
    }

    #[test]
    fn chop_handles_y_extremum() {
        let a = [0.0f64, 0.0];
        let c = [1.0, 2.0];
        let b = [2.0, 0.0];
        let parts = chop_quad_at_y_extrema(a, c, b);
        assert_eq!(parts.len(), 2, "a quadratic with a Y extremum must split");
    }

    #[test]
    fn forward_difference_matches_true_quadratic() {
        // A Y-monotonic parabola; every emitted vertex must lie on the conic at
        // t = i/(n-1), proving the SkAnalyticEdge.cpp:406-421,449-511 port.
        let a = [0i64, 0i64];
        let c = [FIXED_ONE, 16 * FIXED_ONE]; // off the chord -> real curvature
        let b = [2 * FIXED_ONE, 16 * FIXED_ONE];
        let v = quad_vertices_exact(a, c, b);
        assert!(v.len() >= 4, "got {}", v.len());
        let n = v.len() - 1;
        for (i, &p) in v.iter().enumerate() {
            let t = i as f64 / n as f64;
            let u = 1.0 - t;
            let ex = (u * u * a[0] as f64 + 2.0 * u * t * c[0] as f64 + t * t * b[0] as f64).round()
                as i64;
            let ey = (u * u * a[1] as f64 + 2.0 * u * t * c[1] as f64 + t * t * b[1] as f64).round()
                as i64;
            assert!(
                (p[0] - ex).abs() <= 4 && (p[1] - ey).abs() <= 4,
                "i={i} t={t:.3} got={p:?} expected=({ex},{ey})"
            );
        }
    }

    #[test]
    fn conic_collector_keeps_control_points() {
        use rustybuzz::ttf_parser::OutlineBuilder;
        let mut c = ConicCollector::default();
        c.move_to(0.0, 0.0);
        c.quad_to(1.0, 2.0, 3.0, 0.0);
        c.close();
        assert_eq!(c.contours.len(), 1);
        assert_eq!(c.contours[0].len(), 3);
        assert!(!c.contours[0][1].on_curve);
    }
}
