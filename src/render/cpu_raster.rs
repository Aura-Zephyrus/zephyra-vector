//! CPU 参考光栅器：把 `quad::expand` 的顶点流**在 CPU 上画出来**，写成一张图。
//!
//! # 它回答什么问题
//!
//! 「顶点流本身对不对」与「GPU 有没有把它画出来」是**两件事**。本模块回答前者：
//!
//! ```text
//! DisplayList ──quad::expand──▶ 顶点流 ──本模块──▶ 一张 RGBA 图（能打开看）
//!                                  │
//!                                  └──GPU──▶ 屏幕（本机阻塞，见 tests/d3d11_draw.rs）
//! ```
//!
//! 两者吃的是**同一个**顶点流。所以：
//!
//! - 这张图对、屏幕空白 ⇒ 顶点流没问题，嫌疑落在 GPU 环节（纹理格式 / 采样器 /
//!   混合 / 视口）。本项目现在正处在这个状态。
//! - 这张图也空 ⇒ 不用再查 GPU，`expand` 或它上游就已经错了。
//!
//! 本项目反复出现「不报错但什么都不画」，每次都只能靠猜。有了它就能先排除一大半 ——
//! 这是本仓库里**唯一**能在 GPU 不可用时给出像素级判据的东西。
//!
//! # 范围
//!
//! 只实现 `kind` 的矩形与字形两个分支：
//!
//! - `RECT`：照 `zephyra.hlsl` 的 `PSMain` 逐行重演 SDF 圆角 + 描边；
//! - `GLYPH`：按 uv 采样字形图集，取 alpha 当覆盖率；
//! - `IMAGE`：**不画**。它绑的是图像纹理而非字形图集，去采样字形图集会画出完全
//!   不相干的图案 —— 那比留空更难查。
//!
//! # 它**不是**像素级金标准
//!
//! 覆盖率是逐像素求值（GPU 是多点采样），字形用最近邻（GPU 那边的采样器由宿主决定）。
//! 所以边缘锐度会与实际画面有可见差别。
//!
//! 它能告诉你：**形状对不对、位置对不对、有没有内容**。
//! 它不能告诉你：**抗锯齿边缘和 GPU 完全一致**。
//!
//! # 为什么这里没有 `#![cfg(windows)]`
//!
//! 本模块是**纯 `std`**：顶点流进来，覆盖率在 CPU 上求值，输出一块 `Vec<u8>`。
//! 它一个系统 API 都不碰，所以任何平台都能编译 ——
//! 曾经这里挂着 `#![cfg(windows)]`，那是照着同目录的宿主 crate 抄来的，
//! 于是非 Windows 平台上 `cpu_raster` 整个消失，`cpu_only` 跟着编不过
//! （`unresolved import crate::cpu_raster`），`--dump-cpu` 这条自验路也一并没了。

use crate::render::quad::{self, kind, Vertex};

/// 与 shader 里的 `TEXT_CONTRAST` 一致（Skia `SK_GAMMA_CONTRAST` 默认值）。
const TEXT_CONTRAST: f32 = 0.5;

/// WGSL `10_shade.wgsl.part:2-7` / HLSL `srgb_to_linear` 的 CPU 镜像。
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// WGSL `linear_to_srgb` 的 CPU 镜像。
fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// WGSL `apply_text_contrast(a, src)`（`:14-17`）的逐项镜像。
///
/// ⚠ 曾经 CPU 写死 `TEXT_CONTRAST = 0.5` 作为系数，只在 `src == 0`（黑字）时
/// 与 GPU 一致。GPU 现在把系数乘上 `srgb_to_linear(1 - src)`（按**前景色**反解
/// 的背景线性亮度）；这里必须拿同一个 `src` 才能逐像素可比。`blend()` 本身拿
/// 不到这个量，所以由 `quad()` 在混合前算好。
fn apply_text_contrast(a: f32, src: f32) -> f32 {
    let c = TEXT_CONTRAST * srgb_to_linear((1.0 - src).clamp(0.0, 1.0));
    a + (1.0 - a) * c * a
}

/// HLSL `shade.hlsli:80-99` / WGSL `skia_correcting_lut` 的 CPU 镜像（mode 6）。
///
/// Skia 的 correcting LUT 按文字色的 8-bit BT.709 亮度桶（3 bit）选一张表；
/// CPU scaler 已把相位 + 栅格化烘进 A8 覆盖率，这里只再做这一道 LUT。
fn skia_correcting_lut(a: f32, src_rgb: [f32; 3]) -> f32 {
    let b = src_rgb.map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5).floor());
    let lum8 = ((b[0] * 54.0 + b[1] * 183.0 + b[2] * 19.0) / 256.0).floor();
    let bucket = (lum8 / 32.0).floor();
    let src = (bucket * 32.0) / 255.0;
    let dst = 1.0 - src;
    let lin_src = srgb_to_linear(src);
    let lin_dst = srgb_to_linear(dst);
    let srca = a + (1.0 - a) * (0.5 * lin_dst) * a;
    let lin_out = lin_src * srca + (1.0 - srca) * lin_dst;
    let encoded = linear_to_srgb(lin_out);
    let mut corrected = ((encoded - dst) / (src - dst)).clamp(0.0, 1.0);
    // crbug 141425：中灰附近撤销不连续分支。
    if (src - dst).abs() < 1.0 / 256.0 {
        corrected = (255.0 * srca + 0.5).floor() / 255.0;
    }
    corrected
}

/// UNORM8 → 整数字节（`floor(x*255+0.5)`），Skia 整数 blit 的第一步。
fn skia_unorm8_to_byte(v: f32) -> i32 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5).floor() as i32
}

/// `SkBlitter_ARGB32.cpp:41-46`：`dst + ((src-dst)*scale >> 5)`。
fn skia_blend_32(src: i32, dst: i32, scale: i32) -> i32 {
    dst + (((src - dst) * scale) as f32 / 32.0).floor() as i32
}

/// `SkBlitter_ARGB32.cpp:57-69`：5/6/5 覆盖率 → 0..32 → 乘 srcA256 → `>> 8`。
fn skia_lcd16_scales(c565: [f32; 3], src_a8: i32) -> [i32; 3] {
    let upscale = |v: i32| v + (v >> 4); // skia_upscale_31_to_32
    let r5 = (c565[0].clamp(0.0, 1.0) * 31.0 + 0.5).floor() as i32;
    let g6 = (c565[1].clamp(0.0, 1.0) * 63.0 + 0.5).floor() as i32;
    let b5 = (c565[2].clamp(0.0, 1.0) * 31.0 + 0.5).floor() as i32;
    let up = [upscale(r5), upscale(g6 >> 1), upscale(b5)];
    let src_a256 = src_a8 + (src_a8 >> 7); // SkAlpha255To256
    [
        (up[0] * src_a256) >> 8,
        (up[1] * src_a256) >> 8,
        (up[2] * src_a256) >> 8,
    ]
}

/// Skia `pack4xHToMask` 的 12-tap 高斯 FIR（除以 256）。
const FIR_R: [f32; 12] = [3., 11., 28., 51., 64., 57., 36., 16., 5., 1., 0., 0.];
const FIR_G: [f32; 12] = [0., 2., 8., 22., 43., 61., 61., 43., 22., 8., 2., 0.];
const FIR_B: [f32; 12] = [0., 0., 1., 5., 16., 36., 57., 64., 51., 28., 11., 3.];

/// 一张 RGBA8 位图（**线性**颜色，未做 sRGB 编码）。
///
/// 为什么是线性：与着色器输出一致。sRGB 编码只发生在**写文件给人看**的那一侧
/// （见 [`crate::write_bmp`] 的 `encode_srgb`）。混进渲染会让「像素值对不对」
/// 这个判据变得不可用。
pub struct CpuCanvas {
    pub width: u32,
    pub height: u32,
    /// RGBA8，每像素 4 字节。
    pub pixels: Vec<u8>,
}

impl CpuCanvas {
    /// 铺一块纯色。
    pub fn new(width: u32, height: u32, clear: [f32; 4]) -> Self {
        let px = to_bytes(clear);
        let mut pixels = vec![0u8; (width * height) as usize * 4];
        for p in pixels.chunks_exact_mut(4) {
            p.copy_from_slice(&px);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    /// 覆盖一个像素。
    ///
    /// 混合组合与 D3D11 侧一致：`Src/InvSrc = ALPHA/INV_SRC_ALPHA`，
    /// alpha 通道 `ONE/INV_SRC_ALPHA`。抄错这条会让半透明区域整体偏暗 ——
    /// 那时看起来像「颜色不对」，而根因在参考实现自己身上，是最难查的一类。
    ///
    /// # ⚠⚠ 顶点色**已经预乘过 alpha**（`quad::expand` 里做的，见
    /// `quad::tests::vertex_color_is_premultiplied`）
    ///
    /// 所以这里**不能**再乘一次 alpha：
    ///
    /// ```text
    /// 预乘源 + ONE/INV_SRC_ALPHA  ⇒  dst = src + dst·(1 − src.a)
    /// ```
    ///
    /// 而早先写的是 `dst = src·a + dst·(1 − src.a)` —— 那是**把 alpha 用了两次**
    /// （一次在预乘里，一次在这里）。
    ///
    /// # 实测症状（液态玻璃页）
    ///
    /// 玻璃块的底色是 `#ffffff4d`（白 @ 30%），压在**白**竖条上。
    /// 正确的结果是**白叠白 = 白**（255）；双重预乘那一版算出
    /// `0.302² × 255 + 0.698 × 255 = 201`（线性）⇒ 编码回 sRGB 是 **229**。
    /// 于是「玻璃块压在白条上」从「完全看不出来」变成「差一点点灰」——
    /// 两种都不是想要的，而**只有对照 GPU 才分得清是哪一个**。
    ///
    /// ⚠ 那层底色后来被整个删掉了（玻璃改成零底色、纯折射表达层级，
    /// 见 `docs/dev-log/2026-10-liquid-glass-refraction-fixes.md` 第九节）——
    /// 现在去玻璃页复现不出这个症状。这条记录留着是因为它是**实测**，
    /// 症状与算式都成立，只是载体换了。
    ///
    /// # `coverage` 还要再乘一次
    ///
    /// 抗锯齿覆盖率是**覆盖率**，不是 alpha：它同时缩放源色与源 alpha。
    /// 顶点色里的 alpha 是「这个图元自己的不透明度」，两者不能混。
    fn blend(&mut self, x: i32, y: i32, color: [f32; 4], coverage: f32) {
        if coverage <= 0.0 || x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let a = (color[3] * coverage).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let inv = 1.0 - a;
        let i = (y as u32 * self.width + x as u32) as usize * 4;
        let dst_a = self.pixels[i + 3] as f32 / 255.0;
        for (ch, dst) in self.pixels[i..i + 3].iter_mut().enumerate() {
            // 源色已按自己的 alpha 预乘过；这里只再乘一次**覆盖率**。
            let s = color[ch] * 255.0 * coverage;
            let d = *dst as f32;
            *dst = (s + d * inv).round().clamp(0.0, 255.0) as u8;
        }
        self.pixels[i + 3] = ((a + dst_a * inv) * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    /// 画一个三角形（`chunk` 是 3 个顶点，`kind::PATH`）。
    ///
    /// # 为什么这里也需要一个光栅器
    ///
    /// `Command::Path` 是**唯一**不走 SDF 的图元：它在 `quad::expand` 里已经被
    /// 展平成三角形（多边形没有解析距离，边缘 AA 靠 MSAA），所以 CPU 侧只能
    /// 按三角形逐个填。
    ///
    /// ⚠️ 本方法曾经**不存在** —— `draw_batch` 只遍历 `solid` 与 `images` 两段，
    /// 于是 `paths` 整段从未被光栅化。症状极其安静：`report.path_triangles`
    /// 照常增长（几何统计看着很健康），图里却一个图标都没有。而 `--dump-cpu`
    /// 正是本仓**唯一**的像素级自验手段 —— 也就是说「图标在参考图里看不见」
    /// 这件事，靠人眼看图是发现不了的（没人会怀疑"图上少东西"是自己看错）。
    ///
    /// 这与历史上 `images` 那段是**同一个洞**（那里的注释还留着）。教训一致：
    /// 新增图元段时，必须同时问「谁消费它」，而不只是「谁生产它」。
    ///
    /// 覆盖率用 4×4 子采样近似 MSAA：GPU 上是多点采样，这里要在**没有**
    /// 多点采样的前提下给出可看的边缘（硬边会让参考图看起来像渲染坏了）。
    fn triangle(&mut self, chunk: &[Vertex]) {
        if chunk.len() < 3 {
            return;
        }
        let to_px = |ndc: [f32; 2]| {
            (
                (ndc[0] * 0.5 + 0.5) * self.width as f32,
                (0.5 - ndc[1] * 0.5) * self.height as f32,
            )
        };
        let p = [
            to_px(chunk[0].position),
            to_px(chunk[1].position),
            to_px(chunk[2].position),
        ];
        // 有向面积：0 = 退化（三点共线），`expand` 已经滤过一次，这里是兜底。
        let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
        if area.abs() < 1e-9 {
            return;
        }
        let min_x = p.iter().map(|q| q.0).fold(f32::MAX, f32::min);
        let max_x = p.iter().map(|q| q.0).fold(f32::MIN, f32::max);
        let min_y = p.iter().map(|q| q.1).fold(f32::MAX, f32::min);
        let max_y = p.iter().map(|q| q.1).fold(f32::MIN, f32::max);
        let x0 = min_x.floor().max(0.0) as i32;
        let x1 = max_x.ceil().min(self.width as f32) as i32;
        let y0 = min_y.floor().max(0.0) as i32;
        let y1 = max_y.ceil().min(self.height as f32) as i32;

        // 边函数：三点同号即在三角形内（与绕向无关，所以 CW / CCW 都对）。
        let edge = |a: (f32, f32), b: (f32, f32), s: (f32, f32)| {
            (b.0 - a.0) * (s.1 - a.1) - (b.1 - a.1) * (s.0 - a.0)
        };
        const SUBS: usize = 4;
        let color = chunk[0].color;
        for py in y0..y1 {
            for px in x0..x1 {
                let mut hits = 0u32;
                for sy in 0..SUBS {
                    for sx in 0..SUBS {
                        let s = (
                            px as f32 + (sx as f32 + 0.5) / SUBS as f32,
                            py as f32 + (sy as f32 + 0.5) / SUBS as f32,
                        );
                        let e = [
                            edge(p[1], p[2], s),
                            edge(p[2], p[0], s),
                            edge(p[0], p[1], s),
                        ];
                        if (e[0] >= 0.0 && e[1] >= 0.0 && e[2] >= 0.0)
                            || (e[0] <= 0.0 && e[1] <= 0.0 && e[2] <= 0.0)
                        {
                            hits += 1;
                        }
                    }
                }
                if hits > 0 {
                    // 顶点色已是预乘（见 `quad::Vertex::path`），`blend` 正是按预乘合成。
                    self.blend(px, py, color, hits as f32 / (SUBS * SUBS) as f32);
                }
            }
        }
    }

    /// 画一个四边形（`chunk` 是 4 个顶点，顺序与 `quad::quad` 一致）。
    ///
    /// # 为什么**逐像素**判覆盖率，而不是两个三角形
    ///
    /// 顶点顺序是 `(左上, 右上, 右下, 左下)`，而 `quad::INDICES` 是 `(0,1,2, 0,2,3)`
    /// —— 这两条对角线把矩形切成两个**互不重叠**的三角形。用重心坐标逐三角形光栅化
    /// 是对的，但两次采样之间的插值会被**重新归一化**，于是对角线两侧的 uv 会略有
    /// 偏差：在字形这种 7×9 像素的小块上，那点偏差足以让笔画错位一整像素。
    ///
    /// 所以这里改成**逐像素求覆盖率**：对包围盒里的每个像素，用它在矩形内的
    /// 归一化位置直接算 uv。只在**矩形内**才画 —— 这与「两个三角形并集恰好等于
    /// 矩形」等价，但没有插值偏差。
    fn quad(&mut self, chunk: &[Vertex], atlas: Option<&AtlasBitmap>) {
        let Some(a) = chunk.first() else { return };
        let to_px = |ndc: [f32; 2]| {
            (
                (ndc[0] * 0.5 + 0.5) * self.width as f32,
                (0.5 - ndc[1] * 0.5) * self.height as f32,
            )
        };
        // 四个角在屏幕上的位置：`a` 左上、`b` 右上、`c` 右下、`d` 左下。
        let corners = [
            to_px(chunk[0].position),
            to_px(chunk[1].position),
            to_px(chunk[2].position),
            to_px(chunk[3].position),
        ];
        let min_x = corners.iter().map(|p| p.0).fold(f32::MAX, f32::min);
        let max_x = corners.iter().map(|p| p.0).fold(f32::MIN, f32::max);
        let min_y = corners.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        let max_y = corners.iter().map(|p| p.1).fold(f32::MIN, f32::max);

        let w = max_x - min_x;
        let h = max_y - min_y;
        if w <= 0.0 || h <= 0.0 {
            return;
        }

        let x0 = min_x.floor().max(0.0) as i32;
        let x1 = max_x.ceil().min(self.width as f32) as i32;
        let y0 = min_y.floor().max(0.0) as i32;
        let y1 = max_y.ceil().min(self.height as f32) as i32;

        for py in y0..y1 {
            for px in x0..x1 {
                // 像素中心在矩形内的归一化位置 (u, v)，v 向下为正。
                let u = (px as f32 + 0.5 - min_x) / w;
                let v = (py as f32 + 0.5 - min_y) / h;
                // 只画矩形内。留一点点余量以免边界像素被漏掉。
                if !(-0.001..=1.001).contains(&u) || !(-0.001..=1.001).contains(&v) {
                    continue;
                }
                // 顶点属性按同样的归一化位置取。
                // uv 在四边形内线性插值：左上是 uv0，右下是 uv1。
                let uv = [
                    a.uv[0] + (chunk[2].uv[0] - a.uv[0]) * u,
                    a.uv[1] + (chunk[2].uv[1] - a.uv[1]) * v,
                ];
                // `local` 用**与硬件相同的方式**插值：取左上角顶点与右下角顶点，
                // 按同一个 (u, v) 线性混合。这样这里的 `d` 与 GPU 上算出的 `d` 逐位可比，
                // 而不是"差不多"。
                //
                // 刻意**不**做归一化：`local`、`half_size`、`corner` 三者同单位
                // （DIP 像素），相减就是真实的带符号距离。
                let local = [
                    a.local[0] + (chunk[2].local[0] - a.local[0]) * u,
                    a.local[1] + (chunk[2].local[1] - a.local[1]) * v,
                ];
                // `half_size` 标了 `nointerpolation`，四个顶点填同一个值，直接取第一个。
                let half_size = a.half_size;
                // `color` / `kind` 是逐四边形恒定的，取第一个顶点即可。
                let mut color = a.color;
                // GPU 从**预乘**顶点色反解出非预乘前景色，再取 BT.709 亮度当
                // `apply_text_contrast` 的 `src`（HLSL :351-352 / WGSL :169-170）。
                // 必须在下面彩色位图分支覆盖 `color` 之前取，否则亮度会变成纹素色。
                let src_rgb = [
                    a.color[0] / a.color[3].max(1e-4),
                    a.color[1] / a.color[3].max(1e-4),
                    a.color[2] / a.color[3].max(1e-4),
                ];
                let src_lum = src_rgb[0] * 0.2126 + src_rgb[1] * 0.7152 + src_rgb[2] * 0.0722;
                // SKIA_A8(6) / SKIA_LCD16(7) 的覆盖率已由 scaler 的 correcting LUT
                // 处理过，末尾不能再跑 mode 0 的 contrast/gamma（GPU 的同名标志）。
                let mut skip_text_correction = false;
                // 设备像素网格相位（阶段 1）：CPU 片元中心 (px+0.5, py+0.5) 等价于
                // GPU 的 SV_Position；同一公式 `floor(clip.x) - clip.x`，不需要新的
                // 顶点字段。duv_dx 是一个屏幕像素的 UV 步长，两个方言共用。
                let clip_x = px as f32 + 0.5;
                let sample_bias_px = clip_x.floor() - clip_x;
                let duv_dx = (chunk[2].uv[0] - a.uv[0]) / w.max(1.0);
                let mut coverage = match a.kind {
                    k if (k - kind::GLYPH).abs() < 0.01 => {
                        // `shape` 在字形分支里是采样模式码（矩形分支仍当角形状参数）。
                        let mode = a.shape;
                        let half = a.corner[0];
                        let emb = a.corner[1];
                        if mode < 0.5 {
                            atlas.map(|at| at.sample_alpha(uv)).unwrap_or(0.0)
                        } else if mode < 1.5 {
                            // 单通道 SDF：半宽由排版端按显示字号算好。
                            let s = atlas.map(|at| at.sample_sdf(uv)).unwrap_or(0.0);
                            smoothstep(0.5 - half, 0.5 + half, s)
                        } else if mode < 2.5 {
                            // 灰度 MSDF：4x 设备像素网格子样本均值，与 GPU mode 2
                            // 的 `msdf_coverage_4x` 逐项镜像（等权、零交叉不变）。
                            let mut c = 0.0f32;
                            for k in 0..4 {
                                let off = sample_bias_px + (k as f32 + 0.5) * 0.25;
                                let u = [uv[0] + off * duv_dx, uv[1]];
                                let [r, g, b] =
                                    atlas.map(|at| at.sample_msdf(u)).unwrap_or([0.0; 3]);
                                c += smoothstep(
                                    0.5 - half - emb,
                                    0.5 + half - emb,
                                    median3(r, g, b),
                                );
                            }
                            c * 0.25
                        } else if mode < 4.5 {
                            // LCD：与 GPU 同一套 Skia 12-tap FIR，三个子像素中心
                            // 经 sample_bias_px 一并落到设备像素网格。CPU 参考路径
                            // 没有逐通道 alpha，三通道覆盖率按感知权重折成标量。
                            let dir = if mode < 3.5 { 1.0 } else { -1.0 };
                            let (mut cr, mut cg, mut cb) = (0.0f32, 0.0f32, 0.0f32);
                            for k in 0..12 {
                                let off = sample_bias_px + dir * (k as f32 - 5.5) * 0.25;
                                let u = [uv[0] + off * duv_dx, uv[1]];
                                let [r, g, b] =
                                    atlas.map(|at| at.sample_msdf(u)).unwrap_or([0.0; 3]);
                                let c = smoothstep(
                                    0.5 - half - emb,
                                    0.5 + half - emb,
                                    median3(r, g, b),
                                );
                                cr += FIR_R[k] / 256.0 * c;
                                cg += FIR_G[k] / 256.0 * c;
                                cb += FIR_B[k] / 256.0 * c;
                            }
                            cr.min(1.0) * 0.30 + cg.min(1.0) * 0.59 + cb.min(1.0) * 0.11
                        } else if mode < 5.5 {
                            // CBDT / 精确合成后的 COLR：图集里是直出 RGBA，
                            // 颜色来自纹素（不是文字色），alpha 即覆盖率。
                            let [r, g, b, a] =
                                atlas.map(|at| at.sample_rgba(uv)).unwrap_or([0.0; 4]);
                            color = [r, g, b, 1.0];
                            a
                        } else if mode < 6.5 {
                            // SKIA_A8(6)：图集 alpha 是 scaler 的最终覆盖率字节。
                            // GPU 在这里只做一次 Skia correcting LUT（shade.hlsli:416-421
                            // / 10_shade.wgsl.part:219-222），**不能**落进下面的
                            // 「atlas byte = final color」catch-all，也不能再走末尾
                            // 的 contrast/gamma 二次校正。
                            skip_text_correction = true;
                            skia_correcting_lut(
                                atlas.map(|at| at.sample_alpha(uv)).unwrap_or(0.0),
                                src_rgb,
                            )
                        } else {
                            // SKIA_LCD16(7)：图集 RGB 是 LUT 后的 5/6/5 子像素
                            // 覆盖率，GPU（shade.hlsli:422-453 / 10_shade.wgsl.part:223-240）
                            // 用 Skia 整数 blit 逐通道算出最终色，alpha=1 原样写入。
                            // 本参考光栅有自己的目标缓冲，直接拿当前像素当 dst 做
                            // 同一套整数运算；画布存线性字节，Skia 在编码字节空间
                            // 混色，所以进出各做一次 sRGB 传递。
                            skip_text_correction = true;
                            let c565 = atlas.map(|at| at.sample_rgba(uv)).unwrap_or([0.0; 4]);
                            let src_a8 = skia_unorm8_to_byte(a.color[3]);
                            let scales = skia_lcd16_scales([c565[0], c565[1], c565[2]], src_a8);
                            if scales == [0, 0, 0] {
                                // GPU `discard`：保留目标像素。
                                continue;
                            }
                            let src8 = src_rgb.map(skia_unorm8_to_byte);
                            let i = (py as u32 * self.width + px as u32) as usize * 4;
                            let dst8 = [
                                skia_unorm8_to_byte(linear_to_srgb(self.pixels[i] as f32 / 255.0)),
                                skia_unorm8_to_byte(linear_to_srgb(
                                    self.pixels[i + 1] as f32 / 255.0,
                                )),
                                skia_unorm8_to_byte(linear_to_srgb(
                                    self.pixels[i + 2] as f32 / 255.0,
                                )),
                                skia_unorm8_to_byte(linear_to_srgb(
                                    self.pixels[i + 3] as f32 / 255.0,
                                )),
                            ];
                            // alpha 的 min/max 只影响最终 alpha；不透明文字表面
                            // 固定功能 SrcOver 用 src.a=1 原样写 RGB，这里等价地
                            // 让 blend 以 coverage=1 写入（见下方）。
                            let src_a256 = src_a8 + (src_a8 >> 7);
                            let _mask_a = if src_a256 - 1 < dst8[3] {
                                *scales.iter().min().unwrap_or(&0)
                            } else {
                                *scales.iter().max().unwrap_or(&0)
                            };
                            let final_rgb = [
                                skia_blend_32(src8[0], dst8[0], scales[0]),
                                skia_blend_32(src8[1], dst8[1], scales[1]),
                                skia_blend_32(src8[2], dst8[2], scales[2]),
                            ];
                            // 写回线性字节，`blend(..., coverage=1)` 会原样落盘。
                            color = [
                                srgb_to_linear(final_rgb[0] as f32 / 255.0),
                                srgb_to_linear(final_rgb[1] as f32 / 255.0),
                                srgb_to_linear(final_rgb[2] as f32 / 255.0),
                                1.0,
                            ];
                            1.0
                        }
                    }
                    // 图像：**只画形状，不采样纹理。**
                    //
                    // ⚠️ 这里过去恒返回 `0.0`，于是**整条图像链在无 GPU 环境零验证** ——
                    // 那是本仓审计里一直没修的一条。现在按「形状 + tint」近似绘制：
                    // 半径为 0 时整块不透明，半径 > 0 时套 SDF 遮罩（与 HLSL 的 IMAGE
                    // 分支**同一套坐标、同一段公式**，所以两边的形状逐位可比）。
                    //
                    // 纹理采样仍然是零 —— CPU 侧没有纹理表（见文件头），而补齐它要引入
                    // 一条与「形状对不对」正交的依赖。先把形状验上。
                    k if (k - kind::IMAGE).abs() < 0.01 => {
                        // ⚠️ 半径为 0 时**不加**遮罩，必须与 GPU 的 `corner.x > 0`
                        // 分支一致：SDF 的 `d == 0` 恰好落在矩形边界，
                        // `1 - smoothstep(-px, px, 0) == 0.5` —— 无条件施加会把
                        // 最外一圈像素压到 50%，两边就会分叉。
                        if a.corner[0] > 0.0 {
                            sdf_coverage(local, half_size, a.corner, a.shape)
                        } else {
                            1.0
                        }
                    }
                    _ => sdf_coverage(local, half_size, a.corner, a.shape),
                };
                // 与 shader 一致：Skia 式覆盖率对比度预扭曲。
                // ⚠ 系数不是写死的 0.5：GPU（10_shade.wgsl.part:14-17）把它乘上
                // `srgb_to_linear(1 - src)`，src 是上面反解出的**前景色**亮度。
                // 只有黑字（src=0）时两者才重合；白字（src=1）GPU 根本不加对比。
                // mode 6/7 已在各自分支里做完校正，末尾不能再跑一次（与 GPU 的
                // `skip_text_correction` 一致）。
                if !skip_text_correction {
                    coverage = apply_text_contrast(coverage, src_lum);
                }
                self.blend(px, py, color, coverage);
            }
        }
    }
}

/// 字形图集（CPU 位图）。
pub struct AtlasBitmap {
    /// RGBA8，`size × size`。
    pub pixels: Vec<u8>,
    pub size: u32,
}

impl AtlasBitmap {
    /// 按 uv 取 **alpha** 分量当覆盖率（旧式覆盖率图集的路径）。
    ///
    /// 用最近邻而不是双线性：覆盖率位图是二值化的 alpha 位图，双线性会把它糊掉
    /// （小字号下表现为笔画粘连）。SDF 路径用 [`Self::sample_sdf`]。
    pub fn sample_alpha(&self, uv: [f32; 2]) -> f32 {
        if uv[0] < 0.0 || uv[1] < 0.0 || uv[0] >= 1.0 || uv[1] >= 1.0 {
            return 0.0;
        }
        let s = self.size as usize;
        let x = (uv[0] * s as f32) as usize;
        let y = (uv[1] * s as f32) as usize;
        if x >= s || y >= s {
            return 0.0;
        }
        self.pixels[(y * s + x) * 4 + 3] as f32 / 255.0
    }

    /// 按 uv 取 SDF 值（red 通道，0..1）。与 GPU 字形分支读同一个通道。
    pub fn sample_sdf(&self, uv: [f32; 2]) -> f32 {
        if uv[0] < 0.0 || uv[1] < 0.0 || uv[0] >= 1.0 || uv[1] >= 1.0 {
            return 0.0;
        }
        let s = self.size as usize;
        let x = (uv[0] * s as f32) as usize;
        let y = (uv[1] * s as f32) as usize;
        if x >= s || y >= s {
            return 0.0;
        }
        self.pixels[(y * s + x) * 4] as f32 / 255.0
    }

    /// 按 uv 取 MSDF 的三个通道（0..1）。与 GPU 分支读的同三个通道。
    pub fn sample_msdf(&self, uv: [f32; 2]) -> [f32; 3] {
        if uv[0] < 0.0 || uv[1] < 0.0 || uv[0] >= 1.0 || uv[1] >= 1.0 {
            return [0.0; 3];
        }
        let s = self.size as usize;
        let x = (uv[0] * s as f32) as usize;
        let y = (uv[1] * s as f32) as usize;
        if x >= s || y >= s {
            return [0.0; 3];
        }
        let i = (y * s + x) * 4;
        [
            self.pixels[i] as f32 / 255.0,
            self.pixels[i + 1] as f32 / 255.0,
            self.pixels[i + 2] as f32 / 255.0,
        ]
    }

    /// 按 uv 取 RGBA（CBDT / COLR 精确合成位图）。
    pub fn sample_rgba(&self, uv: [f32; 2]) -> [f32; 4] {
        if uv[0] < 0.0 || uv[1] < 0.0 || uv[0] >= 1.0 || uv[1] >= 1.0 {
            return [0.0; 4];
        }
        let s = self.size as usize;
        let x = (uv[0] * s as f32) as usize;
        let y = (uv[1] * s as f32) as usize;
        if x >= s || y >= s {
            return [0.0; 4];
        }
        let i = (y * s + x) * 4;
        [
            self.pixels[i] as f32 / 255.0,
            self.pixels[i + 1] as f32 / 255.0,
            self.pixels[i + 2] as f32 / 255.0,
            self.pixels[i + 3] as f32 / 255.0,
        ]
    }

    /// 非透明像素数。
    pub fn inked(&self) -> usize {
        self.pixels.chunks_exact(4).filter(|p| p[3] > 0).count()
    }
}

/// `zephyra.hlsl` 里 `PSMain` 的矩形分支：shape-aware 圆角 SDF + 抗锯齿 + 描边。
///
/// **与 HLSL/WGSL 的 SDF 保持同一套公式**（`shape_k` = CSS `superellipse(K)` 的 `K`）。
/// 改一处必须同步另两处，否则 `--dump-cpu` 与 GPU 画面在圆角处对不上。
fn sdf_coverage(local: [f32; 2], half_size: [f32; 2], corner: [f32; 2], shape_k: f32) -> f32 {
    let d = sd_corner_shape(local, half_size, corner[0], shape_k);

    // 过渡带半宽。与 `quad::AA_BAND` 是同一个量 —— 写成两处独立的 `0.75`
    // 的话，改了一处会让本参考实现与 GPU 上的实际过渡带宽度分叉，
    // 而症状是「圆角处的过渡带两边不等宽」，极难归因。
    let aa: f32 = crate::render::quad::AA_BAND;
    let alpha = 1.0 - smoothstep(-aa, aa, d);
    if alpha <= 0.0039 {
        return 0.0;
    }
    if corner[1] > 0.0 {
        // 描边：只画「离边界不超过 `corner[1]`」的环带，即 `d ∈ [-width, 0]`。
        let inner = -corner[1];
        let sa = smoothstep(inner - aa, inner + aa, d);
        let outer_fade = 1.0 - smoothstep(-aa, aa, d);
        let out = sa * outer_fade;
        return if out <= 0.0039 { 0.0 } else { out };
    }
    alpha
}

/// 角形状 SDF（CSS `corner-shape` / `superellipse(K)`）。
///
/// `K = 1.0` → `round`（圆弧，标准圆角矩形 SDF）；`K = 2.0` → `squircle`。
/// 公式：在圆角区域使用 L^n 范数（`n = 2K`，`K>0`），
/// `d = r * ((max(qx,0)/r)^n + (max(qy,0)/r)^n)^(1/n) + min(max(qx,qy),0) - r`，
/// 与标准 `sd_round_rect` 在 `n=2` 时完全一致。
fn sd_corner_shape(local: [f32; 2], half_size: [f32; 2], radius: f32, shape_k: f32) -> f32 {
    let p = [local[0] - half_size[0], local[1] - half_size[1]];
    let r = radius.min(half_size[0]).min(half_size[1]);
    if r <= 0.0 {
        // 直角矩形（含 `square`/无圆角）
        let q = [p[0].abs() - half_size[0], p[1].abs() - half_size[1]];
        return (q[0].max(0.0).powi(2) + q[1].max(0.0).powi(2)).sqrt() + q[0].max(q[1]).min(0.0);
    }
    let k = if shape_k.is_finite() {
        shape_k
    } else if shape_k.is_sign_positive() {
        1e9
    } else {
        -1e9
    };
    // `square` (+∞) → 直角
    if k > 1e6 {
        let q = [p[0].abs() - half_size[0], p[1].abs() - half_size[1]];
        return (q[0].max(0.0).powi(2) + q[1].max(0.0).powi(2)).sqrt() + q[0].max(q[1]).min(0.0);
    }
    let q = [p[0].abs() - half_size[0] + r, p[1].abs() - half_size[1] + r];
    let qx = q[0].max(0.0);
    let qy = q[1].max(0.0);
    let inside = q[0].max(q[1]).min(0.0);

    // `round` 快速路径（与历史公式逐位一致）
    if (k - 1.0).abs() < 1e-6 {
        return (qx * qx + qy * qy).sqrt() + inside - r;
    }

    // `bevel` (K=0) → L1 斜切
    if k.abs() < 1e-6 {
        return (qx + qy) + inside - r;
    }

    if k > 0.0 {
        // 凸超椭圆（squircle K=2 → n=4 等）：L^n
        let n = 2.0 * k;
        let ax = (qx / r).max(0.0);
        let ay = (qy / r).max(0.0);
        // pow(0, n) 在部分平台上是 edge case；显式处理避免 NaN
        let corner_d = if ax <= 0.0 && ay <= 0.0 {
            0.0
        } else {
            r * (ax.powf(n) + ay.powf(n)).powf(1.0 / n)
        };
        return corner_d + inside - r;
    }

    // K < 0：`scoop`/凹形（CSS concave superellipse）与 `notch` 的近似。
    // 使用翻转的凸超椭圆裁剪：在角区用 (r - L^n 距离) 形成内凹。
    // notch (-∞) 近似为方形切口。
    if k < -1e6 {
        // notch 近似：角区完全切掉（内凹直角）
        let d_outer = (qx * qx + qy * qy).sqrt() + inside - r;
        // notch 语义：把圆角区域“反向”——用 max 形成内凹边界
        let notch = -q[0].min(q[1]); // 正值表示深入角区
        if qx > 0.0 && qy > 0.0 {
            return notch.max(d_outer);
        }
        return d_outer;
    }
    // scoop (-1) 及一般凹形：用 n = 2*|k| 的凸曲线做内凹偏移
    let n = 2.0 * (-k);
    let ax = (qx / r).max(0.0);
    let ay = (qy / r).max(0.0);
    let convex = if ax <= 0.0 && ay <= 0.0 {
        0.0
    } else {
        (ax.powf(n) + ay.powf(n)).powf(1.0 / n)
    };
    // 凹形：d = r * (1 - convex_inverted?) — 使用 2 - convex 的翻转近似，clamp 到合理范围
    let scoop_d = r * (2.0 - convex) - r; // = r*(1-convex)
                                          // 在角区外回落到标准边
    let base = (qx * qx + qy * qy).sqrt() + inside - r;
    if qx > 0.0 && qy > 0.0 {
        // 凹形角：取更“外”的那个（max 产生内凹）
        return scoop_d.max(inside - r).max(base.min(scoop_d + r) - r * 0.0) + 0.0;
    }
    base
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 三数取中。MSDF 用 `median(r,g,b)` 还原边缘，与 HLSL/WGSL 一致。
fn median3(mut a: f32, mut b: f32, mut c: f32) -> f32 {
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    if b > c {
        std::mem::swap(&mut b, &mut c);
    }
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    b
}

fn to_bytes(c: [f32; 4]) -> [u8; 4] {
    [
        (c[0] * 255.0).round().clamp(0.0, 255.0) as u8,
        (c[1] * 255.0).round().clamp(0.0, 255.0) as u8,
        (c[2] * 255.0).round().clamp(0.0, 255.0) as u8,
        (c[3] * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// 把一批顶点画到画布上。
///
/// `atlas` 是字形图集；`None` 表示没有图集 —— 此时字形**不画**，矩形照画。
/// 这么分开是有意的：没有图集时把字画成色块是最容易误导人的失败方式。
///
/// # 绘制顺序 = `runs` 的顺序 = DisplayList 的顺序
///
/// ⚠ 曾经这里是「先 `solid` 整段、再 `images` 整段、最后 `paths` 整段」——
/// 那是**按图元类型分组**，与 DisplayList 脱节：一张照片（图像）会盖住
/// 压在它上面的实心卡片与卡片里的文字。GPU 那边曾有同一个缺陷（同一个
/// 展开层），两边一起修的 —— 参考图与实测图若顺序不同，它就不是参考了。
///
/// 现在逐 `run` 画，段落在合并流里的位置决定它属于哪一段数组：
/// 实心在流头、图像在中、多边形在尾（见 `quad::QuadBatch::flatten`）。
pub fn draw_batch(canvas: &mut CpuCanvas, batch: &quad::QuadBatch, atlas: Option<&AtlasBitmap>) {
    let solid_len = batch.solid.len();
    let images_len = batch.images.len();
    let paths_len = batch.paths.len();
    for run in &batch.runs {
        let f = run.first_vertex as usize;
        let n = run.vertex_count as usize;
        if f < solid_len {
            // 矩形 + 字形（字形在 `solid` 段里，但也要采样图集）。
            let s = f;
            let e = (f + n).min(solid_len);
            for chunk in batch.solid[s..e].chunks_exact(4) {
                canvas.quad(chunk, atlas);
            }
        } else if f < solid_len + images_len {
            // 图像**也画** —— 但只画**形状**，不采样纹理（见 `kind::IMAGE` 分支）。
            //
            // ⚠️ 过去这里是空注释，于是 `batch.images` 整段从未被光栅化 ——
            // 「图像链在无 GPU 环境零验证」的老缺口就是这么来的：不是没人写测试，
            // 是这条路径根本不会被执行。
            //
            // 画形状（而不是跳过）的理由：圆角、uv 钳制、混合这些都落在图像这条链上，
            // 而它们出问题时的症状是「图像边缘发暗 / 内容错位」，在真机上极难归因。
            let s = f - solid_len;
            let e = (f + n - solid_len).min(images_len);
            for chunk in batch.images[s..e].chunks_exact(4) {
                canvas.quad(chunk, atlas);
            }
        } else {
            // 多边形（`Command::Path`，矢量图标全走这里）**也画**。
            //
            // ⚠️ 过去这里是空的，于是 `paths` 整段从未被光栅化 —— 与上面 `images`
            // 那条完全同型的洞：几何统计照常增长（`path_triangles` 有数），图里却
            // 一个图标都没有。自验图是本仓唯一的像素级判据，它少画一类图元，
            // 等于把一整类缺陷永久地藏了起来。
            let s = f - solid_len - images_len;
            let e = (f + n - solid_len - images_len).min(paths_len);
            for chunk in batch.paths[s..e].chunks_exact(3) {
                canvas.triangle(chunk);
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/render/cpu_raster_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "../../tests/unit/render/phase1_device_phase_tests.rs"]
mod phase1_device_phase_tests;

/// CPU 参考光栅与 GPU 字形着色器的公式对等门禁（只动 CPU 侧，不改 WGSL/HLSL）。
#[cfg(test)]
mod contrast_and_skia_tests {
    use super::*;

    /// 从 `10_shade.wgsl.part:14-17` 独立转写的 GPU 公式（同一输入、同一结果）。
    fn gpu_apply_text_contrast(a: f32, src: f32) -> f32 {
        let one_minus = (1.0 - src).clamp(0.0, 1.0);
        let lin = if one_minus <= 0.04045 {
            one_minus / 12.92
        } else {
            ((one_minus + 0.055) / 1.055).powf(2.4)
        };
        a + (1.0 - a) * (0.5 * lin) * a
    }

    #[test]
    fn cpu_contrast_mirrors_gpu_and_coincides_on_black() {
        for src in [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0] {
            for a in [0.0, 0.125, 0.25, 0.5, 0.875, 1.0] {
                let cpu = apply_text_contrast(a, src);
                let gpu = gpu_apply_text_contrast(a, src);
                assert!(
                    (cpu - gpu).abs() < 1e-6,
                    "a={a}, src={src}: CPU {cpu} != GPU {gpu}"
                );
            }
        }
        // 黑字：旧固定 0.5 与新公式必须逐位一致（回归基线）。
        for a in [0.1, 0.25, 0.5, 0.75, 1.0] {
            let old = a + (1.0 - a) * 0.5 * a;
            assert_eq!(apply_text_contrast(a, 0.0), old);
            assert_eq!(gpu_apply_text_contrast(a, 0.0), old);
        }
        // 白字：GPU 不加对比；旧公式会凭空加深，两条必须分开。
        assert!((apply_text_contrast(0.5, 1.0) - 0.5).abs() < 1e-6);
        assert!(apply_text_contrast(0.5, 0.0) > 0.6);
    }

    fn solid_atlas(size: u32, px: [u8; 4]) -> AtlasBitmap {
        let mut pixels = vec![0u8; (size * size) as usize * 4];
        for p in pixels.chunks_exact_mut(4) {
            p.copy_from_slice(&px);
        }
        AtlasBitmap { pixels, size }
    }

    fn glyph_quad(mode: f32, color: [f32; 4]) -> [Vertex; 4] {
        Vertex::quad(
            crate::core::Rect::new(0.0, 0.0, 8.0, 8.0),
            (8.0, 8.0),
            color,
            [0.0, 0.0],
            [0.0, 0.0],
            [1.0, 1.0],
            quad::kind::GLYPH,
            mode,
        )
    }

    #[test]
    fn skia_a8_uses_lut_coverage_not_atlas_colour() {
        // 固定图集字节：RGB(200) 当颜色、alpha(64) 当覆盖率是旧 catch-all 的行为。
        let atlas = solid_atlas(8, [128, 200, 90, 64]);
        let q = glyph_quad(quad::SKIA_A8_MODE, [1.0, 1.0, 1.0, 1.0]);
        let mut canvas = CpuCanvas::new(8, 8, [0.0, 0.0, 0.0, 1.0]);
        canvas.quad(&q, Some(&atlas));

        let got = canvas.pixels[(4 * 8 + 4) * 4];
        let naive_rgb = 200.0 / 255.0;
        let naive_cov = apply_text_contrast(64.0 / 255.0, naive_rgb);
        let naive = (naive_rgb * 255.0 * naive_cov).round() as u8;
        assert_ne!(
            got, naive,
            "mode 6 走了「atlas byte = final color」的 catch-all（实得 {got}，旧路径 {naive}）"
        );
        let expected = (skia_correcting_lut(64.0 / 255.0, [1.0, 1.0, 1.0]) * 255.0).round() as u8;
        assert!(
            (got as i32 - expected as i32).abs() <= 1,
            "mode 6 应等于 Skia LUT 覆盖率（白前景），实得 {got}，期望 {expected}"
        );
    }

    #[test]
    fn skia_lcd16_uses_integer_blit_not_atlas_colour() {
        // RGB 存 5/6/5 覆盖率字节（0.5），alpha 不参与 GPU 的 mode 7。
        let atlas = solid_atlas(8, [128, 128, 128, 255]);
        let q = glyph_quad(quad::SKIA_LCD16_MODE, [1.0, 1.0, 1.0, 1.0]);
        let mut canvas = CpuCanvas::new(8, 8, [0.0, 0.0, 0.0, 1.0]);
        canvas.quad(&q, Some(&atlas));

        // 画布存线性字节，解码回 sRGB 编码字节再与 Skia 整数结果比对。
        let got_encoded = (linear_to_srgb(canvas.pixels[(4 * 8 + 4) * 4] as f32 / 255.0) * 255.0)
            .round() as u8;
        let scales = skia_lcd16_scales([0.5, 0.5, 0.5], 255);
        let expected = skia_blend_32(255, 0, scales[0]);
        assert!(
            (got_encoded as i32 - expected as i32).abs() <= 1,
            "mode 7 应走 Skia 整数 blit（实得 {got_encoded}，期望 {expected}）"
        );
        assert_ne!(
            got_encoded, 128,
            "mode 7 不能把 atlas red 直接当最终色（旧 catch-all）"
        );
    }
}
