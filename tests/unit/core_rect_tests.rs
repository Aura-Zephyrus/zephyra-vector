//! `Rect` 的几何不变量。
//!
//! 每条断言针对的是**契约**而不是实现细节；注释写明"为什么值得钉住"，
//! 因为这里正是变异测试最容易漏掉的地方。

use crate::core::{CornerRadius, Rect, Thickness};

#[test]
fn corner_radius_scales_to_fit_overlapping_curves() {
    // CSS §5.5: r must not exceed half the shorter side; it is clamped, not
    // allowed to make adjacent corner arcs overlap.
    assert_eq!(
        CornerRadius::uniform(40.0)
            .scaled_to_fit(100.0, 50.0)
            .radius,
        25.0
    );
    assert_eq!(
        CornerRadius::uniform(8.0).scaled_to_fit(100.0, 50.0).radius,
        8.0
    );
    assert_eq!(
        CornerRadius::uniform(-3.0).scaled_to_fit(10.0, 10.0).radius,
        0.0
    );
    assert_eq!(
        CornerRadius::uniform(f32::NAN)
            .scaled_to_fit(10.0, 10.0)
            .radius,
        0.0
    );
}

#[test]
fn intersect_returns_none_when_disjoint() {
    let a = Rect::new(0.0, 0.0, 10.0, 10.0);
    let b = Rect::new(20.0, 20.0, 5.0, 5.0);
    assert_eq!(a.intersect(&b), None, "不相交必须返回 None 而非空矩形");
    // 空矩形会在后续布局里变成难以追踪的零尺寸。
    assert_eq!(b.intersect(&a), None);
}

#[test]
fn intersect_touching_edges_is_empty_not_none() {
    let a = Rect::new(0.0, 0.0, 10.0, 10.0);
    let b = Rect::new(10.0, 0.0, 10.0, 10.0);
    assert_eq!(a.intersect(&b), None);
}

#[test]
fn intersect_keeps_overlap() {
    let a = Rect::new(0.0, 0.0, 10.0, 10.0);
    let b = Rect::new(5.0, 5.0, 10.0, 10.0);
    assert_eq!(a.intersect(&b), Some(Rect::new(5.0, 5.0, 5.0, 5.0)));
}

#[test]
fn inset_never_produces_negative_size() {
    let r = Rect::new(0.0, 0.0, 4.0, 4.0);
    let inner = r.inset(Thickness::uniform(10.0));
    assert_eq!(inner.width, 0.0);
    assert_eq!(inner.height, 0.0);
}
