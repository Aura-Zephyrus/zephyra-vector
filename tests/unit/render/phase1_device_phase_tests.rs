//! 阶段 1 — device-pixel phase alignment 的纯 Rust 单元验证（无构建、无 GPU）。
//!
//! 钉住的东西只有一条：采样点必须落在**设备像素网格**
//! `floor(clip.x) + {1/8,3/8,5/8,7/8}` 上，`sample_bias_px = floor(clip.x) - clip.x`
//! 把片元位置换算到该网格。这里把 HLSL / WGSL / CPU oracle 的同一份公式用 f32
//! 重演，和「直接从设备像素网格算出来」的解析参考逐像素比，门限 ±1/255
//! （WP9 / P23）。
//!
//! 同一字形在 phase 0/1/2/3（字形小数 x = 0, 1/4, 1/2, 3/4）下分别求覆盖率数组；
//! 另外覆盖「片元不在像素中心」的情形（此时旧的 quad-centre 采样会偏出一个
//! 子样本，而设备网格锚定不会）——那才是这次相位修正真正生效的地方。

use super::FIR_B;
use super::FIR_G;
use super::FIR_R;

/// 与 `quad::AA_BAND` / HLSL `aa = max(..., w)` 同档的小字过渡半宽。
const AA: f32 = 0.75;
/// 伪粗体阈值偏移：本测试用普通字重，保持 0（语义不变）。
const EMB: f32 = 0.0;
/// 单条竖直笔边缘在图集局部坐标里的位置（px），SDF 零交叉在此。
const EDGE_X: f32 = 4.25;

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// MSDF  reconstructed distance：边缘处 0.5，向左递增、向右递减（1 px 坡度）。
fn sdf(glyph_x: f32) -> f32 {
    0.5 + (EDGE_X - glyph_x)
}

fn coverage_at(glyph_x: f32) -> f32 {
    smoothstep(0.5 - AA - EMB, 0.5 + AA - EMB, sdf(glyph_x))
}

/// 和着色器逐项同式的偏置：`floor(clip.x) - clip.x`。
fn sample_bias_px(clip_x: f32) -> f32 {
    clip_x.floor() - clip_x
}

/// HLSL/WGSL/CPU 的 mode 2 采样链。UV 单位取「设备像素」（duv_dx = 1），
/// 于是 `uv = clip.x - glyph_offset`，采样点 `uv + duv_dx * off`。
fn shader_coverage_4x(clip_x: f32, glyph_offset: f32) -> f32 {
    let uv = clip_x - glyph_offset;
    let bias = sample_bias_px(clip_x);
    let mut c = 0.0f32;
    for k in 0..4 {
        let off = bias + (k as f32 + 0.5) * 0.25;
        c += coverage_at(uv + off);
    }
    c * 0.25
}

/// 解析参考：直接从设备像素网格 `floor(clip.x) + s` 求 4 子样本均值。
/// 与片元落在像素内什么位置**无关** —— 这正是 device-pixel grid 的定义。
fn analytic_coverage_4x(clip_x: f32, glyph_offset: f32) -> f32 {
    let grid = clip_x.floor();
    let mut c = 0.0f32;
    for k in 0..4 {
        let s = (k as f32 + 0.5) * 0.25;
        c += coverage_at(grid + s - glyph_offset);
    }
    c * 0.25
}

/// 阶段 0 的 quad-centre 采样（仅作反例对照，不在任何源文件里）。
fn legacy_coverage_4x(clip_x: f32, glyph_offset: f32) -> f32 {
    let uv = clip_x - glyph_offset;
    let mut c = 0.0f32;
    for k in 0..4 {
        let off = (k as f32 - 1.5) * 0.25;
        c += coverage_at(uv + off);
    }
    c * 0.25
}

/// HLSL/WGSL/CPU mode 3/4 的 12-tap FIR 采样链（dir = ±1 原样保留）。
fn shader_lcd_coverage(clip_x: f32, glyph_offset: f32, dir: f32, fir: &[f32; 12]) -> f32 {
    let uv = clip_x - glyph_offset;
    let bias = sample_bias_px(clip_x);
    let mut v = 0.0f32;
    for (k, &coef) in fir.iter().enumerate() {
        let off = bias + dir * (k as f32 - 5.5) * 0.25;
        v += coef * (coverage_at(uv + off) / 256.0);
    }
    v.min(1.0)
}

/// 解析参考：FIR taps 同样钉在设备像素网格上。
fn analytic_lcd_coverage(clip_x: f32, glyph_offset: f32, dir: f32, fir: &[f32; 12]) -> f32 {
    let grid = clip_x.floor();
    let mut v = 0.0f32;
    for (k, &coef) in fir.iter().enumerate() {
        let device_x = grid + dir * (k as f32 - 5.5) * 0.25;
        v += coef * (coverage_at(device_x - glyph_offset) / 256.0);
    }
    v.min(1.0)
}

fn err_255(a: f32, b: f32) -> f32 {
    (a - b).abs() * 255.0
}

/// 主门禁：同一字形的 phase 0..3，4x 覆盖率逐像素误差 ≤ ±1/255。
#[test]
fn device_phase_4x_coverage_matches_analytic_grid_at_all_phases() {
    let mut worst = 0.0f32;
    for phase in 0..4 {
        // 2-bit X phase = 字形小数位置 floor(4*frac)；这里取各桶代表点 0/¼/½/¾。
        let glyph_offset = phase as f32 * 0.25;
        let (mut shader, mut analytic, mut errors) = (Vec::new(), Vec::new(), Vec::new());
        for pixel in 2..8 {
            let clip_x = pixel as f32 + 0.5; // SV_Position 在像素中心
            let s = shader_coverage_4x(clip_x, glyph_offset);
            let r = analytic_coverage_4x(clip_x, glyph_offset);
            let e = err_255(s, r);
            worst = worst.max(e);
            shader.push(s);
            analytic.push(r);
            errors.push(e);
        }
        eprintln!(
            "PHASE {phase} offset={glyph_offset:.3}: shader={shader:?} analytic={analytic:?} err/255={errors:?}"
        );
        assert!(
            errors.iter().all(|&e| e <= 1.0),
            "phase {phase} 的 4x 覆盖率超出 ±1/255：err/255={errors:?}"
        );
    }
    eprintln!("device_phase_4x worst err/255 = {worst:.6}");
}

/// 片元不在像素中心时，设备网格锚定仍与解析参考一致，而旧的 quad-centre 采样会偏。
#[test]
fn device_grid_phase_is_independent_of_fragment_position() {
    let glyph_offset = 0.25; // phase 1
    for frac in [0.25f32, 0.75] {
        let mut worst_new = 0.0f32;
        let mut worst_legacy = 0.0f32;
        for pixel in 2..8 {
            let clip_x = pixel as f32 + frac;
            let r = analytic_coverage_4x(clip_x, glyph_offset);
            worst_new = worst_new.max(err_255(shader_coverage_4x(clip_x, glyph_offset), r));
            worst_legacy = worst_legacy.max(err_255(legacy_coverage_4x(clip_x, glyph_offset), r));
        }
        eprintln!(
            "FRAG frac={frac:.2}: new worst err/255={worst_new:.6}, legacy worst err/255={worst_legacy:.6}"
        );
        assert!(
            worst_new <= 1.0,
            "frac={frac} 的设备网格锚定误差 {worst_new} > 1/255"
        );
        assert!(
            worst_legacy > 1.0,
            "frac={frac} 的旧 quad-centre 采样与解析参考一致 —— 相位反例未生效，测试本身失效"
        );
    }
}

/// LCD mode 3/4：phase 0..3 × R/G/B，逐像素误差 ≤ ±1/255。
#[test]
fn device_phase_lcd_fir_matches_analytic_grid_at_all_phases() {
    let mut worst = 0.0f32;
    for phase in 0..4 {
        let glyph_offset = phase as f32 * 0.25;
        let mut per_channel = Vec::new();
        for (name, fir) in [("R", FIR_R), ("G", FIR_G), ("B", FIR_B)] {
            let (mut shader, mut analytic, mut errors) = (Vec::new(), Vec::new(), Vec::new());
            for pixel in 2..8 {
                let clip_x = pixel as f32 + 0.5;
                let s = shader_lcd_coverage(clip_x, glyph_offset, 1.0, &fir);
                let r = analytic_lcd_coverage(clip_x, glyph_offset, 1.0, &fir);
                let e = err_255(s, r);
                worst = worst.max(e);
                shader.push(s);
                analytic.push(r);
                errors.push(e);
            }
            eprintln!(
                "LCD PHASE {phase} {name}: shader={shader:?} analytic={analytic:?} err/255={errors:?}"
            );
            assert!(
                errors.iter().all(|&e| e <= 1.0),
                "LCD phase {phase} {name} 超出 ±1/255：{errors:?}"
            );
            per_channel.push((name, errors));
        }
        let _ = per_channel;
    }
    eprintln!("device_phase_lcd worst err/255 = {worst:.6}");
}

/// FIR 的加权中心必须正好是像素内的 1/6、1/2、5/6（BGR 只镜像 taps 方向）。
#[test]
fn lcd_fir_channel_centres_are_one_sixth_half_five_sixths() {
    let centre = |fir: &[f32; 12]| -> f64 {
        let sum: f64 = fir.iter().map(|&v| v as f64).sum();
        let weighted: f64 = fir
            .iter()
            .enumerate()
            .map(|(k, &v)| v as f64 * (k as f64 - 5.5) * 0.25)
            .sum();
        0.5 + weighted / sum
    };
    let (r, g, b) = (centre(&FIR_R), centre(&FIR_G), centre(&FIR_B));
    eprintln!("FIR centres: R={r:.9} G={g:.9} B={b:.9}");
    // FIR 系数是 Skia 的整数字节（/256），加权中心不可能精确落在 1/6、5/6：
    // 实测 R≈0.171、B≈0.829，残差 ~0.0043 px。判据取 1/24 px —— 也就是
    // 1/6 与旧中心 1/8 的中点：R 必须更靠近 1/6 而不是旧的 1/8，B 同理。
    // 覆盖率误差门禁仍是下面那条的 ±1/255，与这里的位置容差无关。
    assert!((r - 1.0 / 6.0).abs() < 1.0 / 24.0, "R 中心不在 1/6 桶内");
    assert!((g - 1.0 / 2.0).abs() < 1.0 / 24.0, "G 中心不在 1/2 桶内");
    assert!((b - 5.0 / 6.0).abs() < 1.0 / 24.0, "B 中心不在 5/6 桶内");
}

/// 三份源（HLSL / WGSL / CPU oracle）必须都带同一份相位公式；只改一处会让
/// GPU 与 `--dump-cpu` 分叉，而那种错误在真机上只会表现为「小字忽清楚忽糊」。
#[test]
fn device_phase_formula_is_mirrored_in_all_three_sources() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shaders");
    let hlsl =
        std::fs::read_to_string(dir.join("hlsl").join("shade.hlsli")).expect("读 shade.hlsli 失败");
    let wgsl_part =
        std::fs::read_to_string(dir.join("wgsl").join("10_shade.wgsl.part")).expect("读 WGSL 失败");

    for (label, ok) in [
        (
            "HLSL bias",
            hlsl.contains("float sample_bias_px = floor(i.clip.x) - i.clip.x;"),
        ),
        (
            "WGSL bias",
            wgsl_part.contains("let sample_bias_px = floor(i.clip.x) - i.clip.x;"),
        ),
        (
            "HLSL 4x grid",
            hlsl.contains("float off = sample_bias_px + (float(k) + 0.5f) * 0.25f;"),
        ),
        (
            "WGSL 4x grid",
            wgsl_part.contains("let off = sample_bias_px + (f32(k) + 0.5) * 0.25;"),
        ),
        (
            "HLSL LCD grid",
            hlsl.contains("float off = sample_bias_px + dir * (float(k) - 5.5f) * 0.25f;"),
        ),
        (
            "WGSL LCD grid",
            wgsl_part.contains("let off = sample_bias_px + dir * (f32(k) - 5.5) * 0.25;"),
        ),
    ] {
        assert!(ok, "{label} 相位公式丢失（三份源必须镜像）");
    }
}
