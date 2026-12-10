//! 字形取证探针（2026-12-09 字体回归专项）——「位图是对的但屏幕上是错的」
//! 这类问题的完整取证链，一个文件跑完：
//!
//! 1. **app 同序**：`FontSet → shape → glyph_quads`，读回 quad 几何、mask (w, embolden)、图集条目（uv, size, base_px, spread）与 padded 位图；
//! 2. **真值 coverage**：把图集位图按 8×8 子点采样求面积覆盖率 —— 这就是「浏览器/理想栅格化会画出的样子」，是合格线；
//! 3. **shader 逐字节复刻**：双线性 + `median3`（与 shade.hlsli:185 逐字一致）+ 4 tap 子采样（相位 bias = -0.5，即片元在像素中心）+ `aa`（0.25·fwidth 与 min(w,0.5) 取大）+ smoothstep(0.5-aa-emb, 0.5+aa-emb)；
//! 4. **键隔离检查 + What-if**：≤24px 下 Dec-5 契约「不分字重一律补」——用 500 字重再栅格化一次，位图应与当前完全一致（图集键不串味）；另有 `emb=0` What-if：同一张位图关掉阈值补墨重放 shader 数学，回答「CJK 0.25 补墨到底值多少墨」。永久 What-if 轴：FG_EMB 可强改 emit embolden、FG_AA 可强改 aa。
//!
//! 用户 12-09 20:06 的问题样本：侧栏「设置」14px/400、hero "ZephyraUI"
//! 48px/600 的 "ep"，以及此前追报的 index-desc「走」14px/400。
//! 2026-12-09 回归修复记录：未提交改动曾把 ≤24px 小字补墨整体退役
//! （d=0 / emb=0 / plain 键），实测位图墨量少 23~28%、渲染实心率掉 26~81%，
//! 用户三张图打回；已回退到 `0d099c4`（Dec-5 配置）后本探针第 4 节两侧
//! 应当相等。
//!
//! 运行：
//!   cargo test --offline --test glyph_forensics_probe -- --nocapture
//! 环境变量：
//!   FG_ONLY=走     只跑 label 含「走」的用例
//!   FG_AA=0.25     强制 aa（What-if 扫参）
//!   FG_EMB=0.25    强制 emit embolden
//!   FG_SUB=16      真值子采样数（默认 8）
//!   FG_STEP=2      位图 ASCII 的抽稀步长（默认 2）

#![forbid(unsafe_code)]

use zephyra_vector::text::sdf::{sdf_tier, SDF_PADDING};
use zephyra_vector::text::stack::STEM_DARKEN_MAX_PX;
use zephyra_vector::text::{from_system_font_set, GlyphSource, TextEngine, TextRender, TextStyle};

// ── shader 数学（逐字对照 shaders/hlsl/shade.hlsli）─────────────────────────

/// shade.hlsli:185 `max(min(s.r, s.g), min(max(s.r, s.g), s.b))`。
///
/// ⚠ 2026-12-09 教训：早期探针写成 `r.max(g.min(b)).min(r.min(g.max(b)))`，
/// 中位数挑错通道，把「细笔画发灰」误判成「缺笔画」——任何复刻必须用这个版本。
fn median3(r: f32, g: f32, b: f32) -> f32 {
    r.min(g).max(r.max(g).min(b))
}

fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 双线性采样一个归一化 UV 点，返回 [r, g, b] / 255。
/// `tw/th` = 贴图宽高（图集路径传 side, side；直接栅格化路径传 padded 宽高）。
fn bilinear(pixels: &[u8], tw: usize, th: usize, u: f32, v: f32) -> [f32; 3] {
    let x = (u * tw as f32 - 0.5).clamp(0.0, tw as f32 - 1.0);
    let y = (v * th as f32 - 0.5).clamp(0.0, th as f32 - 1.0);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(tw - 1);
    let y1 = (y0 + 1).min(th - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let idx = |xx: usize, yy: usize| (yy * tw + xx) * 4;
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let p00 = pixels[idx(x0, y0) + c] as f32;
        let p10 = pixels[idx(x1, y0) + c] as f32;
        let p01 = pixels[idx(x0, y1) + c] as f32;
        let p11 = pixels[idx(x1, y1) + c] as f32;
        out[c] = ((p00 * (1.0 - fx) + p10 * fx) * (1.0 - fy) + (p01 * (1.0 - fx) + p11 * fx) * fy)
            / 255.0;
    }
    out
}

fn med_at(pixels: &[u8], tw: usize, th: usize, u: f32, v: f32) -> f32 {
    let s = bilinear(pixels, tw, th, u, v);
    median3(s[0], s[1], s[2])
}

fn ramp(v: f32) -> char {
    let i = ((v.clamp(0.0, 1.0) * 255.0) as usize / 26).min(9);
    [' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'][i]
}

/// 一张 padded MSDF 位图的度量（与 shader 同款 median）。
struct BitmapStats {
    padded_w: usize,
    padded_h: usize,
    ink: u32,         // median > 0.5
    solid: u32,       // median > 0.65
    peak: f32,        // 位图中位数峰值
    max_h_run: usize, // 最宽横向连续段（纹素）
    max_v_run: usize, // 最宽纵向连续段（纹素）
}

fn bitmap_stats(px: &[u8], w: usize, h: usize) -> BitmapStats {
    let mut ink = 0u32;
    let mut solid = 0u32;
    let mut peak = 0.0f32;
    let mut max_h = 0usize;
    let mut max_v = 0usize;
    for y in 0..h {
        let mut run = 0usize;
        for x in 0..w {
            let i = (y * w + x) * 4;
            if i + 2 >= px.len() {
                run = 0;
                continue;
            }
            let m = median3(
                px[i] as f32 / 255.0,
                px[i + 1] as f32 / 255.0,
                px[i + 2] as f32 / 255.0,
            );
            if m > peak {
                peak = m;
            }
            if m > 0.5 {
                ink += 1;
                run += 1;
                max_h = max_h.max(run);
            } else {
                run = 0;
            }
            if m > 0.65 {
                solid += 1;
            }
        }
    }
    for x in 0..w {
        let mut run = 0usize;
        for y in 0..h {
            let i = (y * w + x) * 4;
            if i + 2 >= px.len() {
                run = 0;
                continue;
            }
            let m = median3(
                px[i] as f32 / 255.0,
                px[i + 1] as f32 / 255.0,
                px[i + 2] as f32 / 255.0,
            );
            if m > 0.5 {
                run += 1;
                max_v = max_v.max(run);
            } else {
                run = 0;
            }
        }
    }
    BitmapStats {
        padded_w: w,
        padded_h: h,
        ink,
        solid,
        peak,
        max_h_run: max_h,
        max_v_run: max_v,
    }
}

/// 覆盖率图（显示像素网格）的度量。
struct CovStats {
    ink: u32,       // cov > 0.5
    solid: u32,     // cov > 0.85
    cov_sum: f32,   // 总覆盖墨量
    rows: Vec<f32>, // 每行平均 cov（只含有墨行）
    rows_idx: Vec<usize>,
}

fn cov_stats(cov: &[f32], w: usize, h: usize) -> CovStats {
    let mut ink = 0u32;
    let mut solid = 0u32;
    let mut cov_sum = 0.0f32;
    let mut rows = Vec::new();
    let mut rows_idx = Vec::new();
    for y in 0..h {
        let mut row_sum = 0.0f32;
        let mut row_n = 0u32;
        for x in 0..w {
            let c = cov[y * w + x];
            if c > 0.02 {
                row_sum += c;
                row_n += 1;
            }
            if c > 0.5 {
                ink += 1;
            }
            if c > 0.85 {
                solid += 1;
            }
            cov_sum += c;
        }
        if row_n > 0 {
            rows.push(row_sum / row_n as f32);
            rows_idx.push(y);
        }
    }
    CovStats {
        ink,
        solid,
        cov_sum,
        rows,
        rows_idx,
    }
}

fn fmt_rows(s: &CovStats) -> String {
    s.rows
        .iter()
        .zip(s.rows_idx.iter())
        .map(|(c, y)| format!("{y}:{c:.2}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn print_map(label: &str, cov: &[f32], w: usize, h: usize) {
    eprintln!("[{label}] 每显示像素覆盖率图（{w}x{h}）");
    for y in 0..h {
        let mut line = String::new();
        for x in 0..w {
            line.push(ramp(cov[y * w + x]));
        }
        eprintln!("[{label}] {line}");
    }
}

// ── 用例 ────────────────────────────────────────────────────────────────────

struct Case {
    ch: char,
    px: f32,
    weight: u16,
    label: &'static str,
}

fn cases() -> Vec<Case> {
    vec![
        // 用户 12-09 20:06 两张问题图 + 此前追报的走字
        // 字重对齐真机（2026-12-10 get_props 实测）：nav-label-footer 是 14px/500
        // —— weight > 400 走 emb=0 分支，阈值补墨与护栏都不生效，粗细全由图位
        // 外扩决定；用户接受的 94f4eaf 状态正是这一档。
        Case {
            ch: '设',
            px: 14.0,
            weight: 500,
            label: "nav-footer 设置L",
        },
        Case {
            ch: '置',
            px: 14.0,
            weight: 500,
            label: "nav-footer 设置R",
        },
        Case {
            ch: '走',
            px: 14.0,
            weight: 400,
            label: "index-desc 走",
        },
        // 用户 12-10 12:05 两张碎裂截图：首页 index-desc「…开关、媒体四族」
        Case {
            ch: '开',
            px: 14.0,
            weight: 400,
            label: "index-desc 开关L",
        },
        Case {
            ch: '关',
            px: 14.0,
            weight: 400,
            label: "index-desc 开关R",
        },
        // 用户 12-10 17:34 追贴：控件页「主要」按钮标签（accent：近白底 + 黑字，
        // text.btn-label.accent → @background_100）14px。参照图显示密字形（覀 四格）
        // 的竖画应是 1px 细线，当前渲染胀成 5px 黑团 —— 过度补墨样本。
        Case {
            ch: '要',
            px: 15.0,
            weight: 400,
            label: "btn-label accent 要",
        },
        Case {
            ch: 'e',
            px: 48.0,
            weight: 600,
            label: "hero ep-e",
        },
        Case {
            ch: 'p',
            px: 48.0,
            weight: 600,
            label: "hero ep-p",
        },
        // 对照族：同字号不同字/不同字重
        Case {
            ch: '渲',
            px: 14.0,
            weight: 400,
            label: "index-desc 渲",
        },
        Case {
            ch: '通',
            px: 14.0,
            weight: 400,
            label: "index-desc 通",
        },
        Case {
            ch: '一',
            px: 14.0,
            weight: 400,
            label: "index-desc 一",
        },
        Case {
            ch: '快',
            px: 14.0,
            weight: 500,
            label: "nav-label-active 快",
        },
        Case {
            ch: 'e',
            px: 14.0,
            weight: 400,
            label: "index-desc latin e",
        },
        Case {
            ch: '这',
            px: 24.0,
            weight: 600,
            label: "index-head 这",
        },
    ]
}

fn is_cjk(ch: char) -> bool {
    (ch as u32) >= 0x2E80
}

/// Dec-5 契约（git `0d099c4`）的 `set_synthetic_bold` 三档量，探针侧镜像：
/// >24px 只按字重门控（0.02*tier），≤24px 一律补（<=16px 1.8 / 17~24px 1.0）。
fn dec5_synthetic_bold(display_px: f32, weight: u16) -> f32 {
    if display_px > STEM_DARKEN_MAX_PX {
        if weight <= 400 {
            0.0
        } else {
            0.02 * sdf_tier(display_px) as f32
        }
    } else if display_px <= 16.0 {
        1.8
    } else {
        1.0
    }
}

/// 图集条目元数据（2026-12-10 从 7 元组提出来 —— 元组再加就该骂了）。
#[derive(Debug, Clone, Copy)]
struct EntryMeta {
    key: &'static str,
    /// 最窄内缝半宽（基准纹素，护栏输入）
    gap_half: f32,
    uv_x: f32,
    uv_y: f32,
    core_w: f32,
    core_h: f32,
    spread: f32,
}

/// 找图集条目：WT 在 400 字重下用 plain 键，>400 用加粗键（带档位位）。
fn find_entry(
    atlas: &zephyra_vector::text::GlyphAtlas,
    fid: u32,
    gid: u32,
    tier: u32,
) -> Option<EntryMeta> {
    const BOLD: u32 = 1u32 << 31;
    let cands = [
        (tier, "plain"),
        (tier | BOLD | (1u32 << 27), "bold-d1.8"),
        (tier | BOLD | (2u32 << 27), "bold-d1.0"),
        (tier | BOLD | (3u32 << 27), "bold-wgap"),
    ];
    for (key, name) in cands {
        if let Some(e) = atlas.get(fid, gid, key) {
            return Some(EntryMeta {
                key: name,
                gap_half: e.min_gap_half_px,
                uv_x: e.uv.x,
                uv_y: e.uv.y,
                core_w: e.size.width,
                core_h: e.size.height,
                spread: e.spread,
            });
        }
    }
    None
}

/// 对一张 padded 位图做真值/复刻两条计算。
///
/// - `tw/th`：贴图宽高（图集路径传 side, side；直接栅格化路径传 padded 宽高）；
/// - `ox/oy/pw/ph`：padded 盒在归一化坐标里的位置与尺寸
///   （图集路径传 UV；直接栅格化路径传 0,0,1,1）；
/// - `dst_w/dst_h`：显示像素网格（= quad dst 的整数尺寸）；
/// - truth：sub×sub 子点采样，median>0.5 记为覆盖 —— 理想面积覆盖率；
/// - replica：shader 逐字节复刻（4 tap、bias=-0.5、aa、emb）。
///
/// 返回 (真值图, 复刻图, 平均 aa)。
#[allow(clippy::too_many_arguments)]
fn evaluate(
    pixels: &[u8],
    tw: usize,
    th: usize,
    ox: f32,
    oy: f32,
    pw: f32,
    ph: f32,
    dst_w: usize,
    dst_h: usize,
    w: f32,
    emb: f32,
    aa_override: Option<f32>,
    sub: usize,
) -> (Vec<f32>, Vec<f32>, f32) {
    let duv_dx = pw / dst_w as f32; // 每显示像素的步长
    let duv_dy = ph / dst_h as f32;
    let mut truth = vec![0.0f32; dst_w * dst_h];
    let mut repl = vec![0.0f32; dst_w * dst_h];
    let mut aa_seen = 0.0f32;
    let mut aa_n = 0u32;
    for py in 0..dst_h {
        for ix in 0..dst_w {
            // 片元中心（像素中心约定）
            let u = ox + (ix as f32 + 0.5) * duv_dx;
            let v = oy + (py as f32 + 0.5) * duv_dy;
            // ── 真值：面积覆盖率 ──
            let mut hit = 0u32;
            for sy in 0..sub {
                for sx in 0..sub {
                    let fu = u + duv_dx * ((sx as f32 + 0.5) / sub as f32 - 0.5);
                    let fv = v + duv_dy * ((sy as f32 + 0.5) / sub as f32 - 0.5);
                    if med_at(pixels, tw, th, fu, fv) > 0.5 {
                        hit += 1;
                    }
                }
            }
            truth[py * dst_w + ix] = hit as f32 / (sub * sub) as f32;
            // ── 复刻：msdf_coverage_4x ──
            let m0 = med_at(pixels, tw, th, u, v);
            let mdx = med_at(pixels, tw, th, u + duv_dx, v);
            let mdy = med_at(pixels, tw, th, u, v + duv_dy);
            let fw = (mdx - m0).abs() + (mdy - m0).abs();
            let mut aa = (0.25 * fw).clamp(1e-5, 0.5);
            aa = aa.max(w.min(0.5));
            if let Some(a) = aa_override {
                aa = a;
            }
            aa_seen += aa;
            aa_n += 1;
            let lo = 0.5 - aa - emb;
            let hi = 0.5 + aa - emb;
            let mut c = 0.0f32;
            for k in 0..4 {
                // bias=-0.5（片元在像素中心）：off = -0.5 + (k+0.5)*0.25
                let off = -0.5 + (k as f32 + 0.5) * 0.25;
                let m = med_at(pixels, tw, th, u + duv_dx * off, v);
                c += smoothstep(lo, hi, m);
            }
            repl[py * dst_w + ix] = c * 0.25;
        }
    }
    (truth, repl, aa_seen / aa_n.max(1) as f32)
}

/// hero 48px/600 几何外扩消融：d=2.56（当前 >24px 字重门控档，0.02·tier）
/// vs d=0（Dec-5 行为，>24px 一律 0）。同一 emb、同一 shader 数学，只换位图，
/// 回答「hero 顶部观感（硬条 / 散点 / 茎碗断点）是不是外扩造成的」。
///
/// 2026-12-10 用户追报「'ep'的上方还是看起来有问题」后的第一枚探针。
#[test]
fn hero_dilation_ablation() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[abl] {note}");
    let style = TextStyle {
        size: 48.0,
        family: Some("Geist".to_string()),
        weight: 600,
        ..TextStyle::default()
    };
    for ch in ['e', 'p'] {
        let shaped = stack.shape(&ch.to_string(), &style, None);
        let Some((_t, quads)) =
            stack.glyph_quads(&shaped, zephyra_vector::core::Point::new(0.0, 0.0), &style)
        else {
            continue;
        };
        let q = &quads[0];
        let g = &shaped.lines[0].glyphs[0];
        let tier = sdf_tier(48.0);
        let w_mask = q.mask.w();
        let emb = q.mask.embolden();
        // 用**裸 AbGlyphSource + set_synthetic_bold_px** 强制外扩量做 A/B，
        // 不再依赖 `set_synthetic_bold` 的公式 —— 2026-12-10 起 >24px 恒为
        // d=0（Dec-5），借字重已经造不出对照档；直接给旋钮值才能永久 A/B。
        // 字体取 app 同源的 segoeui（拉丁 hero 用它），保证与真机可比。
        let raw_src = |px: f32| -> Option<zephyra_vector::text::AtlasRaster> {
            let bytes = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf").ok()?;
            let mut src =
                zephyra_vector::text::ab_glyph_source::AbGlyphSource::from_bytes(0, &bytes).ok()?;
            let sized = TextStyle {
                size: px,
                ..TextStyle::default()
            };
            let gid = src.glyph_in(ch, &sized).1;
            src.set_synthetic_bold_px(px);
            src.rasterize(gid, tier)
        };
        let ra = raw_src(2.56); // A：Dec-7 45c8b07 的 >24px 档（0.02·tier）
        stack.source_mut().set_synthetic_bold(48.0, 600);
        let rb = raw_src(0.0); // B：Dec-5 行为（>24px 一律 0）
                               // ── 对账：外扩线段的 bbox 与 coverage 盒（[0,w)×[0,h)）差多少 ──
                               // `outline_contours` 会把轮廓 min 归一化到 (0,0)（origin 被抵消），
                               // 所以线段的实际落点只由「轮廓自身 bbox + offset_contours 的 d」决定，
                               // 与 `bounds` 放大后的 coverage 盒没有对齐机制。
        if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
            let upem = rustybuzz::ttf_parser::Face::parse(&bytes, 0)
                .map(|f| f.units_per_em() as f32)
                .unwrap_or(2048.0);
            let contours = zephyra_vector::text::msdf::outline_contours(
                &bytes,
                g.glyph_id as u16,
                tier as f32 / upem,
                (0.0, 0.0),
                &[],
            );
            let bold = zephyra_vector::text::synthetic_bold::offset_contours(&contours, 2.56);
            let segs = zephyra_vector::text::msdf::segments_from_contours(&bold);
            if !segs.is_empty() {
                let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for s in &segs {
                    x0 = x0.min(s.a.0).min(s.b.0);
                    y0 = y0.min(s.a.1).min(s.b.1);
                    x1 = x1.max(s.a.0).max(s.b.0);
                    y1 = y1.max(s.a.1).max(s.b.1);
                }
                eprintln!(
                    "[abl] '{ch}' 外扩线段 bbox = ({x0:.2},{y0:.2})..({x1:.2},{y1:.2})，\
                     coverage 盒应为 (0,0)..(?,?)；线段应落在外扩 bounds 内"
                );
            }
        }
        let (Some(ra), Some(rb)) = (ra, rb) else {
            eprintln!("[abl] '{ch}' 栅格化失败");
            continue;
        };
        let run = |label: &str, r: &zephyra_vector::text::AtlasRaster, d: f32| {
            let pw = r.width as usize + 2 * SDF_PADDING as usize;
            let ph = r.height as usize + 2 * SDF_PADDING as usize;
            // 直接栅格化位图的 padding 剖面（排除「图集条目 ≠ 直接栅格化」的可能）
            let pad = SDF_PADDING as usize;
            let m = |x: usize, y: usize| -> f32 {
                let i = (y * pw + x) * 4;
                if i + 2 >= r.sdf.len() {
                    return -1.0;
                }
                let (a, b, c) = (
                    r.sdf[i] as f32 / 255.0,
                    r.sdf[i + 1] as f32 / 255.0,
                    r.sdf[i + 2] as f32 / 255.0,
                );
                a.min(b).max(a.max(b).min(c))
            };
            let mx = pad + r.width as usize / 2;
            let mut line = String::new();
            let mut aline = String::new();
            for y in 0..pad {
                let i = (y * pw + mx) * 4;
                if i + 3 < r.sdf.len() {
                    line.push_str(&format!(" {:.2}", m(mx, y)));
                    aline.push_str(&format!(" {:.2}", r.sdf[i + 3] as f32 / 255.0));
                }
            }
            eprintln!("[abl] '{ch}' {label} 顶 padding(中线x={mx}) RGB-median: {line}");
            eprintln!("[abl] '{ch}' {label} 顶 padding(中线x={mx}) A(真实SDF): {aline}");
            // core 中列前 14 行：RGB 边缘 vs A 边缘的位置差（对齐判据）
            let mut rl = String::new();
            let mut al = String::new();
            for y in pad..pad + 14 {
                let i = (y * pw + mx) * 4;
                if i + 3 < r.sdf.len() {
                    let (rr, gg, bb) = (
                        r.sdf[i] as f32 / 255.0,
                        r.sdf[i + 1] as f32 / 255.0,
                        r.sdf[i + 2] as f32 / 255.0,
                    );
                    rl.push_str(&format!(" {:.2}", rr.min(gg).max(rr.max(gg).min(bb))));
                    al.push_str(&format!(" {:.2}", r.sdf[i + 3] as f32 / 255.0));
                }
            }
            eprintln!("[abl] '{ch}' {label} core 首 14 行 RGB: {rl}");
            eprintln!("[abl] '{ch}' {label} core 首 14 行 A  : {al}");
            let my = pad + r.height as usize / 2;
            let mut line = String::new();
            for x in 0..pad {
                line.push_str(&format!(" {:.2}", m(x, my)));
            }
            eprintln!("[abl] '{ch}' {label} 左 padding(中线y={my}): {line}");
            let st = bitmap_stats(&r.sdf, pw, ph);
            // 显示网格 = core·scale（padded 盒同样缩放，与 emit 的 dst 对齐）
            let sc = 48.0 / r.base_px;
            let dw = ((pw as f32) * sc).round() as usize;
            let dh = ((ph as f32) * sc).round() as usize;
            let (t, c, aa) = evaluate(
                &r.sdf, pw, ph, 0.0, 0.0, 1.0, 1.0, dw, dh, w_mask, emb, None, 8,
            );
            let ts = cov_stats(&t, dw, dh);
            let cs = cov_stats(&c, dw, dh);
            eprintln!(
                "[abl] '{ch}' {label}: core={}x{} ink={} solid={} peak={:.3} | grid={}x{} \
                 真值 solid={} cov={:.1} | 复刻 solid={} cov={:.1} aa={aa:.4}",
                r.width,
                r.height,
                st.ink,
                st.solid,
                st.peak,
                dw,
                dh,
                ts.solid,
                ts.cov_sum,
                cs.solid,
                cs.cov_sum,
            );
            let rows: Vec<String> = cs
                .rows
                .iter()
                .zip(cs.rows_idx.iter())
                .take(8)
                .map(|(c, y)| format!("{y}:{c:.2}"))
                .collect();
            eprintln!("[abl]   复刻前 8 有墨行: {}", rows.join(" "));
            print_map(label, &c, dw, dh);
            let _ = d;
        };
        run("d=2.56(当前)", &ra, 2.56);
        run("d=0(Dec-5)", &rb, 0.0);
    }
}

/// 检查 hero 字形图集位图的 **padding 区**（轮廓外 8 纹素）SDF 值：
/// 若 padding 里出现 ≈0.5 的中间值，说明外扩后的 edge segments 泄漏到了
/// coverage 之外 —— 屏幕上就是字形上方那一排散乱淡纹（用户 12-10 追报的
/// 「'ep'上方还是看起来有问题」）。
///
/// 同时量 core 尺寸：外扩 d>0 时 core 若与 d=0 相同，证明外扩被裁在了
/// 按**未外扩轮廓**算出的 w/h 里（`ab_glyph_source::rasterize`）。
#[test]
fn hero_padding_leak_check() {
    let (mut stack, note) = from_system_font_set();
    eprintln!("[pad] {note}");
    for (ch, px, weight) in [('e', 48.0f32, 600u16), ('p', 48.0, 600)] {
        let style = TextStyle {
            size: px,
            family: Some("Geist".to_string()),
            weight,
            ..TextStyle::default()
        };
        let shaped = stack.shape(&ch.to_string(), &style, None);
        let Some((_t, _q)) =
            stack.glyph_quads(&shaped, zephyra_vector::core::Point::new(0.0, 0.0), &style)
        else {
            continue;
        };
        let g = &shaped.lines[0].glyphs[0];
        let tier = sdf_tier(px);
        let atlas = stack.atlas();
        let side = atlas.size() as usize;
        let pixels = atlas.pixels().to_vec();
        let Some(entry) = atlas.get(g.font_id, g.glyph_id, tier | (1u32 << 31) | (3u32 << 27))
        else {
            eprintln!("[pad] '{ch}' 无加粗条目");
            continue;
        };
        let pad = SDF_PADDING as usize;
        // `entry.uv` 是 **core 原点**（shader_replica_probe 用 `uv - pad` 取 padded 盒）。
        let cx = entry.uv.x as usize;
        let cy = entry.uv.y as usize;
        let cw = entry.size.width as usize;
        let chh = entry.size.height as usize;
        eprintln!(
            "[pad] '{ch}' core={cw}x{chh} padded={}x{} core_uv=({cx},{cy}) padded_uv=({},{})",
            cw + 2 * pad,
            chh + 2 * pad,
            cx - pad,
            cy - pad
        );
        let med = |x: usize, y: usize| -> f32 {
            let i = (y * side + x) * 4;
            if i + 2 >= pixels.len() {
                return -1.0;
            }
            let (r, g, b) = (
                pixels[i] as f32 / 255.0,
                pixels[i + 1] as f32 / 255.0,
                pixels[i + 2] as f32 / 255.0,
            );
            r.min(g).max(r.max(g).min(b))
        };
        // 顶部 padding = core 之上 8 纹理（由外到内），取 core 中线 x
        let mid_x = cx + cw / 2;
        eprintln!(
            "[pad] 顶 padding median（core 中线 x={mid_x}，由外到内 y={}..{}）:",
            cy - pad,
            cy - 1
        );
        let mut line = String::new();
        for y in (cy - pad)..cy {
            line.push_str(&format!(" {:.2}", med(mid_x, y)));
        }
        eprintln!("[pad]  {line}");
        let mid_y = cy + chh / 2;
        eprintln!(
            "[pad] 左 padding median（core 中线 y={mid_y}，由外到内 x={}..{}）:",
            cx - pad,
            cx - 1
        );
        let mut line = String::new();
        for x in (cx - pad)..cx {
            line.push_str(&format!(" {:.2}", med(x, mid_y)));
        }
        eprintln!("[pad]  {line}");
        // core 第一行（轮廓顶）对比：外扩后这里应该更"实"
        eprintln!("[pad] core 首行 median 前 12 纹素:");
        let mut line = String::new();
        for x in pad..pad + 12 {
            line.push_str(&format!(" {:.2}", med(x, pad)));
        }
        eprintln!("[pad]  {line}");
    }
}

#[test]
fn forensics() {
    let only = std::env::var("FG_ONLY").ok();
    let aa_override = std::env::var("FG_AA")
        .ok()
        .and_then(|s| s.parse::<f32>().ok());
    let emb_override = std::env::var("FG_EMB")
        .ok()
        .and_then(|s| s.parse::<f32>().ok());
    let sub: usize = std::env::var("FG_SUB")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8);
    let step: usize = std::env::var("FG_STEP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2);
    eprintln!(
        "[fg] aa_override={aa_override:?} emb_override={emb_override:?} sub={sub} step={step}"
    );

    let (mut stack, note) = from_system_font_set();
    eprintln!("[fg] {note}");

    for case in cases() {
        if let Some(f) = &only {
            if !case.label.contains(f.as_str()) {
                continue;
            }
        }
        let cjk = is_cjk(case.ch);
        eprintln!(
            "\n════════════════ '{ch}' {px}px/{weight}（{label}） cjk={cjk} ════════════════",
            ch = case.ch,
            px = case.px,
            weight = case.weight,
            label = case.label,
        );

        // ── 1. app 同序 ──
        let style = TextStyle {
            size: case.px,
            family: Some("Geist".to_string()),
            weight: case.weight,
            ..TextStyle::default()
        };
        let shaped = stack.shape(&case.ch.to_string(), &style, None);
        let Some((_tex, quads)) =
            stack.glyph_quads(&shaped, zephyra_vector::core::Point::new(0.0, 0.0), &style)
        else {
            eprintln!("[fg] 无 quads，跳过");
            continue;
        };
        let q = &quads[0];
        let g = &shaped.lines[0].glyphs[0];
        let tier = sdf_tier(case.px);
        let atlas = stack.atlas();
        let side = atlas.size() as usize;
        let pixels = atlas.pixels().to_vec();
        let Some(meta) = find_entry(atlas, g.font_id, g.glyph_id, tier) else {
            eprintln!("[fg] 图集无条目，跳过");
            continue;
        };
        let EntryMeta {
            key: key_name,
            gap_half,
            uv_x: uvx,
            uv_y: uvy,
            core_w: cw,
            core_h: chh,
            spread,
        } = meta;
        let pad = SDF_PADDING as f32;
        let (ox, oy) = (uvx - pad, uvy - pad);
        let (pw, ph) = (cw + 2.0 * pad, chh + 2.0 * pad);
        let dst_w = q.dst.width as usize;
        let dst_h = q.dst.height as usize;
        eprintln!(
            "[geom] dst={:.2}x{:.2} @({:.2},{:.2}) frac=({:.3},{:.3}) mask w={:.4} emb={:.4} kind={:?}",
            q.dst.width, q.dst.height, q.dst.x, q.dst.y,
            q.dst.x.fract(), q.dst.y.fract(), q.mask.w(), q.mask.embolden(), q.mask,
        );
        eprintln!(
            "[atlas] fid={} gid={} key={key_name} tier={tier} uv=({uvx},{uvy}) core={cw}x{chh} \
             padded={pw}x{ph} spread={spread} side={side} scale={:.4}",
            g.font_id,
            g.glyph_id,
            case.px / 128.0,
        );
        // 2026-12-10 内缝护栏：图集插入时扫的最窄内缝半宽（基准纹素），以及
        // ffective_embolden 据此算出的 emb 上限（窄缝清单在 2b 段位图就绪后打）。
        {
            let cap = 1.5 * gap_half / (2.0 * 8.0);
            eprintln!(
                "[gap] 最窄内缝半宽={gap_half:.2}纹素 → emb 护栏 cap={cap:.4}；\
                 实际emit emb={:.4}（SMALL_TEXT_EMBOLDEN=0.25 会被帽住）",
                q.mask.embolden()
            );
        }

        // ── 2. 位图统计 + ASCII ──
        let px0 = ox as usize;
        let py0 = oy as usize;
        let pwi = pw as usize;
        let phi = ph as usize;
        let mut bmp = vec![0u8; pwi * phi * 4];
        for y in 0..phi {
            for x in 0..pwi {
                let i = ((py0 + y) * side + (px0 + x)) * 4;
                let j = (y * pwi + x) * 4;
                if i + 3 < pixels.len() {
                    bmp[j..j + 4].copy_from_slice(&pixels[i..i + 4]);
                }
            }
        }
        let st = bitmap_stats(&bmp, pwi, phi);
        eprintln!(
            "[bitmap] padded={}x{} ink(>0.5)={} solid(>0.65)={} peak={:.3} 最宽横段={}纹素(={:.2}显示px) 最宽纵段={}纹素(={:.2}显示px)",
            st.padded_w, st.padded_h, st.ink, st.solid, st.peak,
            st.max_h_run, st.max_h_run as f32 * case.px / 128.0,
            st.max_v_run, st.max_v_run as f32 * case.px / 128.0,
        );
        eprintln!("[bmap] padded 位图 median 图（step={step}）");
        for y in (0..phi).step_by(step) {
            let mut line = String::new();
            for x in (0..pwi).step_by(step) {
                let i = (y * pwi + x) * 4;
                let m = median3(
                    bmp[i] as f32 / 255.0,
                    bmp[i + 1] as f32 / 255.0,
                    bmp[i + 2] as f32 / 255.0,
                );
                line.push(ramp(m));
            }
            eprintln!("[bmap] {line}");
        }

        // ── 2b. 分通道剖面：顶横中列 + 竖画中列的 R/G/B/A 原值 ──
        // 2026-12-10：头条 fracture。位图 median 连续但屏幕有黑孔，需要看
        // 三通道在笔画内部是否互相打架（median-of-3 在同轴两条对边同时
        // 落在两个通道时会掉到 0.5 阈值附近，bilinear + 4tap 一抖就翻黑）。
        {
            let mid_top = pwi / 2;
            let col = |label: &str, cx: usize| {
                let mut rl = String::new();
                let mut gl = String::new();
                let mut bl = String::new();
                let mut al = String::new();
                for y in 0..phi.min(24) {
                    let i = (y * pwi + cx) * 4;
                    if i + 3 < bmp.len() {
                        rl.push_str(&format!("{:3} ", bmp[i]));
                        gl.push_str(&format!("{:3} ", bmp[i + 1]));
                        bl.push_str(&format!("{:3} ", bmp[i + 2]));
                        al.push_str(&format!("{:3} ", bmp[i + 3]));
                    }
                }
                eprintln!("[chan] {label} x={cx} R: {rl}");
                eprintln!("[chan] {label} x={cx} G: {gl}");
                eprintln!("[chan] {label} x={cx} B: {bl}");
                eprintln!("[chan] {label} x={cx} A: {al}");
            };
            col("顶横中列", mid_top);
            col("竖画中列", pwi / 2 + pwi / 5);
        }

        // 2026-12-10 窄缝清单：把所有 <=8 纹素的内缝连位置打出来 —— 确认护栏
        // 保护的到底是哪个特征（覀 四格 or 女 的缝）。
        {
            let pad = SDF_PADDING as usize;
            // bmp 已经是 padded 尺寸，核心区 = 去掉四周 pad。
            let (cw, ch) = (pwi - 2 * pad, phi - 2 * pad);
            let a = |x: usize, y: usize| bmp[(y * pwi + x) * 4 + 3];
            let mut hits: Vec<(usize, usize, u32)> = Vec::new();
            for pass in 0..2 {
                let (outer, inner) = if pass == 0 { (ch, cw) } else { (cw, ch) };
                for o in pad..pad + outer {
                    let mut run = 0u32;
                    let mut seen = false;
                    let mut start = 0usize;
                    for i in pad..pad + inner {
                        let (x, y) = if pass == 0 { (i, o) } else { (o, i) };
                        if a(x, y) >= 128 {
                            if seen && run > 2 && run <= 8 {
                                hits.push((start, o, run));
                            }
                            seen = true;
                            run = 0;
                        } else if seen {
                            if run == 0 {
                                start = i;
                            }
                            run += 1;
                        }
                    }
                }
            }
            hits.sort_by_key(|h| h.2);
            let shown: Vec<String> = hits
                .iter()
                .take(8)
                .map(|h| format!("{}纹素@缝起点{}", h.2, h.0))
                .collect();
            eprintln!(
                "[gap] 窄缝清单（<=8纹素，前 8 条，行扫+列扫）: {}",
                shown.join("  ")
            );
        }
        // ── 2c. 栅格化器对账：ab_glyph 原生覆盖 vs offset_contours+rasterize_contours ──
        // 2026-12-10 夜：用户放大「要」的上部（覀）——框顶/框底横在位图里只有
        // ~4 纹素高（顶横 12 纹素），屏上断口+糊带。coverage 在 d>0 时被
        // `rasterize_contours` **整体替换**（ab_glyph 的 `outlined.draw` 结果
        // 被丢弃），而 94f4eaf 的回退修复让 A 通道（真实 SDF）比以前更要命。
        // 这里把两个栅格化器的输出并排打出来，定位弱横画是谁的锅。
        {
            let cjk_path = r"C:\Windows\Fonts\msyh.ttc";
            if let Ok(bytes) = std::fs::read(cjk_path) {
                let mut src =
                    zephyra_vector::text::ab_glyph_source::AbGlyphSource::from_bytes(1, &bytes)
                        .ok();
                if let Some(src) = src.as_mut() {
                    let gid = src.glyph_in(case.ch, &style).1;
                    for (label, d) in [("d=0(ab_glyph原生)", 0.0f32), ("d=1.8(外扩栅格)", 1.8)]
                    {
                        src.set_synthetic_bold_px(d);
                        if let Some(r) = src.rasterize_in(1, gid, tier) {
                            let pw = r.width as usize + 2 * SDF_PADDING as usize;
                            let ph = r.height as usize + 2 * SDF_PADDING as usize;
                            eprintln!(
                                "[rast] {label} core={}x{} padded={pw}x{ph}",
                                r.width, r.height
                            );
                            // A 通道（真实 SDF 的灰度副本）>=128 视作墨，打位图像。
                            for y in (0..ph).step_by(step) {
                                let mut line = String::new();
                                for x in (0..pw).step_by(step) {
                                    let i = (y * pw + x) * 4;
                                    if i + 3 < r.sdf.len() {
                                        let a = r.sdf[i + 3];
                                        line.push(if a >= 200 {
                                            '#'
                                        } else if a >= 128 {
                                            '+'
                                        } else if a >= 64 {
                                            '*'
                                        } else if a > 0 {
                                            '.'
                                        } else {
                                            ' '
                                        });
                                    }
                                }
                                eprintln!("[rast] {line}");
                            }
                        }
                    }
                    src.set_synthetic_bold_px(1.8);
                }
            } else {
                eprintln!("[rast] 读不到 {cjk_path}，跳过栅格化器对账");
            }
        }

        // ── 2d. 轮廓缠绕方向对账（2026-12-10 夜：外扩栅格化挖洞嫌疑）──
        {
            let cjk_path = r"C:\Windows\Fonts\msyh.ttc";
            if let Ok(bytes) = std::fs::read(cjk_path) {
                let upem = rustybuzz::ttf_parser::Face::parse(&bytes, 0)
                    .map(|f| f.units_per_em() as f32)
                    .unwrap_or(2048.0);
                let contours = zephyra_vector::text::msdf::outline_contours(
                    &bytes,
                    g.glyph_id as u16,
                    tier as f32 / upem,
                    (0.0, 0.0),
                    &[],
                );
                let mut cw = 0usize;
                let mut ccw = 0usize;
                let mut rows: Vec<String> = Vec::new();
                for (i, c) in contours.iter().enumerate() {
                    let mut a = 0.0f32;
                    for j in 0..c.len() {
                        let p = c[j];
                        let q = c[(j + 1) % c.len()];
                        a += p.0 * q.1 - q.0 * p.1;
                    }
                    a *= 0.5;
                    if a >= 0.0 {
                        cw += 1;
                    } else {
                        ccw += 1;
                    }
                    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                    for &(x, y) in c {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x);
                        y1 = y1.max(y);
                    }
                    rows.push(format!(
                        "#{i}:{} area={a:.0} bbox=({x0:.0},{y0:.0})..({x1:.0},{y1:.0}) n={}",
                        c.len(),
                        if a >= 0.0 { "CW" } else { "CCW" }
                    ));
                }
                eprintln!(
                    "[wind] '{}' 轮廓 {} 条：CW(正)={cw} CCW(负)={ccw}",
                    case.ch,
                    contours.len()
                );
                for r in rows.iter().take(20) {
                    eprintln!("[wind] {r}");
                }
            }
        }
        // ── 3. 真值 + 复刻（当前配置） ──
        let inv = 1.0 / side as f32;
        let (uvo_x, uvo_y) = (ox * inv, oy * inv);
        let (uvs_x, uvs_y) = (pw * inv, ph * inv);
        let w_mask = q.mask.w();
        let emb = emb_override.unwrap_or(q.mask.embolden());
        let (truth, repl, aa_avg) = evaluate(
            &pixels,
            side,
            side,
            uvo_x,
            uvo_y,
            uvs_x,
            uvs_y,
            dst_w,
            dst_h,
            w_mask,
            emb,
            aa_override,
            sub,
        );
        let ts = cov_stats(&truth, dst_w, dst_h);
        let rs = cov_stats(&repl, dst_w, dst_h);
        eprintln!(
            "[truth] ink={} solid={} cov_sum={:.1} | rows: {}",
            ts.ink,
            ts.solid,
            ts.cov_sum,
            fmt_rows(&ts)
        );
        print_map("tru", &truth, dst_w, dst_h);
        eprintln!(
            "[repl] aa(avg)={aa_avg:.4} w={w_mask:.4} emb={emb:.4} ink={} solid={} cov_sum={:.1} | rows: {}",
            rs.ink, rs.solid, rs.cov_sum, fmt_rows(&rs)
        );
        print_map("rep", &repl, dst_w, dst_h);

        // ── 4. 键隔离检查 + emb=0 What-if ──
        // 4a. ≤24px 下 Dec-5 契约「不分字重一律补」：用 500 字重再栅格化一次，
        //     位图应与当前（400）完全一致 —— 证明图集键没串味、两字重同档。
        //     （2026-12-09 回归修复前这里是「退役 vs Dec-5」A/B：退役配方
        //      weight<=400 → d=0，位图墨量少 23~28%；回退后两侧应当相等。）
        let peer_weight = if case.px > STEM_DARKEN_MAX_PX {
            case.weight
        } else {
            500
        };
        stack.source_mut().set_synthetic_bold(case.px, peer_weight);
        let r = stack.source_mut().rasterize_in(g.font_id, g.glyph_id, tier);
        stack.source_mut().set_synthetic_bold(case.px, case.weight); // 还原
        let Some(r) = r else {
            eprintln!("[peer] 直接栅格化失败，跳过键隔离检查");
            continue;
        };
        let dpw = r.width as usize + 2 * SDF_PADDING as usize;
        let dph = r.height as usize + 2 * SDF_PADDING as usize;
        let d5_st = bitmap_stats(&r.sdf, dpw, dph);
        let expect_d = dec5_synthetic_bold(case.px, case.weight);
        eprintln!(
            "[peer] 同档字重({peer_weight})位图 core={}x{} padded={}x{} ink={} solid={} peak={:.3} | \
             当前(weight={}) ink={} solid={} | {} | 期望 d={:.3}",
            r.width, r.height, dpw, dph, d5_st.ink, d5_st.solid, d5_st.peak,
            case.weight, st.ink, st.solid,
            if d5_st.ink == st.ink { "一致 ✓（≤24px 不分字重）" } else { "不一致 ✗ 回归！" },
            expect_d,
        );
        // 4b. emb=0 What-if：同一张图集位图，关掉阈值补墨（SMALL_TEXT_EMBOLDEN）
        //     重放 shader 数学 —— 永久保留的 What-if 轴，回答「补墨值多少墨」。
        let (_t0, r0, aa0) = evaluate(
            &pixels,
            side,
            side,
            uvo_x,
            uvo_y,
            uvs_x,
            uvs_y,
            dst_w,
            dst_h,
            w_mask,
            0.0,
            aa_override,
            sub,
        );
        let r0s = cov_stats(&r0, dst_w, dst_h);
        eprintln!(
            "[emb0] aa(avg)={aa0:.4} emb=0 ink={} solid={} cov_sum={:.1} | rows: {} \
             （对比当前 emb={:.4}: solid={} cov={:.1}）",
            r0s.ink,
            r0s.solid,
            r0s.cov_sum,
            fmt_rows(&r0s),
            emb,
            rs.solid,
            rs.cov_sum,
        );
        print_map("e0", &r0, dst_w, dst_h);

        // ── 5. 小结 ──
        let ch = case.ch;
        let label = case.label;
        eprintln!(
            "[sum] '{ch}' {label}: repl solid={}/{} cov={:.1}（真值 solid={}/{} cov={:.1}） | \
             emb=0 repl solid={}/{} cov={:.1} | 同档位图 ink={} vs 当前 {}",
            rs.solid,
            rs.ink,
            rs.cov_sum,
            ts.solid,
            ts.ink,
            ts.cov_sum,
            r0s.solid,
            r0s.ink,
            r0s.cov_sum,
            d5_st.ink,
            st.ink,
        );
    }
}
