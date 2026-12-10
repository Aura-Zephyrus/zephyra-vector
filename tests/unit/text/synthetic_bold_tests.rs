use super::*;

#[test]
fn outward_offset_expands_a_square_on_all_sides() {
    let square = vec![vec![(2.0, 2.0), (8.0, 2.0), (8.0, 8.0), (2.0, 8.0)]];
    let bold = offset_contours(&square, 1.5);
    assert_eq!(bold.len(), 1);
    let xs: Vec<f32> = bold[0].iter().map(|p| p.0).collect();
    let ys: Vec<f32> = bold[0].iter().map(|p| p.1).collect();
    assert!((xs.iter().copied().fold(f32::MAX, f32::min) - 0.5).abs() < 1e-5);
    assert!((xs.iter().copied().fold(f32::MIN, f32::max) - 9.5).abs() < 1e-5);
    assert!((ys.iter().copied().fold(f32::MAX, f32::min) - 0.5).abs() < 1e-5);
    assert!((ys.iter().copied().fold(f32::MIN, f32::max) - 9.5).abs() < 1e-5);
}

#[test]
fn zero_distance_keeps_geometry_identical() {
    let c = vec![vec![(0.0, 0.0), (3.0, 0.0), (3.0, 4.0)]];
    assert_eq!(offset_contours(&c, 0.0), c);
}

#[test]
fn rasterized_coverage_is_solid_inside_and_empty_outside() {
    let square = vec![vec![(3.0, 3.0), (8.0, 3.0), (8.0, 8.0), (3.0, 8.0)]];
    let cov = rasterize_contours(&square, 12, 12);
    assert_eq!(cov[5 * 12 + 5], 255, "interior must be solid");
    assert_eq!(cov[12 + 1], 0, "corner must be empty");
    assert_eq!(cov[9 * 12 + 9], 0, "bottom-right must be empty");
}

#[test]
fn nonzero_winding_keeps_a_hole() {
    let outer = vec![(1.0, 1.0), (11.0, 1.0), (11.0, 11.0), (1.0, 11.0)];
    // Opposite winding to the outer contour ⇒ a real TrueType counter.
    let inner = vec![(4.0, 4.0), (4.0, 8.0), (8.0, 8.0), (8.0, 4.0)];
    let cov = rasterize_contours(&[outer, inner], 12, 12);
    assert_eq!(cov[6 * 12 + 6], 0, "counter must stay hollow");
    assert_eq!(cov[2 * 12 + 6], 255, "ring must be solid");
}

/// 2026-12-10 回归（用户 22:00 追贴「要」覀 框顶横的洞）：合成粗体必须让
/// **孔收缩**（= 孔壁长胖），而不是把孔撑大。修复前孔反向长大，密字形的
/// 细横画被啃出 28 纹素的洞。
#[test]
fn a_counter_shrinks_while_the_ring_thickens() {
    // 外框顺时针（y 向下 = 正面积），孔逆时针（负面积）—— TrueType 约定。
    let outer = vec![(1.0, 1.0), (21.0, 1.0), (21.0, 21.0), (1.0, 21.0)];
    let inner = vec![(6.0, 6.0), (6.0, 16.0), (16.0, 16.0), (16.0, 6.0)];
    let bold = offset_contours(&[outer.clone(), inner.clone()], 2.0);
    // 两条轮廓都还在（filter len>=3）。
    assert_eq!(bold.len(), 2, "外框与孔都应保留");
    let bbox = |c: &[(f32, f32)]| {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in c {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        (x0, y0, x1, y1)
    };
    let (ox0, oy0, ox1, oy1) = bbox(&bold[0]);
    assert!(
        (ox0 - -1.0).abs() < 1e-4 && (ox1 - 23.0).abs() < 1e-4,
        "外框应向外扩 2：({ox0},{oy0})..({ox1},{oy1})"
    );
    let (ix0, iy0, ix1, iy1) = bbox(&bold[1]);
    assert!(
        (ix0 - 8.0).abs() < 1e-4 && (ix1 - 14.0).abs() < 1e-4,
        "孔应向内缩 2：({ix0},{iy0})..({ix1},{iy1})，修复前会长到 4..18"
    );
    // 环宽 = 外扩量 + 孔缩量 = 4（修复前只有外扩 2）。
    let ring = ix0 - ox0;
    assert!(
        (ring - 9.0).abs() < 1e-4,
        "修正后环宽 {ring} 应为 9（原环 5 + 外扩 2 + 孔缩 2）"
    );
}

/// 嵌套奇偶判孔：字内字（墨里包孔、孔里再包墨）第三层是墨，必须外扩。
#[test]
fn nesting_parity_decides_which_contours_are_counters() {
    // 层 0：外框（墨）。
    let l0 = vec![(0.0, 0.0), (30.0, 0.0), (30.0, 30.0), (0.0, 30.0)];
    // 层 1：孔。
    let l1 = vec![(5.0, 5.0), (5.0, 25.0), (25.0, 25.0), (25.0, 5.0)];
    // 层 2：孔里的墨岛（如"回"字内的口）—— 奇数层包含 ⇒ 其实是墨。
    let l2 = vec![(10.0, 10.0), (20.0, 10.0), (20.0, 20.0), (10.0, 20.0)];
    let bold = offset_contours(&[l0, l1, l2], 2.0);
    assert_eq!(bold.len(), 3, "三层轮廓都应保留");
    let xs0: Vec<f32> = bold[0].iter().map(|p| p.0).collect();
    assert!(
        (xs0.iter().copied().fold(f32::MAX, f32::min) - -2.0).abs() < 1e-4,
        "层 0 外框应外扩"
    );
    let xs1: Vec<f32> = bold[1].iter().map(|p| p.0).collect();
    assert!(
        (xs1.iter().copied().fold(f32::MAX, f32::min) - 7.0).abs() < 1e-4,
        "层 1 孔应内缩（5 -> 7）"
    );
    let xs2: Vec<f32> = bold[2].iter().map(|p| p.0).collect();
    assert!(
        (xs2.iter().copied().fold(f32::MAX, f32::min) - 8.0).abs() < 1e-4,
        "层 2 墨岛应外扩（10 -> 8）—— 嵌套奇偶判对它是墨"
    );
}
