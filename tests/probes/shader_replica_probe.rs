//! 逐像素复刻 GPU 着色器对某个图集条目的完整数学：
//! 双线性 4 tap（`msdf_coverage_4x`）→ median → smoothstep → 平均。
//!
//! 排查「位图是对的但屏幕上是错的」：把同一帧 UV 喂给这个复刻，
//! 输出的覆盖率图若与 GPU 一致，说明采样数学就是病因；若不一致，
//! 病因在图集上传 / UV / 后端，不在 vector。
//!
//! `cargo test --offline --test shader_replica_probe -- --nocapture`

#![forbid(unsafe_code)]

use zephyra_vector::text::sdf::sdf_tier;
use zephyra_vector::text::{from_system_font_set, TextEngine, TextRender, TextStyle};

fn sample_bilinear(pixels: &[u8], side: usize, u: f32, v: f32) -> [f32; 3] {
    // UV ∈ [0,1] → texel 坐标（像素中心在 +0.5）。
    let x = (u * side as f32 - 0.5).clamp(0.0, side as f32 - 1.0);
    let y = (v * side as f32 - 0.5).clamp(0.0, side as f32 - 1.0);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(side - 1);
    let y1 = (y0 + 1).min(side - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let idx = |xx: usize, yy: usize| (yy * side + xx) * 4;
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let p00 = pixels[idx(x0, y0) + c] as f32;
        let p10 = pixels[idx(x1, y0) + c] as f32;
        let p01 = pixels[idx(x0, y1) + c] as f32;
        let p11 = pixels[idx(x1, y1) + c] as f32;
        out[c] = (p00 * (1.0 - fx) + p10 * fx) * (1.0 - fy) + (p01 * (1.0 - fx) + p11 * fx) * fy;
    }
    out.map(|v| v / 255.0)
}

fn median3(r: f32, g: f32, b: f32) -> f32 {
    r.max(g.min(b)).min(r.min(g.max(b)))
}

fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ram(v: f32) -> char {
    let i = ((v.clamp(0.0, 1.0) * 255.0) as usize / 26).min(9);
    [' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'][i]
}

#[test]
fn replica_shader_math_for_small_cjk() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[probe] {note}");
    let text = "按";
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
    let q = &quads[0];
    let mask = q.mask;
    eprintln!(
        "[probe] dst={:?} mask w={} emb={}",
        q.dst,
        mask.w(),
        mask.embolden()
    );

    let atlas = stack.atlas();
    let side = atlas.size() as usize;
    let pixels = atlas.pixels();
    let gid = shaped.lines[0].glyphs[0].glyph_id;
    let fid = shaped.lines[0].glyphs[0].font_id;
    let tier = sdf_tier(14.0);
    let key = tier | (1u32 << 31) | (1u32 << 27);
    let entry = atlas.get(fid, gid, key).expect("entry");
    let (bw, bh) = (entry.size.width as usize, entry.size.height as usize);
    let (ox, oy) = (entry.uv.x as usize, entry.uv.y as usize);
    let inv = 1.0 / side as f32;
    // emit 侧的 uv：图集条目（含 pad）映射到 dst。
    let pad = 2.0f32; // SDF_PADDING
    let scale = 14.0 / entry.base_px;
    let uv_origin = ((entry.uv.x - pad) * inv, (entry.uv.y - pad) * inv);
    let uv_size = (
        (entry.size.width + 2.0 * pad) * inv,
        (entry.size.height + 2.0 * pad) * inv,
    );
    eprintln!("[probe] bitmap {bw}x{bh} uv_origin={uv_origin:?} uv_size={uv_size:?} scale={scale}");

    // 逐显示像素复刻（屏幕区域 = dst 的整数范围，步长 1px；每 2px 采一行便于打印）。
    let aa: f32 = 0.25; // = max(0.25*fwidth, min(w,0.25))，w=0.25 时取 0.25
    let emb: f32 = mask.embolden();
    let lo = 0.5 - aa - emb;
    let hi = 0.5 + aa - emb;
    let dst_w = q.dst.width;
    let dst_h = q.dst.height;
    let duv_dx = uv_size.0 / dst_w; // ddx(uv.x)
    eprintln!("[probe] aa={aa} emb={emb} lo={lo} hi={hi} duv_dx={duv_dx}");
    for row in 0..(dst_h as usize) {
        let py = row;
        let mut raw = String::new();
        let mut line = String::new();
        for col in 0..(dst_w as usize) {
            let px = col;
            let u = uv_origin.0 + ((px as f32 + 0.0) / dst_w) * uv_size.0;
            let v = uv_origin.1 + ((py as f32 + 0.0) / dst_h) * uv_size.1;
            let s0 = sample_bilinear(pixels, side, u, v);
            let sd0 = median3(s0[0], s0[1], s0[2]);
            raw.push(ram(sd0));
            // 4 tap：off = 0.125 + k*0.25（sample_bias 取 -0.5 的特例，各 tap 居中）
            let mut c = 0.0f32;
            for k in 0..4 {
                let off = 0.125 + k as f32 * 0.25;
                let s = sample_bilinear(pixels, side, u + duv_dx * off, v);
                let sd = median3(s[0], s[1], s[2]);
                c += smoothstep(lo, hi, sd);
            }
            c *= 0.25;
            line.push(ram(c));
        }
        eprintln!("[raw] {raw}");
        eprintln!("[cov] {line}");
    }
    let _ = (ox, oy);
}
