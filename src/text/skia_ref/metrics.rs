//! §5.3 crop metrics, transcribed from the existing measurement script so the
//! reference and the ON capture are judged with one definition.
//!
//! Source: `zephyra-gallery/docs/visual-diagnosis/analyze_aa.py:17-76`
//! (`text_metrics`) and `docs/skia-shader/ab_metrics.py:34-54`.
//! No image I/O here — the harness supplies RGB bytes.

/// sRGB -> linear, `analyze_aa.py:17-19` (BT.709 weights at `:14`).
pub fn srgb_to_linear_u8(rgb: [u8; 3]) -> [f32; 3] {
    let mut out = [0.0; 3];
    for i in 0..3 {
        let c = rgb[i] as f32 / 255.0;
        out[i] = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
    }
    out
}

fn luma(rgb: [u8; 3]) -> f32 {
    let l = srgb_to_linear_u8(rgb);
    0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
}

/// Luminance-normalised coverage, `analyze_aa.py:59-60`.
pub fn coverage_of_pixel(pixel: [u8; 3], bg: [u8; 3], text: [u8; 3]) -> f32 {
    let bl = luma(bg);
    let tl = luma(text);
    ((luma(pixel) - bl) / (tl - bl)).clamp(0.0, 1.0)
}

/// Consecutive true runs over rows and columns, `analyze_aa.py:31-45`.
pub fn run_mean(mask: &[bool], width: usize, height: usize) -> f32 {
    let mut total = 0usize;
    let mut count = 0usize;
    let mut scan_row = |row: &[bool]| {
        let mut i = 0;
        while i < row.len() {
            if row[i] {
                let mut j = i + 1;
                while j < row.len() && row[j] {
                    j += 1;
                }
                total += j - i;
                count += 1;
                i = j;
            } else {
                i += 1;
            }
        }
    };
    for y in 0..height {
        scan_row(&mask[y * width..(y + 1) * width]);
    }
    for x in 0..width {
        let mut col = vec![false; height];
        for y in 0..height {
            col[y] = mask[y * width + x];
        }
        scan_row(&col);
    }
    if count == 0 {
        0.0
    } else {
        total as f32 / count as f32
    }
}

/// The three §5.3 metrics on a coverage array, matching `analyze_aa.py:61-76`.
pub struct Metrics {
    pub fringe_pct: f32,
    pub run_mean: f32,
    pub g95: f32,
    pub mass: f32,
    pub core_pct: f32,
    pub solid_pct: f32,
    pub pixels: usize,
}

pub fn metrics_from_coverage(cov: &[f32], width: usize, height: usize) -> Metrics {
    let mut fringe = 0usize;
    let mut core = 0usize;
    let mut solid = 0usize;
    let mut mass = 0.0f32;
    let core_mask: Vec<bool> = cov.iter().map(|&c| c > 0.5).collect();
    for &c in cov {
        mass += c;
        if c > 0.1 && c <= 0.9 {
            fringe += 1;
        }
        if c > 0.5 {
            core += 1;
        }
        if c > 0.9 {
            solid += 1;
        }
    }
    let rl = run_mean(&core_mask, width, height);
    // np.gradient + hypot, restricted to cov > 0.05 with non-zero gradient.
    // Coordinate order is (y, x) as in numpy; both are computed at cell centres.
    let mut gradients = Vec::with_capacity(cov.len());
    for y in 0..height {
        for x in 0..width {
            if cov[y * width + x] <= 0.05 {
                continue;
            }
            let xl = if x > 0 {
                cov[y * width + x - 1]
            } else {
                cov[y * width + x]
            };
            let xr = if x + 1 < width {
                cov[y * width + x + 1]
            } else {
                cov[y * width + x]
            };
            let yu = if y > 0 {
                cov[(y - 1) * width + x]
            } else {
                cov[y * width + x]
            };
            let yd = if y + 1 < height {
                cov[(y + 1) * width + x]
            } else {
                cov[y * width + x]
            };
            let gx = if width > 1 { (xr - xl) / 2.0 } else { 0.0 };
            let gy = if height > 1 { (yd - yu) / 2.0 } else { 0.0 };
            let g = (gx * gx + gy * gy).sqrt();
            if g > 0.0 {
                gradients.push(g);
            }
        }
    }
    gradients.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let g95 = if gradients.is_empty() {
        0.0
    } else {
        // numpy's linear-interpolated percentile.
        let pos = 0.95 * (gradients.len() - 1) as f32;
        let lo = pos.floor() as usize;
        let hi = pos.ceil() as usize;
        let frac = pos - lo as f32;
        gradients[lo] * (1.0 - frac) + gradients[hi] * frac
    };
    let n = cov.len() as f32;
    Metrics {
        fringe_pct: if n == 0.0 {
            0.0
        } else {
            100.0 * fringe as f32 / n
        },
        run_mean: rl,
        g95,
        mass: if n == 0.0 { 0.0 } else { mass / n },
        core_pct: if n == 0.0 {
            0.0
        } else {
            100.0 * core as f32 / n
        },
        solid_pct: if n == 0.0 {
            0.0
        } else {
            100.0 * solid as f32 / n
        },
        pixels: cov.len(),
    }
}

/// §5.3 bands: fringe ±1.0pp, g95 ±0.05, runMean relative ≤3%.
pub fn band_verdict(reference: &Metrics, ours: &Metrics) -> (bool, bool, bool, bool) {
    let fringe = (ours.fringe_pct - reference.fringe_pct).abs() <= 1.0;
    let g95 = (ours.g95 - reference.g95).abs() <= 0.05;
    let run = if reference.run_mean.abs() < 1e-6 {
        ours.run_mean.abs() < 1e-6
    } else {
        ((ours.run_mean / reference.run_mean) - 1.0).abs() <= 0.03
    };
    let cover = true; // coverage byte diff is reported separately by the harness
    (fringe, run, g95, cover)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_endpoints() {
        let bg = [21u8, 28, 39];
        let text = [231u8, 240, 244];
        assert!(coverage_of_pixel(bg, bg, text).abs() < 1e-6);
        assert!((coverage_of_pixel(text, bg, text) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn run_lengths_are_both_axes() {
        let w = 3usize;
        let h = 2usize;
        let m = [true, true, false, true, false, false];
        // rows: 2 + 1; cols: 2 + 1 + 0 => total 6 over 4 runs = 1.5
        assert!((run_mean(&m, w, h) - 1.5).abs() < 1e-6);
    }
}
