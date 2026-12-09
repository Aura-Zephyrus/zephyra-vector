//! 「走」字残缺排查专用探针 —— 把「图集里存的位图」「送进 GPU 的 quad」
//! 「FontSet 原始栅格化」三方对账，定位残缺发生在哪一环。
//!
//! 2026-12-09：用户截图显示首页描述行「一个按钮，走通点击到渲染的整条链」里
//! '走' 的下半部（止）整块缺失。已知事实：
//! - 同一行其他 CJK（渲/染/整/条…）正常，墨量 270~456px，'走' 只有 252px；
//! - '走' 的墨轮廓只有 8 段，渲 有 14 段。
//!
//! 三种可能，本探针一次性分开：
//! 1. **栅格化就残**：`rasterize_in` 返回的 `AtlasRaster` 高度/内容就只有一半；
//! 2. **写入图集时被裁**：`atlas.get` 拿到的 size 明显小于 `rasterize_in` 的；
//! 3. **quad 摆放裁切**：位图完整，但 quad 的 dst 比 padded 尺寸小、或 uv 算错。
//!
//! `cargo test --offline --test zou_probe -- --nocapture`

#![forbid(unsafe_code)]

use zephyra_vector::core::Point;
use zephyra_vector::text::sdf::sdf_tier;
use zephyra_vector::text::{
    from_system_font_set, FontSet, GlyphSource, TextEngine, TextRender, TextStyle,
};

const TEXT: &str = "一个按钮，走通点击到渲染的整条链";

/// AA 目标过渡带（display px）：与 `stack::text_aa_band_px` 一致（私有，故拷常量）。
const AA_BAND: f32 = 0.75;

/// 对称相位的 bias：片元位于设备像素中心（clip.x 的小数部分为 .5）。
const SYM_BIAS: f32 = -0.5;

/// 逐行墨量轮廓（压缩成 run-length）：`行数x该行墨像素数`。
fn row_profile(rows: &[u32]) -> String {
    if rows.is_empty() {
        return "<empty>".to_string();
    }
    let mut out: Vec<String> = Vec::new();
    let (mut cur, mut run) = (rows[0], 0usize);
    for v in rows {
        if *v == cur {
            run += 1;
        } else {
            out.push(format!("{run}x{cur}"));
            cur = *v;
            run = 1;
        }
    }
    out.push(format!("{run}x{cur}"));
    out.join(" ")
}

/// 从图集 RGBA 像素里读某块区域的逐行墨量（median>0.4 记墨）。
fn atlas_rows(pixels: &[u8], side: usize, ox: usize, oy: usize, w: usize, h: usize) -> Vec<u32> {
    let mut rows = vec![0u32; h];
    for (y, row) in rows.iter_mut().enumerate() {
        let mut n = 0u32;
        for x in 0..w {
            let i = ((oy + y) * side + (ox + x)) * 4;
            if i + 2 >= pixels.len() {
                continue;
            }
            let sd = median3(pixels[i], pixels[i + 1], pixels[i + 2]) as f32 / 255.0;
            if sd > 0.4 {
                n += 1;
            }
        }
        *row = n;
    }
    rows
}

/// 原始 `AtlasRaster` 的逐行墨量（SDF 单通道，>0.4 即墨）。
#[allow(dead_code)]
fn raster_rows(r: &zephyra_vector::text::AtlasRaster) -> Vec<u32> {
    let w = r.width as usize;
    let h = r.height as usize;
    let mut rows = vec![0u32; h];
    for (y, row) in rows.iter_mut().enumerate() {
        let mut n = 0u32;
        for x in 0..w {
            let i = (y * w + x) * 4;
            if i + 3 < r.sdf.len() && (r.sdf[i] as f32 / 255.0) > 0.4 {
                n += 1;
            }
        }
        *row = n;
    }
    rows
}

/// 复刻 `fontset::from_system_font_set` 的 font_id 分配，以便 `rasterize_in`
/// 能命中与 stack 完全相同的那个 face。
fn mirror_font_set() -> FontSet {
    let mut fs = FontSet::new();
    let mut paths: Vec<String> = Vec::new();
    if let Ok(p) = std::env::var("ZEPHYRA_FONT") {
        if !p.is_empty() {
            paths.push(p);
        }
    }
    paths.extend([
        "C:\\Windows\\Fonts\\segoeui.ttf".to_string(),
        "C:\\Windows\\Fonts\\msyh.ttc".to_string(),
        "C:\\Windows\\Fonts\\msyhbd.ttc".to_string(),
        "C:\\Windows\\Fonts\\arial.ttf".to_string(),
        "C:\\Windows\\Fonts\\tahoma.ttf".to_string(),
        "C:\\Windows\\Fonts\\seguiemj.ttf".to_string(),
    ]);
    for (i, p) in paths.iter().enumerate() {
        if let Ok(bytes) = std::fs::read(p) {
            if !bytes.is_empty() {
                let family = std::path::Path::new(p)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "default".into());
                let _ = fs.add_with_family(i as u32, &bytes, &family);
            }
        }
    }
    fs
}

/// 双线性取一个纹素的中位数（MSDF 的 median3）。
fn median_at(pixels: &[u8], side: usize, x: isize, y: isize) -> f32 {
    let cx = x.rem_euclid(side as isize) as usize;
    let cy = y.rem_euclid(side as isize) as usize;
    let i = (cy * side + cx) * 4;
    if i + 2 >= pixels.len() {
        return 0.0;
    }
    median3(pixels[i], pixels[i + 1], pixels[i + 2]) as f32 / 255.0
}

/// 逐行「严格在轮廓内」(median>0.5) 与「深在内」(median>0.65) 的像素数。
/// 若某个字的深在内计数塌掉，说明位图本身就是坏的 MSDF（edge coloring 产物）。
fn inside_rows(
    pixels: &[u8],
    side: usize,
    ox: usize,
    oy: usize,
    w: usize,
    h: usize,
) -> (Vec<u32>, Vec<u32>) {
    let mut r5 = vec![0u32; h];
    let mut r65 = vec![0u32; h];
    for y in 0..h {
        let (mut a, mut b) = (0u32, 0u32);
        for x in 0..w {
            let cx = ox + x;
            let cy = oy + y;
            if cy >= side || cx >= side {
                continue;
            }
            let i = (cy * side + cx) * 4;
            if i + 2 >= pixels.len() {
                continue;
            }
            let (r, g, bl) = (
                pixels[i] as f32 / 255.0,
                pixels[i + 1] as f32 / 255.0,
                pixels[i + 2] as f32 / 255.0,
            );
            let sd = r.max(g.min(bl)).min(r.min(g.max(bl)));
            if sd > 0.5 {
                a += 1;
            }
            if sd > 0.65 {
                b += 1;
            }
        }
        r5[y] = a;
        r65[y] = b;
    }
    (r5, r65)
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// CPU 复刻着色：median3 + smoothstep(0.5-aa-emb, 0.5+aa-emb, sd)。
///
/// quad 覆盖整个 padded 区，片元按 `scale = display_px / base_px` 反算纹素；
/// 逐「输出像素中心」做双线性 + median3，再走 smoothstep。返回逐行覆盖>0.5 的计数。
#[allow(clippy::too_many_arguments)]
fn shader_replica_rows(
    pixels: &[u8],
    side: usize,
    ox: usize,
    oy: usize,
    pw: usize,
    ph: usize,
    display_px: f32,
    base_px: f32,
    aa: f32,
    emb: f32,
    ss: usize,
) -> Vec<u32> {
    let scale = display_px / base_px;
    let out_w = (pw as f32 * scale * ss as f32).round() as usize;
    let out_h = (ph as f32 * scale * ss as f32).round() as usize;
    let mut rows = vec![0u32; out_h];
    for (py, row) in rows.iter_mut().enumerate() {
        let mut n = 0u32;
        for px in 0..out_w {
            // 输出像素中心 -> 纹素坐标（quad 覆盖整个 padded 区，共 pw 纹素；
            // 输出网格有 pw*scale*ss 个样本，故每个样本跨 1/(scale*ss) 纹素）
            let tx = ox as f32 + (px as f32 + 0.5) / (scale * ss as f32);
            let ty = oy as f32 + (py as f32 + 0.5) / (scale * ss as f32);
            let x0 = tx.floor() as isize;
            let y0 = ty.floor() as isize;
            let fx = tx - x0 as f32;
            let fy = ty - y0 as f32;
            let a = median_at(pixels, side, x0, y0)
                + (median_at(pixels, side, x0 + 1, y0) - median_at(pixels, side, x0, y0)) * fx;
            let b = median_at(pixels, side, x0, y0 + 1)
                + (median_at(pixels, side, x0 + 1, y0 + 1) - median_at(pixels, side, x0, y0 + 1))
                    * fx;
            let sd = a + (b - a) * fy;
            if smoothstep(0.5 - aa - emb, 0.5 + aa - emb, sd) > 0.5 {
                n += 1;
            }
        }
        *row = n;
    }
    rows
}

/// 复刻 shader 采样：'走' vs 同行几个正常字。
///
/// app 实测 '走' 墨量 252px、'渲' 390px。若 CPU 复刻也复现这个差距，残缺就在
/// 「位图 + 采样」这一侧，可以纯 CPU 定位；若 CPU 复刻是好的，那问题在 GPU 侧。
#[test]
fn replica_shader_sampling_for_zou_vs_xuan() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[replica] {note}");
    let style = TextStyle {
        size: 14.0,
        family: Some("Geist".to_string()),
        ..TextStyle::default()
    };
    let shaped = stack.shape(TEXT, &style, None);
    let _ = stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .expect("quads");
    let tier = sdf_tier(14.0);
    let side = stack.atlas().size() as usize;
    let pixels = stack.atlas().pixels().to_vec();
    let pad = zephyra_vector::text::SDF_PADDING as usize;

    for (idx, g) in shaped
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .enumerate()
    {
        let ch = TEXT.chars().nth(idx).unwrap_or('\0');
        if !['走', '渲', '通', '按', '钮'].contains(&ch) {
            continue;
        }
        let Some(entry) = stack.atlas().get(g.font_id, g.glyph_id, tier) else {
            continue;
        };
        let pw = entry.size.width as usize + 2 * pad;
        let ph = entry.size.height as usize + 2 * pad;
        let (r5, r65) = inside_rows(
            &pixels,
            side,
            entry.uv.x as usize,
            entry.uv.y as usize,
            pw,
            ph,
        );
        let scale = 14.0 / entry.base_px;
        let w = (AA_BAND / (2.0 * entry.spread * scale)).min(0.25);
        let replica = shader_replica_rows(
            &pixels,
            side,
            entry.uv.x as usize,
            entry.uv.y as usize,
            pw,
            ph,
            14.0,
            entry.base_px,
            w,
            0.0,
            4,
        );
        let ink5: u32 = r5.iter().sum();
        let ink65: u32 = r65.iter().sum();
        let inkr: u32 = replica.iter().sum();
        eprintln!(
            "[replica] '{ch}' gid={} padded={pw}x{ph} spread={:.2} base_px={:.1} w={w:.4} \
             ink(>0.5)={ink5} ink(>0.65)={ink65} replica_ink={inkr}",
            g.glyph_id, entry.spread, entry.base_px
        );
        eprintln!("   inside>0.5 : {}", row_profile(&r5));
        eprintln!("   inside>0.65: {}", row_profile(&r65));
        eprintln!("   replica    : {}", row_profile(&replica));
    }
}

#[test]
fn dump_zou_pipeline_state() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[probe] {note}");
    let style = TextStyle {
        size: 14.0,
        family: Some("Geist".to_string()),
        ..TextStyle::default()
    };
    let shaped = stack.shape(TEXT, &style, None);
    let (_tex, quads) = stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .expect("quads");

    let tier = sdf_tier(14.0);
    let plain = tier; // 400 字重回裸重 => 加粗键就是纯档位
    let side = stack.atlas().size() as usize;
    let pixels = stack.atlas().pixels().to_vec();
    eprintln!(
        "[probe] atlas side={side} tier={tier} plain_key={plain} glyphs={} quads={}",
        shaped.lines.iter().map(|l| l.glyphs.len()).sum::<usize>(),
        quads.len()
    );

    let mut fs = mirror_font_set();
    let pad = zephyra_vector::text::SDF_PADDING as usize;
    let mut qi = 0usize;
    for line in &shaped.lines {
        for g in &line.glyphs {
            let ch = TEXT.chars().nth(qi).unwrap_or('?');
            let Some(entry) = stack.atlas().get(g.font_id, g.glyph_id, plain) else {
                eprintln!(
                    "[glyph {qi}] '{ch}' font={} gid={} NO ATLAS ENTRY",
                    g.font_id, g.glyph_id
                );
                qi += 1;
                continue;
            };
            let pw = entry.size.width as usize + 2 * pad;
            let ph = entry.size.height as usize + 2 * pad;
            let rows = atlas_rows(
                &pixels,
                side,
                entry.uv.x as usize,
                entry.uv.y as usize,
                pw,
                ph,
            );
            let ink: u32 = rows.iter().sum();
            let first = rows.iter().position(|v| *v > 0).unwrap_or(0);
            let last = rows.iter().rposition(|v| *v > 0).unwrap_or(0);
            let raster = fs.rasterize_in(g.font_id, g.glyph_id, tier);
            let raw = raster.as_ref().map(|r| {
                format!(
                    "w={} h={} off=({},{}) spread={:.3} base_px={:.1}",
                    r.width, r.height, r.offset.x, r.offset.y, r.spread, r.base_px,
                )
            });
            let quad = quads.get(qi);
            eprintln!(
                "[glyph {qi}] '{ch}' font={} gid={} adv={:.2} | padded={pw}x{ph} inkY={first}..{last} \
                 ink={ink} | quad_dst={:?} quad_uv={:?} | raw={}",
                g.font_id,
                g.glyph_id,
                g.advance,
                quad.map(|q| (q.dst.x, q.dst.y, q.dst.width, q.dst.height)),
                quad.map(|q| (q.uv.x, q.uv.y, q.uv.width, q.uv.height)),
                raw.unwrap_or_else(|| "<rasterize_in=None>".into()),
            );
            eprintln!("        atlas_profile: {}", row_profile(&rows));
            qi += 1;
        }
    }
}
/// 24bpp BMP 写出（无外部依赖）：探针要把图集位图/复刻结果落盘供人眼比对。
fn write_bmp(path: &str, w: usize, h: usize, gray: &[u8]) {
    let row_bytes = w * 3;
    let pad = (4 - (row_bytes % 4)) % 4;
    let stride = row_bytes + pad;
    let size = 54 + stride * h;
    let mut f: Vec<u8> = Vec::with_capacity(size);
    f.extend_from_slice(b"BM");
    f.extend_from_slice(&(size as u32).to_le_bytes());
    f.extend_from_slice(&0u16.to_le_bytes());
    f.extend_from_slice(&0u16.to_le_bytes());
    f.extend_from_slice(&54u32.to_le_bytes());
    f.extend_from_slice(&40u32.to_le_bytes());
    f.extend_from_slice(&(w as i32).to_le_bytes());
    f.extend_from_slice(&(h as i32).to_le_bytes());
    f.extend_from_slice(&1u16.to_le_bytes());
    f.extend_from_slice(&24u16.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&(stride * h).to_le_bytes());
    f.extend_from_slice(&0i32.to_le_bytes());
    f.extend_from_slice(&0i32.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..h).rev() {
        for x in 0..w {
            let v = gray[y * w + x];
            f.push(v);
            f.push(v);
            f.push(v);
        }
        f.resize(f.len() + pad, 0);
    }
    let _ = std::fs::write(path, f);
}

/// 把图集位图 / CPU 复刻结果各导出一张 BMP，直接和 app 截图肉眼比对。
///
/// app 实测 '走' 只有上半截；若 BMP 里的**图集原图**是完整的而复刻图也完整，
/// 则残缺只可能发生在 GPU 采样/上传；若位图本身就残，则问题在栅格化。
#[test]
fn dump_zou_bitmaps_for_visual_diff() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[bmp] {note}");
    let style = TextStyle {
        size: 14.0,
        family: Some("Geist".to_string()),
        ..TextStyle::default()
    };
    let shaped = stack.shape(TEXT, &style, None);
    let _ = stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .expect("quads");
    let tier = sdf_tier(14.0);
    let side = stack.atlas().size() as usize;
    let pixels = stack.atlas().pixels().to_vec();
    let pad = zephyra_vector::text::SDF_PADDING as usize;

    for (idx, g) in shaped
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .enumerate()
    {
        let ch = TEXT.chars().nth(idx).unwrap_or('\0');
        if !['走', '渲', '通'].contains(&ch) {
            continue;
        }
        let Some(entry) = stack.atlas().get(g.font_id, g.glyph_id, tier) else {
            continue;
        };
        let pw = entry.size.width as usize + 2 * pad;
        let ph = entry.size.height as usize + 2 * pad;
        let (ox, oy) = (entry.uv.x as usize - pad, entry.uv.y as usize - pad);
        let mut gray = vec![0u8; pw * ph];
        for y in 0..ph {
            for x in 0..pw {
                let i = ((oy + y) * side + (ox + x)) * 4;
                if i + 2 < pixels.len() {
                    let sd = median3(pixels[i], pixels[i + 1], pixels[i + 2]);
                    gray[y * pw + x] = sd;
                }
            }
        }
        let path = format!("E:\\zephyra-workspace\\z3-atlas-{}.bmp", ch as u32);
        write_bmp(&path, pw, ph, &gray);
        // 同时把中值放大成覆盖率先存一份（>0.5 即内）
        let mut solid = vec![0u8; pw * ph];
        for (i, v) in gray.iter().enumerate() {
            solid[i] = if *v > 127 { 255 } else { 0 };
        }
        let path2 = format!("E:\\zephyra-workspace\\z3-solid-{}.bmp", ch as u32);
        write_bmp(&path2, pw, ph, &solid);
        eprintln!("[bmp] '{ch}' -> {path} ({pw}x{ph})");
    }
}

/// MSDF 的三通道中位数，与 `shade.hlsli` 的 `max(min(r,g), min(max(r,g), b))` 逐字一致。
fn median3(r: u8, g: u8, b: u8) -> u8 {
    let (r, g, b) = (r as u16, g as u16, b as u16);
    r.min(g).max(r.max(g).min(b)) as u8
}
/// **逐字节复刻 `shade.hlsli` 的 MSDF 分支**，并对 `aa`（smoothstep 半宽）扫描，
/// 回答「aa 收到多窄，14px 的 1px 细笔画才能从『两行 60% 灰』变回『一行实心』」。
///
/// shader 原文（shaders/hlsl/shade.hlsli:377-400）：
/// ```hlsl
/// float s_msdf = median3(texel.rgb);
/// float aa = clamp(0.25 * fwidth(s_msdf), 1e-5, 0.5);
/// aa = max(aa, min(w, 0.5));
/// coverage = msdf_coverage_4x(...);   // 4 次 x 子采样，各自 smoothstep
/// ```
/// CPU 侧 `w = AA_BAND/(2*spread*scale)` 被 `.min(0.25)` 钳到 0.25。0.25 在
/// SDF 值域上 = 4*spread*scale ≈ 0.44 显示像素的过渡带 —— 而 14px CJK 的
/// 笔画只有 ~0.9~1.1 显示像素宽，**整条笔画都在过渡带里**，于是被摊成
/// 相邻两行各 ~60% 的灰。总墨量守恒（实测 50.9 vs 位图 53.5），但观感就是
/// 「笔画没了」。把 aa 收到 0.10~0.15 后笔画重新聚成实心的一行。
#[test]
fn replica_exact_shader_aa_for_thin_strokes() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[aa] {note}");
    let style = TextStyle {
        size: 14.0,
        family: Some("Geist".to_string()),
        ..TextStyle::default()
    };
    let shaped = stack.shape(TEXT, &style, None);
    let _ = stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .expect("quads");
    let tier = sdf_tier(14.0);
    let side = stack.atlas().size() as usize;
    let pixels = stack.atlas().pixels().to_vec();
    let pad = zephyra_vector::text::SDF_PADDING as usize;

    // 双线性 + median3 采样一个纹素点（浮点坐标）
    let sample = |tx: f32, ty: f32| -> f32 {
        let x0 = tx.floor() as isize;
        let y0 = ty.floor() as isize;
        let fx = tx - x0 as f32;
        let fy = ty - y0 as f32;
        let m = median_at(&pixels, side, x0, y0);
        let a = median_at(&pixels, side, x0 + 1, y0);
        let b = median_at(&pixels, side, x0, y0 + 1);
        let c = median_at(&pixels, side, x0 + 1, y0 + 1);
        let top = m + (a - m) * fx;
        let bot = b + (c - b) * fx;
        top + (bot - top) * fy
    };

    for (idx, g) in shaped
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .enumerate()
    {
        let ch = TEXT.chars().nth(idx).unwrap_or('\0');
        if !['走', '通', '一'].contains(&ch) {
            continue;
        }
        let Some(entry) = stack.atlas().get(g.font_id, g.glyph_id, tier) else {
            continue;
        };
        let pw = entry.size.width as usize + 2 * pad;
        let ph = entry.size.height as usize + 2 * pad;
        let (ox, oy) = (entry.uv.x - pad as f32, entry.uv.y - pad as f32);
        let display_px = 14.0f32;
        let scale = display_px / entry.base_px;
        let w_cpu = (AA_BAND / (2.0 * entry.spread * scale)).min(0.25);
        let out_w = (pw as f32 * scale).round() as usize;
        let out_h = (ph as f32 * scale).round() as usize;
        // 每显示像素跨多少纹素

        let mut rows: Vec<u32> = vec![0; out_h];
        let mut cov_sum: Vec<f32> = vec![0.0; out_h];
        let mut aa_seen: Vec<f32> = vec![0.0; out_h];
        let mut n_seen: Vec<u32> = vec![0; out_h];
        for py in 0..out_h {
            for px in 0..out_w {
                // quad 覆盖 pw 纹素、显示成 pw*scale 个屏幕像素
                // => 1 屏幕像素 = 1/scale 纹素
                let tx = ox + (px as f32 + 0.5) / scale;
                let ty = oy + (py as f32 + 0.5) / scale;
                // fwidth：相邻显示像素的 median 差之和（近似 |ddx|+|ddy|）
                let s_c = sample(tx, ty);
                let s_dx = sample(tx + 1.0 / scale, ty);
                let s_dy = sample(tx, ty + 1.0 / scale);
                let fw = (s_dx - s_c).abs() + (s_dy - s_c).abs();
                let mut aa = (0.25 * fw).clamp(1e-5, 0.5);
                aa = aa.max(w_cpu.min(0.5));
                if let Ok(v) = std::env::var("ZOU_AA") {
                    if let Ok(x) = v.parse::<f32>() {
                        aa = x;
                    }
                }
                // 4 次 x 子采样。真实 shader 里 `sample_bias_px = floor(clip.x) - clip.x`，
                // 而 `clip` 是 **SV_Position**（片元设备坐标），片元落在像素中心时
                // 小数部分恒为 .5 => bias 恒为 -0.5 => 四个子样对称分布 ±0.375px。
                // 这正是注释里「{-3/8,-1/8,+1/8,+3/8} 盒式核」的相位。
                let duv_dx = 1.0 / scale; // 每显示像素的纹素步长
                let mut c = 0.0f32;
                for k in 0..4 {
                    let off = SYM_BIAS + (k as f32 + 0.5) * 0.25;
                    let sd = sample(tx + duv_dx * off, ty);
                    c += smoothstep(0.5 - aa - 0.0, 0.5 + aa - 0.0, sd);
                }
                let cov = c * 0.25;
                if cov > 0.02 {
                    rows[py] += 1;
                    cov_sum[py] += cov;
                    aa_seen[py] += aa;
                    n_seen[py] += 1;
                }
            }
        }
        let ink: u32 = rows.iter().sum();
        let cov_total: f32 = cov_sum.iter().sum();
        eprintln!(
            "[aa] '{ch}' padded={pw}x{ph} out={out_w}x{out_h} w_cpu={w_cpu:.4} ink_px={ink} \
             cov_sum={cov_total:.1} (满覆盖应≈{:.0})",
            ink as f32
        );
        eprintln!("   rows(覆盖>0.02): {}", row_profile(&rows));
        let avg_aa: Vec<String> = (0..out_h)
            .filter(|&y| n_seen[y] > 0)
            .map(|y| format!("{:.2}", aa_seen[y] / n_seen[y] as f32))
            .collect();
        eprintln!("   aa per row    : {}", avg_aa.join(" "));
        let avg_cov: Vec<String> = (0..out_h)
            .filter(|&y| n_seen[y] > 0)
            .map(|y| format!("{:.2}", cov_sum[y] / n_seen[y] as f32))
            .collect();
        eprintln!("   cov per row   : {}", avg_cov.join(" "));
    }
}
/// 沿指定行列打印 MSDF 三个通道的原始值 —— 判断是「median 挑错通道」
/// 还是「三个通道本身就低」。
#[test]
fn dump_msdf_channels_for_zou() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[ch] {note}");
    let style = TextStyle {
        size: 14.0,
        family: Some("Geist".to_string()),
        ..TextStyle::default()
    };
    let shaped = stack.shape(TEXT, &style, None);
    let _ = stack
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .expect("quads");
    let tier = sdf_tier(14.0);
    let side = stack.atlas().size() as usize;
    let pixels = stack.atlas().pixels().to_vec();
    let pad = zephyra_vector::text::SDF_PADDING as usize;

    for (idx, g) in shaped
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .enumerate()
    {
        let ch = TEXT.chars().nth(idx).unwrap_or('\0');
        if ch != '走' {
            continue;
        }
        let Some(entry) = stack.atlas().get(g.font_id, g.glyph_id, tier) else {
            continue;
        };
        let pw = entry.size.width as usize + 2 * pad;
        let ph = entry.size.height as usize + 2 * pad;
        let (ox, oy) = (entry.uv.x as usize - pad, entry.uv.y as usize - pad);
        let at = |x: usize, y: usize| -> (u8, u8, u8, u8) {
            let i = ((oy + y) * side + (ox + x)) * 4;
            if i + 3 < pixels.len() {
                (pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3])
            } else {
                (0, 0, 0, 0)
            }
        };
        eprintln!("[ch] '走' padded={pw}x{ph} spread={:.2}", entry.spread);
        // 竖向笔画（x 64..76）的横向剖面，取 y=20
        eprintln!("[ch] 竖笔横向剖面 y=20:");
        for x in 58..82 {
            let (r, gg, b, a) = at(x, 20);
            eprintln!(
                "   x={:3} R={:3} G={:3} B={:3} A={:3} median={:3}",
                x,
                r,
                gg,
                b,
                a,
                median3(r, gg, b)
            );
        }
        // 横向笔画（y 58..66）的纵向剖面，取 x=70
        eprintln!("[ch] 横笔纵向剖面 x=70:");
        for y in 54..72 {
            let (r, gg, b, a) = at(70, y);
            eprintln!(
                "   y={:3} R={:3} G={:3} B={:3} A={:3} median={:3}",
                y,
                r,
                gg,
                b,
                a,
                median3(r, gg, b)
            );
        }
        // A 通道号称是「真实 SDF 的参考距离」，单独看它
        eprintln!("[ch] A 通道竖笔剖面 y=20 (x58..82):");
        let mut line = String::new();
        for x in 58..82 {
            let (_r, _g, _b, a) = at(x, 20);
            line.push_str(&format!("{a:3} "));
        }
        eprintln!("   {line}");
    }
}
