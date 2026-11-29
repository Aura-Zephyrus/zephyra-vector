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
