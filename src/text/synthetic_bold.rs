//! 从既有轮廓派生"更粗一份实例"的纯 Rust 合成粗体。
//!
//! # 为什么需要它
//!
//! 应用自带的 CJK 字体（`MiSans-Regular.ttf`）是**静态**字重：没有 `fvar`，
//! `wght` 轴设置会被 `ab_glyph` 静默忽略；而本机允许依赖集里唯一带 `wght` 的
//! 字体在另一个仓（`zephyra-richtext/assets/fonts/NotoSansSC-VF.ttf`），
//! 本库不能把那份资产据为己有。于是小字号 CJK 的"更粗实例"只能从**现有字形
//! 轮廓**派生：把每条闭合轮廓沿外法线推出 `d` 个基准像素，再重新栅格化覆盖率
//! 与 MSDF 线段。这与字体引擎的 synthetic bold / stem darkening 是同一类变换，
//! 不是把阈值调高伪装成粗体 —— 笔芯在轮廓层面真的变宽，字形步进与落点不变。
//!
//! 全部只用 `f32` 与标准库，不引入依赖，也不改顶点布局 / shader / DXBC。

/// 把闭合轮廓沿外法线推出 `distance`（基准像素）。
///
/// **外框向外扩、孔（计数器）朝孔内缩** —— 两条轮廓都走"让墨迹长胖"的方向。
/// 2026-12-10 修复前对两种轮廓一律沿"远离自身内部"外扩：外框长胖是对的，
/// 孔却**反向长大**，把密字形的细横画啃出洞（「要」覀 框顶横中间一个
/// 28 纹素的洞，用户 22:00 追贴"上面的西有明显问题"；探针 `[rast]` 对账：
/// d=0 整宽实心，d=1.8 中间 `*******`）。
///
/// 顶点用相邻两条边的外法线角平分线做 miter；凹角处对 miter 长度做上限钳制，
/// 避免尖锐内角产生长刺。`distance <= 0` 时原样返回。
pub fn offset_contours(contours: &[Vec<(f32, f32)>], distance: f32) -> Vec<Vec<(f32, f32)>> {
    if distance <= 0.0 {
        return contours.to_vec();
    }
    // 孔判定用**嵌套奇偶**（被奇数层其他轮廓包住 = 孔），不用缠绕符号 ——
    // TrueType 按深度交替缠绕，但 CFF / 字体怪胎不保证，奇偶判据对任何
    // winding 约定都成立。TrueType 计数器 1 层、字内字（如"回"里的口）
    // 2 层是墨、3 层又回到孔。
    let counters: Vec<bool> = (0..contours.len())
        .map(|i| is_counter(contours, i))
        .collect();
    contours
        .iter()
        .zip(&counters)
        .map(|(c, &hole)| offset_contour(c, distance, hole))
        .filter(|c| c.len() >= 3)
        .collect()
}

/// [`offset_contours`] 的**单条**形式：点数与顺序与入参一一对应。
///
/// # 为什么需要它
///
/// [`offset_contours`] 末尾会 `filter(|c| c.len() >= 3)`，点数可能变化，
/// 调用方就没法把**自己的附加数据**（例如 Skia conic 路径的
/// on/off-curve 标志）按索引搬过去。单条形式保证 1:1。
///
/// 单条调用拿不到嵌套上下文，孔判定退化用面积符号（本仓 y 向下约定：
/// 正面积 = 外框、负面积 = 计数器）。
pub fn offset_closed_contour(c: &[(f32, f32)], distance: f32) -> Vec<(f32, f32)> {
    if distance <= 0.0 {
        return c.to_vec();
    }
    offset_contour(c, distance, signed_area(c) < 0.0)
}

/// 射线法：点是否在闭合轮廓内。
fn point_in_contour(c: &[(f32, f32)], p: (f32, f32)) -> bool {
    let mut inside = false;
    let n = c.len();
    for i in 0..n {
        let a = c[i];
        let b = c[(i + 1) % n];
        if (a.1 > p.1) != (b.1 > p.1) {
            let t = (p.1 - a.1) / (b.1 - a.1);
            if p.0 < a.0 + t * (b.0 - a.0) {
                inside = !inside;
            }
        }
    }
    inside
}

/// 第 `i` 条轮廓是不是计数器（孔）：被**奇数**层其他轮廓包含即是。
/// 用轮廓首点做代表点 —— 同字形轮廓不会精确共享顶点。
fn is_counter(contours: &[Vec<(f32, f32)>], i: usize) -> bool {
    let p = match contours[i].first() {
        Some(&p) => p,
        None => return false,
    };
    let mut depth = 0usize;
    for (j, other) in contours.iter().enumerate() {
        if i != j && point_in_contour(other, p) {
            depth += 1;
        }
    }
    depth % 2 == 1
}

fn signed_area(c: &[(f32, f32)]) -> f32 {
    let mut a = 0.0f32;
    for i in 0..c.len() {
        let p = c[i];
        let q = c[(i + 1) % c.len()];
        a += p.0 * q.1 - q.0 * p.1;
    }
    a * 0.5
}

/// `shrink` = 这条是计数器（孔）：方向取反，朝孔内缩（等效于墨迹长胖）。
fn offset_contour(c: &[(f32, f32)], d: f32, shrink: bool) -> Vec<(f32, f32)> {
    let n = c.len();
    if n < 3 {
        return c.to_vec();
    }
    // y 向下坐标：shoelace 面积为正 = 视觉顺时针，此时 (dy,-dx) 指向远离
    // 自身内部的外侧。计数器要反向（朝孔内），让孔收缩、孔壁长胖。
    let sign = if signed_area(c) >= 0.0 { 1.0 } else { -1.0 };
    let push = if shrink { -sign } else { sign };
    let mut normals = Vec::with_capacity(n);
    for i in 0..n {
        let p = c[i];
        let q = c[(i + 1) % n];
        let dx = q.0 - p.0;
        let dy = q.1 - p.1;
        let len = (dx * dx + dy * dy).sqrt();
        if len > 1e-6 {
            normals.push((push * dy / len, push * -dx / len));
        } else {
            normals.push((0.0, 0.0));
        }
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let prev = normals[(i + n - 1) % n];
        let next = normals[i];
        let (mut bx, mut by) = (prev.0 + next.0, prev.1 + next.1);
        let bl = (bx * bx + by * by).sqrt();
        if bl < 1e-4 {
            // 反向法线（180° 尖角）：退化为当前边法线。
            bx = next.0;
            by = next.1;
        } else {
            bx /= bl;
            by /= bl;
        }
        let denom = bx * next.0 + by * next.1;
        let miter = if denom > 0.1 {
            (d / denom).min(d * 3.0)
        } else {
            d
        };
        out.push((c[i].0 + bx * miter, c[i].1 + by * miter));
    }
    out
}

/// 把闭合轮廓栅格化成 8 位覆盖率（y 向下，墨迹相对坐标）。
///
/// 每条水平扫描线取 4 个亚采样，x 方向用区间与像素矩形**解析求交**，
/// 所以 1 个像素的覆盖误差只来自 y 的 1/4 像素量化。用 TrueType 的
/// nonzero winding 填充规则，组合字形里相互重叠的轮廓不会被挖出假孔。
pub fn rasterize_contours(contours: &[Vec<(f32, f32)>], w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0u8; w * h];
    if w == 0 || h == 0 {
        return out;
    }
    const SUBS: usize = 4;
    let mut xs: Vec<(f32, i32)> = Vec::new();
    for y in 0..h {
        let mut row = vec![0.0f32; w];
        for sy in 0..SUBS {
            let py = y as f32 + (sy as f32 + 0.5) / SUBS as f32;
            xs.clear();
            for c in contours {
                let n = c.len();
                if n < 2 {
                    continue;
                }
                for i in 0..n {
                    let a = c[i];
                    let b = c[(i + 1) % n];
                    let up = a.1 <= py && b.1 > py;
                    let down = b.1 <= py && a.1 > py;
                    if up || down {
                        let t = (py - a.1) / (b.1 - a.1);
                        xs.push((a.0 + t * (b.0 - a.0), if up { 1 } else { -1 }));
                    }
                }
            }
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0i32;
            let mut start = 0.0f32;
            for &(x, dir) in &xs {
                let prev = winding;
                winding += dir;
                if prev == 0 && winding != 0 {
                    start = x;
                } else if prev != 0 && winding == 0 {
                    let (x0, x1) = (start, x);
                    let first = x0.floor() as i32;
                    let last = x1.ceil() as i32;
                    for px in first..=last {
                        if px < 0 || px >= w as i32 {
                            continue;
                        }
                        let overlap = (x1.min(px as f32 + 1.0) - x0.max(px as f32)).max(0.0);
                        row[px as usize] += overlap;
                    }
                }
            }
        }
        let scale = 255.0 / SUBS as f32;
        for x in 0..w {
            out[y * w + x] = (row[x] * scale).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 合成斜体（G03）：没有 italic face 时把字形轮廓/覆盖横向剪切。
// ---------------------------------------------------------------------------

/// 轮廓空间的斜切：`x' = x - shear·y`（y 向下为正，正 shear ⇒ 上半部右倾）。
///
/// 这是"outline shear then rasterize"的几何半边：调用方若有原始轮廓（Skia 路径
/// 或宿主字形来源），应先做这一步再栅格化；只有位图/SDF 时才用 [`shear_sdf`]。
pub fn shear_contours(contours: &[Vec<(f32, f32)>], shear: f32) -> Vec<Vec<(f32, f32)>> {
    if shear.abs() < 1e-6 {
        return contours.to_vec();
    }
    contours
        .iter()
        .map(|c| {
            c.iter()
                .map(|&(x, y)| (x - shear * y, y))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// SDF 空间的横向剪切（双线性重采样）。
///
/// 图集里存的是 SDF 而不是轮廓；在拿不到原始轮廓的字体来源上，这是唯一不改
/// shader / 顶点布局就能让 `font-style: italic` 真正改变像素的办法。距离场
/// 被重采样后符号与负值域都保持合法，mode 2 的 smoothstep 照常工作。
pub fn shear_sdf(r: super::AtlasRaster, shear: f32) -> super::AtlasRaster {
    if shear.abs() < 1e-6 || r.sdf.is_empty() {
        return r;
    }
    let pad = super::sdf::SDF_PADDING as usize;
    let w = r.width as usize + 2 * pad;
    let h = r.height as usize + 2 * pad;
    // 图集条目是 RGB(MSDF)+alpha(SDF) 的 **4 字节/像素**；不能把通道当像素扫。
    const BPP: usize = 4;
    if w == 0 || h == 0 || r.sdf.len() < w * h * BPP {
        return r;
    }
    // 斜切会让顶部/底部整体横移。图集原本只留 SDF_PADDING 的空白；横移超过它
    // 时采样会撞到边缘并被 clamp 成竖向条纹。两侧各扩出最大横移量再采样。
    let extra = (shear.abs() * h as f32 * 0.5).ceil() as usize;
    let new_w = w + 2 * extra;
    let extra_f = extra as f32;
    let mut out = vec![0u8; new_w * h * BPP];
    let mid = h as f32 * 0.5;
    for y in 0..h {
        let shift = -shear * (y as f32 + 0.5 - mid);
        for x in 0..new_w {
            let src_x = x as f32 - shift - extra_f;
            let x0 = src_x.floor() as i32;
            let fx = src_x - x0 as f32;
            let sample = |xx: i32, c: usize| -> f32 {
                if xx < 0 || xx >= w as i32 {
                    0.0 // 新空白区离轮廓很远，SDF 取最小值
                } else {
                    r.sdf[(y * w + xx as usize) * BPP + c] as f32
                }
            };
            for c in 0..BPP {
                let v = sample(x0, c) * (1.0 - fx) + sample(x0 + 1, c) * fx;
                out[(y * new_w + x) * BPP + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    super::AtlasRaster {
        width: r.width + 2 * extra as u32,
        offset: super::Point::new(r.offset.x - extra_f, r.offset.y),
        sdf: out,
        ..r
    }
}

#[cfg(test)]
#[path = "../../tests/unit/text/synthetic_bold_tests.rs"]
mod tests;
