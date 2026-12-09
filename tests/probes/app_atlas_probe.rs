//! 复刻应用的完整调用序列：系统字体栈 → shape → glyph_quads，读回图集位图。
//!
//! 与 hero_bold_probe 的区别：那个直接敲 `AbGlyphSource`，这个走
//! `FontSet` + `TextStack` 的公有 API —— 与 zephyra-winit 宿主一模一样的顺序。
//! 排查「改了源码但画面没变」类问题时先用它确认 CPU 链有没有变。
//!
//! `cargo test --offline --test app_atlas_probe -- --nocapture`

#![forbid(unsafe_code)]

use zephyra_vector::text::sdf::sdf_tier;
use zephyra_vector::text::{from_system_font_set, TextEngine, TextRender, TextStyle};

fn median3(r: u8, g: u8, b: u8) -> f32 {
    let (r, g, b) = (r as f32, g as f32, b as f32);
    r.max(g.min(b)).min(r.min(g.max(b))) / 255.0
}

/// 量某个字形的图集条目墨量（与 shader 同款 median + 50% 阈值）。
fn measure(
    stack: &zephyra_vector::text::TextStack<zephyra_vector::text::FontSet>,
    fid: u32,
    gid: u32,
    px: u32,
) -> Option<(u32, u32)> {
    let atlas = stack.atlas();
    let entry = atlas.get(fid, gid, px)?;
    let w = entry.size.width as usize;
    let h = entry.size.height as usize;
    if w == 0 || h == 0 {
        return None;
    }
    let pixels = atlas.pixels();
    let side = atlas.size() as usize;
    let (ox, oy) = (entry.uv.x as usize, entry.uv.y as usize);
    let mut ink = 0u32;
    let mut solid = 0u32;
    for y in 0..h {
        for x in 0..w {
            let i = ((oy + y) * side + (ox + x)) * 4;
            if i + 2 >= pixels.len() {
                continue;
            }
            let sd = median3(pixels[i], pixels[i + 1], pixels[i + 2]);
            if sd > 0.45 {
                ink += 1;
                if sd > 0.6 {
                    solid += 1;
                }
            }
        }
    }
    Some((ink, solid))
}

/// 小字 CJK（14px/400，family=Geist）：走完整 glyph_quads 序列后读回图集，
/// 对比加粗键与普通键的墨量。排查「CPU 参数对但画面细/碎」时先用它。
/// 把图集位图按 ASCII 打出来（median + ramp），直读位图有没有碎/有没有糊。
#[test]
fn dump_small_cjk_atlas_bitmap() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[probe] {note}");
    let text = "按钮复选";
    let style = TextStyle {
        size: 14.0,
        family: Some("Geist".to_string()),
        weight: 400,
        ..TextStyle::default()
    };
    let shaped = stack.shape(text, &style, None);
    let _ = stack.glyph_quads(&shaped, zephyra_vector::core::Point::new(0.0, 0.0), &style);
    let tier = sdf_tier(14.0);
    let bold_key = tier | (1u32 << 31) | (1u32 << 27);
    let atlas = stack.atlas();
    let g = &shaped.lines[0].glyphs[0];
    let entry = atlas
        .get(g.font_id, g.glyph_id, bold_key)
        .expect("bold entry");
    let (w, h) = (entry.size.width as usize, entry.size.height as usize);
    let pixels = atlas.pixels();
    let side = atlas.size() as usize;
    let (ox, oy) = (entry.uv.x as usize, entry.uv.y as usize);
    eprintln!("[probe] '按' bitmap {w}x{h} atlas_side={side} entry_uv={ox},{oy}");
    let step = 2usize.max(h / 40);
    for y in (0..h).step_by(step) {
        let mut line = String::new();
        for x in (0..w).step_by(step) {
            let i = ((oy + y) * side + (ox + x)) * 4;
            if i + 2 >= pixels.len() {
                line.push(' ');
                continue;
            }
            let sd = median3(pixels[i], pixels[i + 1], pixels[i + 2]);
            let idx = ((sd * 255.0) as usize / 26).min(9);
            line.push([' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'][idx]);
        }
        eprintln!("[map] {line}");
    }
}

#[test]
fn app_sequence_small_cjk_atlas_is_dilated() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[probe] {note}");
    let text = "按钮复选";
    let style = TextStyle {
        size: 14.0,
        family: Some("Geist".to_string()),
        weight: 400,
        ..TextStyle::default()
    };
    let shaped = stack.shape(text, &style, None);
    let (_t, quads) = stack
        .glyph_quads(&shaped, zephyra_vector::core::Point::new(0.0, 0.0), &style)
        .expect("glyph quads");
    eprintln!("[probe] px_size={} quads={}", shaped.px_size, quads.len());
    let tier = sdf_tier(14.0);
    let bold_key = tier | (1u32 << 31) | (1u32 << 27);
    let plain_key = tier;
    for (qi, g) in shaped.lines[0].glyphs.iter().enumerate() {
        let a = measure(&stack, g.font_id, g.glyph_id, bold_key);
        let b = measure(&stack, g.font_id, g.glyph_id, plain_key);
        eprintln!(
            "[probe] glyph#{qi} font={} gid={} tier={tier} bold={a:?} plain={b:?}",
            g.font_id, g.glyph_id
        );
    }
    let first = &shaped.lines[0].glyphs[0];
    if let (Some((ai, _)), Some((bi, _))) = (
        measure(&stack, first.font_id, first.glyph_id, bold_key),
        measure(&stack, first.font_id, first.glyph_id, plain_key),
    ) {
        assert!(
            ai > bi,
            "小字 CJK 图集加粗位图墨量 {ai} 不超过普通位图 {bi} —— 外扩没生效/位图损坏"
        );
    }
}

#[test]
fn app_sequence_atlas_is_dilated_for_weight600() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[probe] {note}");

    let text = "ZephyraUI Gallery";
    for (label, weight) in [("hero 48/600", 600u16), ("blurb 16/400", 400u16)] {
        let px = if weight == 600 { 48.0 } else { 16.0 };
        let style = TextStyle {
            size: px,
            family: Some("Geist".to_string()),
            weight,
            ..TextStyle::default()
        };
        let shaped = stack.shape(text, &style, None);
        let px_size = shaped.px_size;
        let (_atlas_ref, quads) = stack
            .glyph_quads(&shaped, zephyra_vector::core::Point::new(0.0, 0.0), &style)
            .expect("glyph quads");
        eprintln!(
            "[probe] {label}: shaped.px_size={px_size} quads={}",
            quads.len(),
        );
        for (qi, q) in quads.iter().enumerate() {
            let mask = q.mask;
            eprintln!("   quad {qi}: dst={:?} mask={:?}", q.dst, mask);
            if qi >= 5 {
                break;
            }
        }
    }

    // 直接读图集：先 shape 600 让 glyph_quads 生成加粗位图，再 shape 400。
    let s600 = TextStyle {
        size: 48.0,
        family: Some("Geist".into()),
        weight: 600,
        ..TextStyle::default()
    };
    let shaped600 = stack.shape(text, &s600, None);
    eprintln!("[probe] shaped600.px_size={}", shaped600.px_size);
    let _ = stack.glyph_quads(
        &shaped600,
        zephyra_vector::core::Point::new(0.0, 0.0),
        &s600,
    );
    let s400 = TextStyle {
        size: 48.0,
        family: Some("Geist".into()),
        weight: 400,
        ..TextStyle::default()
    };
    let shaped400 = stack.shape(text, &s400, None);
    eprintln!("[probe] shaped400.px_size={}", shaped400.px_size);
    let _ = stack.glyph_quads(
        &shaped400,
        zephyra_vector::core::Point::new(0.0, 0.0),
        &s400,
    );

    // shaped600 的第一个字形 = 'Z' 的 (font_id, glyph_id)
    let fid = shaped600.lines[0].glyphs[0].font_id;
    let gid = shaped600.lines[0].glyphs[0].glyph_id;
    eprintln!("[probe] 'Z' font_id={fid} glyph_id={gid}");
    let tier = sdf_tier(48.0);
    let bold_key = tier | (1u32 << 31) | (1u32 << 27);
    let plain_key = tier;
    let a = measure(&stack, fid, gid, bold_key);
    let b = measure(&stack, fid, gid, plain_key);
    eprintln!("[probe] atlas 'Z' tier={tier} bold_key ink={a:?} plain_key ink={b:?}");
    if let (Some((ai, _)), Some((bi, _))) = (a, b) {
        assert!(
            ai > bi,
            "图集加粗位图墨量 {ai} 不超过普通位图 {bi} —— 应用序列下外扩没生效"
        );
    }
}
