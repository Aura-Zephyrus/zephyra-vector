//! `DisplayList` → 顶点流：与 GPU 后端无关的那一半。
//!
//! # 为什么单独拆出来
//!
//! 这层做的事是"把绘制命令翻译成四边形顶点"：算裁剪交、把圆角/描边拆成独立的图元、
//! 按纹理把图像命令分批。它**不碰任何 GPU 对象**，所以：
//!
//! - 可以在没有窗口、没有 GPU 的机器上单测（`examples` 里的
//!   `demo_interaction` 就是靠这条链路做端到端断言的）；
//! - 换后端（D3D11 → Vulkan → 软件光栅）时**一字不用改**，因为它只输出
//!   [`Vertex`] 流，后端只负责把流喂进 GPU。
//!
//! 换句话说：这个模块是"画什么"与"怎么画"之间那道缝，换渲染后端不该碰到它。
//!
//! # 批处理策略
//!
//! 全部命令合批进**单个** render pass、单个 pipeline、单个顶点缓冲：
//!
//! - 所有绘制都是「带圆角的四边形」—— 圆角与描边在片元着色器内以 SDF 求出，
//!   不做 CPU 三角化（这正是核心选 `Quad` 图元而非路径的原因）；
//! - 圆角矩形、图像、文本在 GPU 上都是同一批四边形，因此按图元类型排序即可合批，
//!   不必按颜色分批 —— 颜色进了顶点缓冲。
//!
//! 代价是 `Command::Path`（任意多边形）逃不掉 CPU 三角化 —— SDF 需要解析距离场，
//! 而任意路径没有。矢量图标走的就是这条路：`crate::geom` 把它展平成三角形后，
//! 本模块逐三角形做裁剪并写入顶点流。抗锯齿只能靠 MSAA（没有距离场可解析）。
//!
//! 它顶点数不是 4 的倍数，所以索引规则与四边形那段不同，单独成段、单独一次 draw。
//! [`RenderReport::skipped`] 只在**真正失败**时非零 —— 例如全部顶点退化。
//!
//! # 坐标
//!
//! 核心用左上角原点、DIP 为单位；NDC 是左下角原点、单位 NDC。转换在
//! [`Vertex::quad`] 里做一次：
//!
//! ```text
//! ndc_x = rect.x / width  * 2 - 1
//! ndc_y = 1 - rect.y / height * 2      ← y 翻转
//! ```
//!
//! **像素与 DIP 的区别必须在这一层处理**：顶点携带的是 DIP，渲染器用目标像素
//! 尺寸把 DIP 映射到 NDC，于是同一个 `DisplayList` 在 100% 与 200% 缩放下
//! 尺寸相同、内容清晰 —— 因为栅格化发生在物理像素上。

use crate::core::{Color, Point, Rect, Size, UvRect};
use crate::paint::{Command, DisplayList, GlyphMask};
use std::rc::Rc;
use std::sync::OnceLock;

/// `ZEPHYRA_SKIA_TEXT=1` 时 Skia 字形遮罩使用的片元模式码。
///
/// 模式 0..5 已被覆盖率/SDF/MSDF/LCD(3/4)/彩色位图占用，所以新的
/// SKIA_A8 / SKIA_LCD16 取 6 / 7（与 HLSL/WGSL 字形分支的 `mode < 6.5`、
/// `mode >= 6.5` 对应）。HLSL/WGSL 在这两条分支里只做一次 Skia
/// correcting LUT，不再把 mode 0 的 contrast/gamma 施加到已经过 scaler
/// 的最终覆盖率上。
pub const SKIA_A8_MODE: f32 = 6.0;
pub const SKIA_LCD16_MODE: f32 = 7.0;

static SKIA_TEXT_MODE: OnceLock<bool> = OnceLock::new();

/// 诊断用覆盖：把 Skia 路径的 `Coverage` 字形强制送到模式 7。
/// 默认关闭；打开时**要求**图集里是 5/6/5 LCD16 覆盖率字节，拿 A8 图集喂它
/// 会得到整块实心字形（RGB 恒为白）——这正是用它做 A/B 时验证"CPU 遮罩
/// 必须同步改"的判据，不是生产开关。
static FORCE_SKIA_LCD16: OnceLock<bool> = OnceLock::new();

fn force_skia_lcd16() -> bool {
    *FORCE_SKIA_LCD16.get_or_init(|| {
        matches!(
            std::env::var("ZEPHYRA_SKIA_MODE7").ok().as_deref(),
            Some("1" | "true" | "TRUE" | "True" | "on" | "ON" | "On")
        )
    })
}

/// 顶点 `shape` 通道里的字形模式码。
///
/// - `GlyphMask::SkiaLcd16` 选择器 → 模式 7（逐通道 LCD16，图集 RGB 必须是
///   5/6/5 子像素覆盖率）；
/// - Skia 路径的 `GlyphMask::Coverage` 图集是 CPU scaler 的最终 A8 覆盖率
///   （相位 + 栅格化已完成），改走模式 6；诊断开关 `ZEPHYRA_SKIA_MODE7=1`
///   时改走模式 7；
/// - 其余模式与开关关闭时逐字节保持原样。
fn glyph_shape_mode(mask: GlyphMask) -> f32 {
    if mask.is_skia_lcd16() {
        return SKIA_LCD16_MODE;
    }
    if mask == GlyphMask::Coverage && *SKIA_TEXT_MODE.get_or_init(crate::text::skia_text_enabled) {
        return if force_skia_lcd16() {
            SKIA_LCD16_MODE
        } else {
            SKIA_A8_MODE
        };
    }
    mask.mode_code()
}

/// 每顶点 56 字节：位置(2) + 局部(2) + uv(2) + 颜色(4) + 圆角描边(2) + 半宽半高(2) + 类型(1) + 角形状(1) 个 f32。
///
/// 圆角与描边必须走顶点而不是常量缓冲：同一批里每个四边形的圆角半径和描边宽度
/// 都不同。走常量就得每换一个矩形重设一次并重录命令，破坏合批。
///
/// 56 是算出来的（14 个 f32），不是凑的 —— 但仍要显式断言，因为 `Vertex` 是
/// `Pod`，布局一旦与着色器输入描述符对不上，症状是**画面整体错位**而不是报错。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    /// NDC 位置。
    pub position: [f32; 2],
    /// 图元内局部坐标（DIP 空间的像素坐标，供 SDF 用）。
    pub local: [f32; 2],
    /// 纹理 uv（`kind >= 1` 时有效）。
    pub uv: [f32; 2],
    /// 线性 RGBA。
    pub color: [f32; 4],
    /// x = 圆角半径（DIP），y = 描边宽度（DIP）/pass 复用字段。
    pub corner: [f32; 2],
    /// 四边形的**半宽半高**（与 `local` 同单位）。
    ///
    /// # 它必须是「扩后四边形」的一半，而不是「矩形」的一半
    ///
    /// 片元里算的是 `p = local - half_size`，而 `local` 的原点在**扩后**四边形的
    /// 左上角（见 [`Vertex::quad`]）。要让矩形真实边界落在 `d == 0` 上，
    /// `half_size` 必须与扩后几何对齐——否则 `d == 0` 会偏移，描边环带也会长错位置。
    ///
    /// # 为什么必须有这个通道 —— 之前没有它，SDF 是坏的
    ///
    /// 着色器原先这样算：
    ///
    /// ```hlsl
    /// float2 half_size = i.local * 0.5;
    /// float2 center    = i.local - half_size;
    /// float d = sd_round_rect(center, half_size, i.corner.x);
    /// ```
    ///
    /// `half_size` 是从**逐片元**的 `local` 推的，所以它逐片元变化。而 `local` 恰好
    /// 满足 `center == half_size`，于是 `sd_round_rect` 里
    /// `q = abs(center) - half_size + r = r` —— **`d` 与位置无关**，退化成常数：
    ///
    /// | 四边形 | `d` | 结果 |
    /// |---|---|---|
    /// | 方角（r=0），任意位置 | 0 | alpha = 0.5，**整块均匀半透明，没有形状** |
    /// | 圆角 12px，任意位置 | 4.97 | alpha = 0，**完全不可见** |
    ///
    /// demo 的卡片与按钮都用 `CORNER_RADIUS = 12`，所以它们在 GPU 上整块消失。
    ///
    /// `half_size` 是**整个四边形的常量**属性。加一个顶点通道传它，四个顶点填**同一个
    /// 值** —— 线性插值两端相等，中间就恒等于它。这不是取巧，而是「常量属性的常量
    /// 插值」本来就是这么定义的。
    pub half_size: [f32; 2],
    /// 图元类型：0 = SDF 圆角矩形，1 = 字形图集采样，2 = 图像采样。
    ///
    /// 三类共用一个 pipeline 与顶点布局，靠这个逐顶点的标量在片元里分支。
    /// 分支是"每片元一次"而不是"每 draw call 一次" —— 后者才该用多 pipeline。
    /// 这里的代价可以忽略：图元都是小四边形，且同一批内 `kind` 通常相同，
    /// 分支预测器几乎总命中。
    pub kind: f32,
    /// 角形状参数（CSS `corner-shape` / `superellipse(K)` 的 `K`）。
    ///
    /// `1.0` = `round`（圆弧，默认），`2.0` = `squircle`。`nointerpolation`
    /// 语义由着色器保证；四顶点填同值。对不使用圆角 SDF 的图元填 `1.0`。
    pub shape: f32,
}

/// 抗锯齿过渡带的半宽（DIP），与 `zephyra.hlsl` 的 `float px = 0.75` 必须相等。
///
/// # 为什么四边形要按它向外扩
///
/// SDF 的过渡带跨 `d ∈ [-px, +px]`。而填充与描边的**真实边界都在 `d == 0`**，
/// 若四边形恰好等于矩形，则片元只能落在矩形**内**，即恒有 `d ≤ 0` ——
/// `d ∈ (0, px]` 那半边过渡带被光栅化器裁掉，**所有边缘都是硬边**。
///
/// 扩出去之后四边形边界落在 `d == ±px`，`smoothstep` 的两端才都在可见范围内。
/// Skia 的 `SkRRect` 靠 analytic AA 的 bounds outset 达成同一件事。
///
/// ⚠ 改这里必须同步改 `zephyra.hlsl` 的 `px`，否则过渡带宽度与几何余量脱节。
pub const AA_BAND: f32 = 0.75;

/// 图元类型 `kind` 的取值。
///
/// # 与着色器阈值的配对关系
///
/// `shaders/zephyra.hlsl` 的 `PSMain` 用两个阈值把图元分成三类：
///
/// ```hlsl
/// if (i.kind > 0.5 && i.kind < 1.5) { /* 字形 */ }
/// if (i.kind > 1.5)                 { /* 图像 */ }
/// /* 否则                            圆角矩形 */
/// ```
///
/// 所以三个值必须**有序且相邻间距 < 1**。若 `GLYPH` 取了 2.0，它就落进图像分支
/// —— 症状是**所有文字变成图像采样**（取到图集里别的字形），表现为文字乱码，
/// 而不是"某一个字符不对"。
///
/// 集中成常量而不是散落字面量：改阈值时只有一处要看。两侧的配对由
/// `shader::tests::the_kind_values_land_in_disjoint_shader_branches` 钉住。
pub mod kind {
    /// SDF 圆角矩形（纯色 / 描边）。
    pub const RECT: f32 = 0.0;
    /// 字形图集采样。
    pub const GLYPH: f32 = 1.0;
    /// 图像采样（每批绑定一种纹理）。
    pub const IMAGE: f32 = 2.0;
    /// 已 CPU 三角化的任意多边形（纯色，不采样纹理）。
    ///
    /// # 为什么不复用 `IMAGE` 再加一个"无纹理"标志
    ///
    /// 图像分支会 `g_tex.Sample(...)`，而一次 draw call 只能绑一张 SRV。
    /// 让多边形走图像分支，就得为它单独开一批并绑一张占位纹理 —— 为了一个
    /// "直接返回颜色"的分支付出一整次 draw call 与一次 SRV 绑定。
    ///
    /// 它也**不能**复用 `RECT`：那个分支算的是 `sd_round_rect`，而多边形的
    /// 三角形没有矩形这个概念，`half_size` 会被插值成无意义的值，算出来的
    /// alpha 是随位置漂移的噪声 —— 症状是"多边形半透明且边缘发花"。
    ///
    /// 所以它是独立的 `kind`。代价是着色器多一个分支（`> 2.5`），成本为零：
    /// 同一批内 `kind` 恒定，编译器可以把它提升成 uniform 分支。
    pub const PATH: f32 = 3.0;
    /// 离屏 pass 的**铺满四边形**（模糊 / 合成用），见 [`crate::offscreen`]。
    ///
    /// # 为什么不复用前四个
    ///
    /// 前四个值喂给 `PSMain` 的分支，而模糊 pass 喂给 `PSBlurH` / `PSBlurV` /
    /// `PSComposite` —— 那是**三个不同的像素着色器**，各自只有一种图元，根本没有
    /// 分支可言。`kind` 在这里只起一个作用：让调用方一眼看出这批顶点不是正常
    /// 图元，以及在调试打印里区分开。
    ///
    /// 值取 4.0 是因为它必须**大于** `kind_thresholds::PATH_MIN`，否则一旦有人
    /// 让模糊四边形也走 `PSMain`，它会落进多边形分支"直接返回顶点色"——
    /// 症状是模糊结果变成一块纯色，且没有任何错误。
    pub const BLUR: f32 = 4.0;
    /// **SVG 式像素偏移玻璃**（便宜版液态玻璃）。
    ///
    /// # 它为什么是 5.0
    ///
    /// 它要算 SDF（圆角矩形）⇒ 必须**大于** `kind_thresholds::PATH_MIN`，
    /// 否则会落进图像分支去采样纹理（症状是「玻璃变成绑着的那张纹理的内容」）。
    /// 而它又必须**小于**离屏 pass 的铺满四边形…… 那��个是 4.0，所以玻璃取 5.0。
    ///
    /// 着色器里这一支排在**最前面**（`kind > 4.5`），于是它抢在多边形分支之前。
    ///
    /// # 它带什么参数
    ///
    /// `uv`（圆角矩形本来空着的通道）：`uv.x` = 位移幅度（像素）、
    /// `uv.y` = 作用带宽度（像素）。两个都是**逐顶点常量**。
    ///
    /// # 它省掉了什么
    ///
    /// **不采样背景** ⇒ 不需要目标副本 ⇒ 不开离屏 pass ⇒
    /// 一个带滤镜的元素**不再**要付一次全屏拷贝（D3D12 没有「按区解析」，
    /// MSAA 开着时那就是一次整幅解析）。
    pub const GLASS: f32 = 5.0;
}

/// `zephyra.hlsl` 里 `PSMain` 用来把图元分成三类的那三个阈值。
///
/// # 为什么放在共享层而不是各后端的 `shader.rs`
///
/// 这三个数是 [`kind`] 与 **HLSL 源码**之间的契约。`zephyra.hlsl` 在 D3D11 与
/// D3D12 两边是**逐字节相同**的一份文件，所以契约也只有一份 —— 把它复制进两个
/// `shader.rs` 就等于造出两处可以各自漂移的地方。
///
/// # 配对关系
///
/// ```hlsl
/// if (i.kind > 0.5 && i.kind < 1.5) { /* 字形 */ }
/// if (i.kind > 1.5)                 { /* 图像 */ }
/// /* 否则                            圆角矩形 */
/// ```
///
/// 三个 `kind` 值（0.0 / 1.0 / 2.0）必须**有序且相邻间距 < 1**。若 `GLYPH` 取了
/// 2.0，它就落进图像分支 —— 症状是**所有文字变成图像采样**（取到图集里别的字形），
/// 表现为整块错位或乱码，而不是"某一个字符不对"。
pub mod kind_thresholds {
    /// 字形分支的下界（`kind > 0.5`）。
    pub const GLYPH_MIN: f32 = 0.5;
    /// 字形分支的上界（`kind < 1.5`）。
    pub const GLYPH_MAX: f32 = 1.5;
    /// 图像分支的下界（`kind > 1.5`）。
    pub const IMAGE_MIN: f32 = 1.5;
    /// 多边形分支的下界（`kind > 2.5`）。
    ///
    /// ⚠ 这个阈值必须**大于** `Self::IMAGE_MIN`，否则多边形会落进图像分支去
    /// 采样纹理 —— 症状是多边形变成"绑在当前批次那张纹理上的采样结果"，
    /// 换个批次颜色就变，看起来像随机噪声而不是形状错误。
    pub const PATH_MIN: f32 = 2.5;
}

/// 一个四边形的索引（两个三角形）。
///
/// 全局共享这一份**模板**，但它不是可以直接交给 GPU 的索引缓冲 —— 每个四边形
/// 要先加上自己的顶点基址，见 [`expand_indices`]。
pub const INDICES: [u16; 6] = [0, 1, 2, 0, 2, 3];

/// 索引缓冲用 `u16`，而一个四边形占 4 个顶点 ⇒ 顶点基址 `q * 4` 必须 ≤ `u16::MAX`。
///
/// 上限取 `u16::MAX / 4 = 16383`：最后一个四边形的基址是 65532，
/// 索引的最大值是 `65532 + 3 = 65535`，恰好不回绕。第 16384 个四边形基址
/// 会是 65536 ⇒ 静默变成 0，画面表现为「随机乱码几何」，没有任何 API 报错。
pub const MAX_QUADS: usize = (u16::MAX as usize) / 4;

/// 单个路径段能容纳的最大三角形数（顶点基址从 `quads * 4` 起）。
///
/// 每个三角形写 `b, b+1, b+2`，所以要求 `b + 2 <= u16::MAX`，即
/// `quads*4 + (t-1)*3 + 2 <= 65535`。`quads = 0` 时是 21845 个三角形，
/// `quads = MAX_QUADS` 时只剩 1 个。
fn max_path_tris(quads: usize) -> usize {
    let base = quads * 4;
    ((u16::MAX as usize) - base - 2) / 3 + 1
}

/// 把超出索引表达能力的数量**截断到上限并显式诊断**，绝不静默回绕。
///
/// 现有函数签名返回 `Vec<u16>` / `u32`，调用方无权处理 `Result`，所以这里选
/// 「确定性跳过超出的图元 + 一次性诊断」：超出部分本帧不绘制，但已发出的索引
/// 全部有效。截断前后的输出在 `quads <= MAX_QUADS` 时逐字节相同。
fn cap_quads(quads: usize) -> usize {
    if quads <= MAX_QUADS {
        return quads;
    }
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        eprintln!(
            "[quad] 四边形数 {} 超过 u16 索引上限 {}；已截断（超出的图元本帧不绘制）",
            quads, MAX_QUADS
        );
    });
    MAX_QUADS
}

fn cap_path_tris(path_tris: usize, quads: usize) -> usize {
    let cap = max_path_tris(quads);
    if path_tris <= cap {
        return path_tris;
    }
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        eprintln!(
            "[quad] 路径三角形数 {} 超过顶点基址 u16 上限 {}（已有 {} 个四边形）；已截断",
            path_tris, cap, quads
        );
    });
    cap
}

/// 把 `quads` 个四边形展开成可直接提交给 GPU 的索引序列。
///
/// # 为什么必须展开
///
/// 顶点缓冲里 `quads` 个四边形**连续排列**（每个占 4 个顶点），而所有四边形
/// 共用同一个索引模板 `[0,1,2,0,2,3]` + 各自基址。D3D11 的
/// `DrawIndexedInstanced` 只有一个 `BaseVertexLocation`，所以：
///
/// - 用**实例化**画 N 个四边形 → 每个实例都读 `[0,1,2,0,2,3]` + 同一基址
///   → 画出来是 N 份**同一个**四边形；
/// - 想一次画完 N 个四边形 → 索引缓冲里必须有 N 份已加基址的索引。
///
/// # 我踩的坑
///
/// 第一版用了实例化：`DrawIndexedInstanced(6, 135, 0, 0, 0)`，参数看起来完全
/// 合理（135 个图元、6 个索引），但它只画出**第一个**四边形、重复 135 次。
/// 而画面上只有一个全屏背景色，于是\"背景画对了、内容全没了\"这个症状看起来
/// 像"后面的四边形没画"，实际上前面的也一样 —— 135 份重叠的同一个背景。
///
/// 这类错误没有任何 API 会报错：`indexcount`、`instancecount`、`BaseVertexLocation`
/// 全是合法值。唯一的判据是看像素。
///
/// 展开的成本：每个四边形 6 个 `u16`，139 个图元 = 1668 字节，一帧一次
/// `memcpy` 量级。相比顶点流（28KB）可以忽略。
pub fn expand_indices(quads: usize) -> Vec<u16> {
    // checked 语义：`q * 4` 在 q <= MAX_QUADS 时必然可用 u16 表达。
    let quads = cap_quads(quads);
    let mut out = Vec::with_capacity(quads.saturating_mul(6));
    for q in 0..quads {
        let base = (q * 4) as u16;
        debug_assert!(q.checked_mul(4).is_some_and(|b| b <= u16::MAX as usize));
        out.extend(INDICES.iter().map(|i| i + base));
    }
    out
}

/// 一帧的完整索引流：`quads` 个四边形 + `path_tris` 个多边形三角形。
///
/// # 为什么路径段要单独生成而不是混进四边形段
///
/// 四边形的索引是 `[0,1,2,0,2,3]` + 顶点基址 × 4；多边形三角形是**连续**的
/// `base, base+1, base+2`。两者规则不同，混在一个循环里会算错。
///
/// 两段在索引流里是**首尾相接**的：四边形段在前（索引 `0 .. quads*6`），
/// 路径段在后（索引 `quads*6 .. quads*6 + tris*3`），各自一次 `DrawIndexed`
/// 用 `StartIndexLocation` 定位。返回 `(索引流, 路径段的起始索引)`。
///
/// # 为什么路径段仍然是展开的
///
/// 可以用 `Draw( tris*3, 0 )` 配合"顶点缓冲按绘制偏移"省略索引 —— 但
/// `DrawIndexed` 的 `StartIndexLocation` 与 `BaseVertexLocation` 在
/// `crate::base` 那两个后端里都已接好，混用两条路径反而多一处要维护的约定。
/// 索引段的总长是 `quads*6 + tris*3` 个 `u16`，一帧几百字节，可以忽略。
pub fn expand_indices_with_paths(quads: usize, path_tris: usize) -> (Vec<u16>, u32) {
    // 容量由 `expand_indices_with_paths_into` 在**截断之后**一次性 reserve ——
    // 这里若用未截断的 `quads * 6 + path_tris * 3` 预算容量，超大输入会先在
    // usize 上溢出，抢在 u16 诊断之前 panic。
    let mut out = Vec::new();
    let start = expand_indices_with_paths_into(quads, path_tris, &mut out);
    (out, start)
}

/// [`expand_indices_with_paths`] 的复用版：写进调用方的缓冲，返回路径段起点。
///
/// 与 [`expand_indices_with_paths`] **共用同一份实现** —— 索引规则一旦有两份代码，
/// 漂移的症状是"某些图元画成乱码几何"，而那与"性能优化改坏了渲染"几乎无从区分。
///
/// 目标缓冲会被**清空后重填**（不是追加）—— 调用点想要"追加"时自己接一次即可，
/// 这里不留歧义。
pub fn expand_indices_with_paths_into(quads: usize, path_tris: usize, out: &mut Vec<u16>) -> u32 {
    // 两个 cast 曾经都没有 guard：`q * 4` / `quads * 4` 一旦超过 u16 就回绕到
    // 别的图元，`b + 1` / `b + 2` 同理。先截断数量，再做 checked 断言。
    let quads = cap_quads(quads);
    let path_tris = cap_path_tris(path_tris, quads);
    out.clear();
    // 一次性 `reserve` 到位，免得循环里反复判断容量（那条分支在稳态下永远不成立，
    // 但每次迭代都要判）。上限内 `quads*6 + path_tris*3` 不会溢出 usize。
    out.reserve(
        quads
            .saturating_mul(6)
            .saturating_add(path_tris.saturating_mul(3)),
    );
    for q in 0..quads {
        let base = (q * 4) as u16;
        debug_assert!(q.checked_mul(4).is_some_and(|b| b <= u16::MAX as usize));
        out.extend(INDICES.iter().map(|i| i + base));
    }
    let path_start = out.len() as u32;
    // 路径段的顶点基址是 `quads * 4` —— 顶点流里 `solid` + `images` 在前。
    let base = (quads * 4) as u16;
    for t in 0..path_tris {
        let offset = (t * 3) as u16;
        debug_assert!((base as usize)
            .checked_add(offset as usize)
            .is_some_and(|b| b + 2 <= u16::MAX as usize));
        let b = base + offset;
        out.push(b);
        out.push(b + 1);
        out.push(b + 2);
    }
    path_start
}

/// 索引展开的溢出门禁。
#[cfg(test)]
mod index_cap_tests {
    use super::*;

    #[test]
    fn below_cap_is_byte_identical() {
        let v = expand_indices(3);
        assert_eq!(v, [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7, 8, 9, 10, 8, 10, 11]);
        let (v, start) = expand_indices_with_paths(2, 2);
        assert_eq!(start, 12);
        assert_eq!(
            v,
            [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7, 8, 9, 10, 11, 12, 13]
        );
    }

    #[test]
    fn quad_count_over_cap_is_truncated_not_wrapped() {
        let v = expand_indices(MAX_QUADS + 10_000);
        assert_eq!(v.len(), MAX_QUADS * 6, "超出上限的图元必须被跳过");
        for (q, chunk) in v.chunks_exact(6).enumerate() {
            let base = (q * 4) as u16;
            assert_eq!(chunk, [base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        // 最后一个四边形是 q = MAX_QUADS-1 = 16382，基址 65528、最大索引 65531；
        // 再多加一个四边形基址才会撞 u16 上界（回绕到 0）。
        assert_eq!(v[v.len() - 1], (MAX_QUADS as u16 - 1) * 4 + 3);
    }

    #[test]
    fn path_triangles_never_overflow_the_vertex_base() {
        // 满额四边形 + 海量三角形：只能再放 1 个三角形。
        let (v, start) = expand_indices_with_paths(MAX_QUADS, usize::MAX / 3);
        assert_eq!(start as usize, MAX_QUADS * 6);
        assert_eq!(&v[start as usize..], &[65532, 65533, 65534]);

        // 零四边形：最长路径段，最后一个索引必须仍是 65534 而不是回绕值。
        let (v, start) = expand_indices_with_paths(0, usize::MAX / 3);
        assert_eq!(start, 0);
        assert_eq!(v.len(), 21845 * 3);
        assert_eq!(&v[v.len() - 3..], &[65532, 65533, 65534]);
        // `max_path_tris` 的末基址是 65532，故实际最大索引是 65534 = u16::MAX - 1。
        // 这个界比类型上界 `u16::MAX` 更紧：一旦顶点基址/偏移算错写出 65535 或回绕值，
        // 这里就会失败——原断言对 u16 元素恒真，抓不到任何溢出。
        const LAST_VALID_INDEX: u16 = u16::MAX - 1;
        assert!(
            v.iter().all(|i| *i <= LAST_VALID_INDEX),
            "路径索引不得越过 65534（u16 回绕前最后一个可用顶点）"
        );
    }
}

impl Vertex {
    /// SDF 圆角矩形的四个顶点（`round` / `superellipse(1)`）。
    ///
    /// `local` 携带的是**像素空间**的局部坐标 —— SDF 需要知道片元离边角多远，
    /// 而这只有在知道目标物理尺寸时才算得出来。
    pub fn from_rect(rect: Rect, px: (f32, f32), color: [f32; 4], corner: [f32; 2]) -> [Vertex; 4] {
        Self::from_rect_shaped(rect, px, color, corner, 1.0)
    }

    /// SDF 圆角矩形的四个顶点，带 CSS `corner-shape` / `superellipse(K)` 的 `shape_k`。
    /// `shape_k = 1.0` 为 `round`，`2.0` 为 `squircle`。
    pub fn from_rect_shaped(
        rect: Rect,
        px: (f32, f32),
        color: [f32; 4],
        corner: [f32; 2],
        shape_k: f32,
    ) -> [Vertex; 4] {
        Self::quad(
            rect,
            px,
            color,
            corner,
            [0.0; 2],
            [0.0, 1.0],
            kind::RECT,
            shape_k,
        )
    }

    /// **SVG 式像素偏移玻璃**的四个顶点。
    ///
    /// # 参数放在 `uv` 里
    ///
    /// `uv.x` = 位移幅度（像素）、`uv.y` = 作用带宽度（像素）。
    /// 四个角填**同一个** `uv` ⇒ 插值后仍恒定（常量属性的常量插值）。
    ///
    /// 圆角矩形的 `uv` 本来就空着（只有字形 / 图像用它）⇒ **不占新的顶点通道**。
    ///
    /// # 为什么位移是**向内**的
    ///
    /// 四边形的几何只按 AA 带扩（[`AA_BAND`]）⇒ 向外推的位移会被裁掉
    /// （症状是「玻璃的角被削平」）。向内推不需要扩几何。
    pub fn from_rect_glass(
        rect: Rect,
        px: (f32, f32),
        color: [f32; 4],
        corner: [f32; 2],
        shape_k: f32,
        amount: f32,
        bezel: f32,
    ) -> [Vertex; 4] {
        // uv0 == uv1 ⇒ 四个角的 uv 全同 ⇒ 插值后恒定。
        Self::quad(
            rect,
            px,
            color,
            corner,
            [amount, bezel],
            [amount, bezel],
            kind::GLASS,
            shape_k,
        )
    }

    /// 纹理采样的四个顶点（字形 / 图像）。`uv` 是纹理内的归一化坐标。
    ///
    /// 不加圆角：位图自带抗锯齿的边缘，再套一层圆角 SDF 会把 'o' / 'e' 的边角
    /// 啃掉。图像若要圆角，应当在**上传前**把纹理裁成圆角形状。
    pub fn from_uv_rect(
        rect: Rect,
        px: (f32, f32),
        color: [f32; 4],
        uv: UvRect,
        kind: f32,
    ) -> [Vertex; 4] {
        Self::quad(
            rect,
            px,
            color,
            [0.0, 0.0],
            [uv.x, uv.y],
            [uv.right(), uv.bottom()],
            kind,
            1.0,
        )
    }

    /// 字形四边形（`kind == GLYPH`），采样方式由 `mask` 决定。
    ///
    /// 顶点布局复用了两个对字形**空闲**的通道：
    ///
    /// - `shape` = [`GlyphMask::mode_code`]（0=覆盖率，1=SDF，2=MSDF，3/4=LCD，
    ///   5=彩色位图；Skia 开关下覆盖率改走 6=SKIA_A8 / 7=SKIA_LCD16）；
    ///   矩形分支仍把 `shape` 当角形状参数，两条分支互不干扰。
    /// - `corner.y` = 伪粗体阈值偏移（仅 MSDF/LCD 读）。
    ///
    /// `corner.x = w` 保持原义：`w` 是 smoothstep 的半宽。四边形本身不扩 ——
    /// `dst` 已经覆盖了图集里含留白的整块区域。
    pub fn from_glyph_rect(
        rect: Rect,
        px: (f32, f32),
        color: [f32; 4],
        uv: UvRect,
        mask: GlyphMask,
    ) -> [Vertex; 4] {
        let mode = glyph_shape_mode(mask);
        // 覆盖率路径沿用 `from_uv_rect` 的 corner.x = 0 约定：CPU 参考光栅靠它
        // 区分"采样 alpha"与"采样距离场"。
        let w = if mask.mode_code() > 0.0 {
            mask.w().max(1e-5)
        } else {
            0.0
        };
        Self::quad(
            rect,
            px,
            color,
            [w, mask.embolden()],
            [uv.x, uv.y],
            [uv.right(), uv.bottom()],
            kind::GLYPH,
            mode,
        )
    }

    /// 旋转后的字形四边形：四个角点由调用方按字形中心旋转后给出。
    ///
    /// `local`/`half_size` 对字形分支不参与 SDF 计算（片元直接采样纹理），但仍填
    /// 与未旋转时相同的语义值，方便 CPU 参考光栅与调试输出。
    pub fn from_glyph_corners(
        corners: [Point; 4],
        size: crate::core::Size,
        px: (f32, f32),
        color: [f32; 4],
        uv: UvRect,
        mask: GlyphMask,
    ) -> [Vertex; 4] {
        let (w, h) = (px.0.max(1e-6), px.1.max(1e-6));
        let nx = |x: f32| x / w * 2.0 - 1.0;
        let ny = |y: f32| 1.0 - y / h * 2.0;
        let ca = color[3];
        let color = [color[0] * ca, color[1] * ca, color[2] * ca, ca];
        let corner = [mask.w().max(1e-5), mask.embolden()];
        let half_size = [size.width * 0.5, size.height * 0.5];
        let locals = [
            [0.0, 0.0],
            [size.width, 0.0],
            [size.width, size.height],
            [0.0, size.height],
        ];
        let uvs = [
            [uv.x, uv.y],
            [uv.right(), uv.y],
            [uv.right(), uv.bottom()],
            [uv.x, uv.bottom()],
        ];
        std::array::from_fn(|i| Vertex {
            position: [nx(corners[i].x), ny(corners[i].y)],
            local: locals[i],
            uv: uvs[i],
            color,
            corner,
            half_size,
            kind: kind::GLYPH,
            shape: glyph_shape_mode(mask),
        })
    }

    /// 带圆角的图像四边形（`kind == IMAGE`）。
    ///
    /// # 与 [`Self::from_uv_rect`] 的唯一差别：半径 > 0 时外扩 + **uv 外插**
    ///
    /// 位图自带硬边，所以圆角必须由 SDF 决定，于是四边形要像 SDF 矩形那样按
    /// [`AA_BAND`] 向外扩 —— 否则 `d ∈ (0, px]` 那半边过渡带被光栅化器裁掉，
    /// 圆角会是硬边。
    ///
    /// 但**不能**沿用 [`Self::quad`] 那种「把 uv 铺在扩后四边形上」的做法：
    /// 那会让原矩形落在 quad 内缩 `pad` 处，等于**裁掉并放大**一圈图像
    /// （32px 的图裁 4.7%，肉眼可见）。
    ///
    /// 所以这里把 uv **外插**：让线性插值在**未外扩**的 `rect.x / rect.right()`
    /// 处恰好等于 `uv0 / uv1`，多出去的那 `pad` 由采样器的 `Clamp` 兜住。
    ///
    /// # 半径为 0 时**完全退化成** [`Self::from_uv_rect`]
    ///
    /// 不外扩、uv 不动、`corner.x = 0` ⇒ 片元里那个 `corner.x > 0` 的分支不进，
    /// 于是遮罩不施加。
    ///
    /// ⚠️ 这一条不是优化而是**正确性**：即使不外扩，SDF 的 `d == 0` 也恰好落在
    /// 矩形边界，`1 - smoothstep(-px, px, 0) == 0.5` —— 也就是说无条件施加遮罩
    /// 会把最外一圈像素压到 50% alpha，症状是**图像四周发暗一圈**。
    pub fn from_rounded_uv_rect(
        rect: Rect,
        px: (f32, f32),
        color: [f32; 4],
        uv: UvRect,
        radius: f32,
    ) -> [Vertex; 4] {
        Self::from_rounded_uv_rect_shaped(rect, px, color, uv, radius, 1.0)
    }

    /// 带圆角/角形状的图像四边形（`kind == IMAGE`）。
    /// `shape_k = 1.0` 为 `round`，`2.0` 为 `squircle`（CSS `superellipse(2)`）。
    pub fn from_rounded_uv_rect_shaped(
        rect: Rect,
        px: (f32, f32),
        color: [f32; 4],
        uv: UvRect,
        radius: f32,
        shape_k: f32,
    ) -> [Vertex; 4] {
        // ⚠️ 判据是 `!(radius > 0.0)` 而不是 `radius <= 0.0`，因为**负数截距
        // （partial order）**下两者对 `NaN` 的处理相反：
        //
        // | 写法 | `NaN` 走哪边 |
        // |---|---|
        // | `!(radius > 0.0)` | **走直角**（`NaN > 0` 为 false）|
        // | `radius >= 0.0` | **走圆角**（比较为 false ⇒ 不进入）|
        //
        // 而 `NaN` 半径必须退化成直角 —— 走圆角路会让 `half_size` 与 uv 外插拿到
        // `NaN`，整条几何变 `NaN`、整帧静默消失。变异测试（M5）钉住这一条：
        // 去掉这个 `!` 之后 4 条测试失败。
        #[allow(clippy::neg_cmp_op_on_partial_ord)]
        if !(radius > 0.0) {
            return Self::from_uv_rect(rect, px, color, uv, kind::IMAGE);
        }
        let pad = AA_BAND;
        // uv 外插系数：外扩 `pad` 像素对应多少 uv。
        //
        // 除数用 `rect` 的**原始**尺寸（未外扩）—— 因为我们要的是「原矩形边界处
        // uv 恰好等于 uv0/uv1」。用退化尺寸（0）做除法会得到 ±inf，所以先挡掉。
        let (sx, sy) = (
            if rect.width > 1e-6 {
                pad / rect.width
            } else {
                0.0
            },
            if rect.height > 1e-6 {
                pad / rect.height
            } else {
                0.0
            },
        );
        let (u0, u1, v0, v1) = (uv.x, uv.right(), uv.y, uv.bottom());
        // 采样器是 `Clamp`，所以外插出去的一点点会被夹回边缘，不会取到邻块。
        //
        // ⚠️ `UvRect::new` 的后两个参数是**宽高**而不是 right/bottom —— 传错的话
        // uv 区间会整体偏移，而症状是「图像内容错位一点」，极难归因到构造参数。
        let du = (u1 - u0) * sx;
        let dv = (v1 - v0) * sy;
        let uv_out = UvRect::new(u0 - du, v0 - dv, (u1 - u0) + 2.0 * du, (v1 - v0) + 2.0 * dv);
        Self::quad(
            rect,
            px,
            color,
            [radius, 0.0],
            [uv_out.x, uv_out.y],
            [uv_out.right(), uv_out.bottom()],
            kind::IMAGE,
            shape_k,
        )
    }

    /// 通用四边形展开。
    #[allow(clippy::too_many_arguments)]
    pub fn quad(
        rect: Rect,
        px: (f32, f32),
        color: [f32; 4],
        corner: [f32; 2],
        uv0: [f32; 2],
        uv1: [f32; 2],
        kind: f32,
        shape: f32,
    ) -> [Vertex; 4] {
        let (w, h) = (px.0.max(1e-6), px.1.max(1e-6));
        // **sRGB 色彩空间边界**：`color` 进到这里是**线性**的（`Color::rgba`
        // 原样存值），而渲染目标是**非 sRGB 的 UNORM** —— 混合直接发生在写进去
        // 的字节上。要复现 CSS 的行为，alpha 乘法必须在 **sRGB 编码空间**里做，
        // 所以先编码 RGB、再预乘 alpha；截图编码器那边不再做第二次 transfer。
        //
        // 顺序不能反：先预乘再编码会让 `oklch(1 0 0 / .13)` 落成一个被 gamma
        // 抬到 ~101 的字节，而 CSS 在黑底上给的是 0.13×255 ≈ 33。
        //
        // 为什么仍然预乘、而不是让混合状态去适配非预乘：混合系数表
        // （[`crate::filter::BlendMode::as_coeff`]）给的是预乘空间的系数
        // （Skia 同样如此）。顶点里若放非预乘颜色，SrcOver 就得用
        // `SRC_ALPHA/INV_SRC_ALPHA`；而一旦要支持 Multiply 这类模式，混合因子就
        // 不再有"先乘一次 alpha"的统一形式 —— 每个模式都得单独推一遍。
        //
        // 顺带把 E4.4/E4.5 的路铺好：模糊 / 投影的离屏合成**必须**在预乘空间里做，
        // 否则半透明区域模糊后边缘发暗（预乘 alpha 的经典坑）。
        //
        // `a == 1` 时预乘是恒等；编码对不透明色则恰好替代了原先截图时的那一次，
        // 所以不透明图元的最终像素字节不变。
        let ca = color[3];
        let rgb = [
            crate::core::encode_srgb_channel(color[0]),
            crate::core::encode_srgb_channel(color[1]),
            crate::core::encode_srgb_channel(color[2]),
        ];
        let color = [rgb[0] * ca, rgb[1] * ca, rgb[2] * ca, ca];
        // `sdf` 类别需要 AA 余量；字形与图像自带边缘，不扩（扩了会把 uv 拉出图块）。
        //
        // 字形位图的抗锯齿是**烘进 alpha 里**的（`ab_glyph` 栅格化时就算好了），
        // 再叠一层 SDF 过渡带会把 'o'/'e' 的边角啃掉；图像同理。所以只有 SDF 分支扩。
        //
        // ⚠️ **带圆角的图像是唯一的例外**：位图的边缘是硬的，圆角改由 SDF 决定，
        // 所以它必须扩 —— 否则过渡带的上半边（`d ∈ (0, px]`）被裁掉，圆角变硬边。
        //
        // 而「扩了会不会裁掉图像内容」在调用方 [`Self::from_rounded_uv_rect`]
        // 里已经用 **uv 外插**解决了，所以这里扩是安全的。
        //
        // 半径为 0 时**不扩**：无条件扩会让直角图像白裁一圈，且片元里那个
        // `corner.x > 0` 的分支虽然不进、外扩却已经改变了几何。
        let pad = match kind {
            k if k == kind::RECT => AA_BAND,
            // 玻璃也要算 SDF（位移后的形状）⇒ 同样需要 AA 余量。
            k if k == kind::GLASS => AA_BAND,
            k if k == kind::IMAGE && corner[0] > 0.0 => AA_BAND,
            _ => 0.0,
        };
        // 几何向外扩 `pad`，于是片元能落到 `d ∈ (0, pad]` —— 过渡带的上半边。
        let gx = rect.x - pad;
        let gy = rect.y - pad;
        let gw = rect.width + pad * 2.0;
        let gh = rect.height + pad * 2.0;
        let nx = |x: f32| x / w * 2.0 - 1.0;
        let ny = |y: f32| 1.0 - y / h * 2.0;
        let (x0, x1) = (nx(gx), nx(gx + gw));
        let (y0, y1) = (ny(gy), ny(gy + gh));
        // `local` 跟随几何：原点在**扩后**四边形的左上角，范围 `[0, gw] × [0, gh]`。
        //
        // 于是矩形真实区域在 local 里是 `[pad, pad + rect.width]`，
        // 它的中心是 `pad + rect尺寸/2` —— 而片元里算的是 `p = local - half_size`，
        // 所以 `half_size` 必须等于**真实半宽 + pad**（见下）。
        let half_size = [gw * 0.5, gh * 0.5];
        // 圆角半径是**真实**几何量（不含 pad）—— 它进的是 `sd_round_rect` 的 `r`，
        // 与四边形扩不扩无关。加 pad 会让圆角在视觉上大一号。
        let v = |position: [f32; 2], local: [f32; 2], uv: [f32; 2]| Vertex {
            position,
            local,
            uv,
            color,
            corner,
            half_size,
            kind,
            shape,
        };
        [
            v([x0, y0], [0.0, 0.0], uv0),
            v([x1, y0], [gw, 0.0], [uv1[0], uv0[1]]),
            v([x1, y1], [gw, gh], uv1),
            v([x0, y1], [0.0, gh], [uv0[0], uv1[1]]),
        ]
    }

    /// 一个已 CPU 三角化的多边形顶点（[`kind::PATH`]）。
    ///
    /// # 为什么这类图元必须单独成段
    ///
    /// 其余图元的顶点数都是 4 的倍数，索引可以按 [`INDICES`] + 顶点基址机械展开
    /// （见 [`expand_indices`]）。多边形的顶点数是**三角形数 × 3**，与 4 无关 ——
    /// 混进 `solid` 段会让整个索引展开错位（症状：多边形附近的所有图元一起
    /// 变成乱码几何）。
    ///
    /// `local` / `uv` / `half_size` 全部填零：多边形分支在片元里**一个都不读**。
    /// 填零而不是留未初始化 —— 顶点缓冲是 `Pod`，未初始化会让 MSAA 边缘采到
    /// 垃圾字节，正好落在需要精确覆盖率的路径边缘上。
    ///
    /// # 抗锯齿
    ///
    /// 不扩几何、不算距离场：三角化后的多边形没有解析距离，边缘 AA 靠 **MSAA**。
    /// 这与 `crate::geom` 的设计约定一致。
    pub fn path(position: [f32; 2], color: [f32; 4]) -> Vertex {
        // 与 [`Self::quad`] 同一个理由：先编码到 sRGB，再在 sRGB 空间里预乘 alpha。
        // 这是**另一份**实现，改 `quad` 时漏掉这里会让多边形在半透明下偏亮。
        let ca = color[3];
        let rgb = [
            crate::core::encode_srgb_channel(color[0]),
            crate::core::encode_srgb_channel(color[1]),
            crate::core::encode_srgb_channel(color[2]),
        ];
        let color = [rgb[0] * ca, rgb[1] * ca, rgb[2] * ca, ca];
        Vertex {
            position,
            local: [0.0; 2],
            uv: [0.0; 2],
            color,
            corner: [0.0; 2],
            half_size: [0.0; 2],
            kind: kind::PATH,
            shape: 1.0,
        }
    }
}

/// 一次回放的统计。用于回答「这一帧重算了什么」。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RenderReport {
    /// 实际提交的四边形数（描边环带单独计）。
    pub quads: usize,
    /// 没能画出来的命令数（几何退化、顶点全被裁掉等）。
    ///
    /// ⚠ 稳态下应为 0。要区分「没人用效果」与「效果被静默忽略」，看的是
    /// [`Self::unimplemented_filters`] 与 [`Self::unimplemented_blends`]。
    /// 这两个计数在 D3D11/D3D12 后端会被递减归零（PS 变体已全部接上），
    /// 在 Vulkan/WGSL 后端仍可能非零（14 个混合模式回退 SrcOver）。
    pub skipped: usize,
    /// 因带非恒等 `filter` 而**未执行**的命令数（进度/诊断计数）。
    ///
    /// 几何展开层只数「还没接上离屏 pass」的命令；真正的后端在自己的
    /// `RenderReport` 上把已实现的部分减掉。因此从 [`expand`] 直接拿到的
    /// 报告里它可能非零，而 D3D 后端最终报告里应为 0。
    pub unimplemented_filters: usize,
    /// 因带非默认 `blend` 而**未执行**的命令数（进度/诊断计数）。
    ///
    /// 与 [`Self::unimplemented_filters`] 同理：混合模式要由后端换混合状态或
    /// PS 变体，几何展开层看不到它。D3D 后端已全部接上，Vulkan 仍有回退。
    pub unimplemented_blends: usize,
    ///
    /// # 它数的是"**还差多少**"，不是"有几个非默认模式"
    ///
    /// 能用系数对表达的 15 个混合模式（`Clear`..`Screen`）可以直接映射成 D3D 的混合
    /// 因子，不需要片元着色器配合；再往后的 14 个才需要 PS 变体。判据是
    /// [`as_coeff`](crate::filter::BlendMode::as_coeff)，见
    /// `blend_is_unimplemented`。
    /// 本次写入的顶点字节数。
    ///
    /// ⚠ **`expand` 不填这个字段** —— 它由渲染器在顶点流算出来之后写入（见
    /// `Renderer::render`）。所以从 [`expand`] 直接拿到的 `RenderReport` 里它是 0，
    /// 那**不代表**顶点流是空的，只代表这一层还没算。
    ///
    /// 早先这里写的是「本次写入的顶点字节数」，读起来像是 `expand` 会填 —— 于是
    /// `gallery --dump-cpu` 打出「顶点字节 0」，看着像"一个字形都没进去"，
    /// 而同一次调用里 `quads = 135`。两个数字摆在一起还互相矛盾。
    ///
    /// 要判断顶点流是否真的非空，用 [`Self::quads`] 或 `QuadBatch::solid.len()`。
    pub vertex_bytes: u64,
    /// 顶点缓冲是否发生了扩容 —— 稳态下应为 `false`。
    pub reallocated: bool,
    /// 本帧真正发生的几何上传次数（顶点 + 索引）。
    ///
    /// 稳态的「只改颜色」帧应当是 0 —— 几何逐字节没变就不重传。
    pub index_uploads: usize,
    /// 几何逐字节没变、因此跳过上传。
    pub index_upload_skipped: bool,
    /// 图像命令分成的批次数（每批一次 draw call，因绑定不同纹理无法合并）。
    pub image_batches: usize,
    /// 本帧实际上传到 GPU 的那份图集位图的版本号（`GlyphAtlas::revision`）。
    ///
    /// 字形四边形的 uv 是绘制趟按当时的图集布局算出来的，而图集位图由宿主在另一处
    /// 上传；两者之间必须验明是**同一版**。把版本号记在两条路径共用的报告上，
    /// 宿主就能断言「绘制用的 uv 版本 == 上传的像素版本」：一旦不等，先算的那些
    /// 文字就会落到别人的字形槽位上（淘汰重排改写了所有幸存者的 uv，而旧 uv 仍被
    /// 缓存着）—— 症状是前一批字错乱、后一批正常，且不报任何错。
    ///
    /// 默认 0 = 该后端没有上传图集（离屏 harness 等）。`absorb` 取**后一段**的值：
    /// 分段回放里最后一段才是真正提交的那份图集状态，取 0 / 取 max 都会把真实版本
    /// 抹成 0 或误留一个已经被替换掉的旧值。
    pub atlas_revision: u64,
    /// 因纹理未注册而跳过的图像命令数。
    ///
    /// 恒大于 0 基本都是 bug：注册名与 `props::IMAGE_TEXTURE` 的值拼错。
    pub missing_textures: usize,
    /// 本次提交的多边形三角形数（来自 `Command::Path`）。
    ///
    /// 与 [`Self::quads`] 分开计，因为两者的**抗锯齿来源不同**：四边形靠SDF 的
    /// 解析过渡带（几何自带距离场），多边形没有距离场、只能靠 MSAA。混在一个
    /// 计数里就看不出"图标边缘发毛"是 MSAA 没开还是几何少切了三角形。
    pub path_triangles: usize,
    /// 因走离屏 pass（E4.4）而**执行成功**的滤镜命令数。
    ///
    /// # 为什么单独计而不看 `unimplemented_filters`
    ///
    /// `unimplemented_filters` 的定义是"有多少条命令的滤镜**没**做"（取反计数）。
    /// 它无法区分"没人用滤镜"与"滤镜做了"，所以一旦 E4.4 落地，光看它会以为
    /// 后端一直没接离屏。这个字段给出正面的计数。
    ///
    /// 判据：`unimplemented_filters == 0 && offscreen_passes == 用滤镜的命令数`。
    pub offscreen_passes: usize,
    /// 本次**真的画出**了折射趟的次数（`Filter::Refraction`，E4.5）。
    ///
    /// # 为什么 `offscreen_passes` 不够用
    ///
    /// 折射与模糊**共用**离屏 pass 的计数，所以 `offscreen_passes > 0` 只说明
    /// 「有东西走了离屏」，它无法区分那一趟是 `blur(...)` 还是
    /// `refraction(...)`。而这两者的失效方式完全不同：
    ///
    /// - 模糊没接 → 画面是「没模糊」，看不出坏；
    /// - 折射没接 → 画面是「玻璃块半透明地盖在原图上」，**更像正常的**
    ///   「弱折射」，于是「折射没生效」被当成效果调得不够强。
    ///
    /// 折射的默认外观与「没接」几乎一样，这是它最危险的地方。给它一个**正面**
    /// 计数，「管线有没有走到」这件事就不必靠看图回答。
    ///
    /// 判据：用了折射的页面 `refraction_passes > 0`；且它与
    /// `offscreen_passes` 之差恰好是模糊趟数。
    pub refraction_passes: usize,
    /// 本次**真的画出**了透镜趟的次数（`Filter::Lens`，原版 `lens()` 的逐字转译）。
    ///
    /// 与 [`Self::refraction_passes`] 对称：透镜也读 `g_dst`、也共用离屏 pass
    /// 的计数。分开记的理由同样是「没生效」与「效果很弱」在画面上几乎一样。
    pub lens_passes: usize,
    /// 本次**真的画出**了背景模糊（磨砂玻璃）趟的次数（`Filter::BackdropBlur`）。
    ///
    /// 与 [`Self::refraction_passes`] 对称：两者都是"读 `g_dst` 的合成期效果"，
    /// 共用离屏 pass 的计数，所以需要一个**正面**计数区分"磨砂到底跑没跑"。
    /// 判据：用了磨砂材质的页面 `backdrop_blur_passes > 0`。
    pub backdrop_blur_passes: usize,
    /// 因找不到注册钩子（或处于几何展开层——它画不出自绘内容）而**未执行**的
    /// 外部渲染源命令数（`Command::Custom`）。
    ///
    /// GPU 后端在钩子注册表里查到了 `kind` 时**不计**这一条（钩子执行成功，
    /// 与 `offscreen_passes` 的正面计数同理——后端自己的报告字段记成功）；
    /// 查不到、或命令落在离屏段里（v1 离屏不支持自绘）时 +1。
    ///
    /// 恒大于 0 的两种成因：宿主忘了注册对应 `kind` 的钩子（症状是"这块区域
    /// 没画"），或给自绘源挂了滤镜（v1 不支持，见 `Command::Custom` 文档）。
    pub unhandled_custom: usize,
    /// 本次**真的执行**了外部渲染源钩子的次数（与 `offscreen_passes` 同理的
    /// 正面计数：`unhandled_custom == 0` 分不出「没人用自绘源」与「全都被跳过」）。
    ///
    /// 判据：挂了自绘源的页面 `custom_passes > 0`；且它与
    /// `unhandled_custom` 之和 = DisplayList 里 `Custom` 命令总数。
    pub custom_passes: usize,
}

impl RenderReport {
    /// 把另一段（分段回放里的一次展开 / 一次离屏 pass）的统计并进来。
    ///
    /// # 为什么求和而不是覆盖
    ///
    /// 分段回放把一帧拆成若干次 `expand`，每次都带回一份 `RenderReport`。只取
    /// 最后一份的话，前面各段的 `quads` / `path_triangles` / `missing_textures`
    /// 全丢 —— 于是「这一帧画了多少四边形」会随**有没有滤镜命令**而变，而这个变化
    /// 与几何量毫无关系，症状是同一份 `DisplayList` 在加一个阴影后报出更少的
    /// 图元。
    ///
    /// `reallocated` 取**或**：任一段扩容过就该报 true。
    pub fn absorb(&mut self, other: RenderReport) {
        self.quads += other.quads;
        self.skipped += other.skipped;
        self.unimplemented_filters += other.unimplemented_filters;
        self.unimplemented_blends += other.unimplemented_blends;
        self.offscreen_passes += other.offscreen_passes;
        self.refraction_passes += other.refraction_passes;
        self.lens_passes += other.lens_passes;
        self.backdrop_blur_passes += other.backdrop_blur_passes;
        self.reallocated |= other.reallocated;
        // `vertex_bytes` 取**最大值**而不是求和：所有段共用同一个顶点缓冲，而它
        // 记的是"这次写了多少字节"，不是"这一帧总共写了几次"。
        //
        // 求和会得到一个比实际缓冲还大的数 —— 而它的唯一用途是与
        // `vertex_capacity` 比大小，于是会出现"报告说写了 3 倍于缓冲容量的字节，
        // 却从没触发过扩容"这种自相矛盾的状态。
        self.vertex_bytes = self.vertex_bytes.max(other.vertex_bytes);
        self.image_batches += other.image_batches;
        self.missing_textures += other.missing_textures;
        self.atlas_revision = other.atlas_revision;
        self.path_triangles += other.path_triangles;
        self.unhandled_custom += other.unhandled_custom;
        self.custom_passes += other.custom_passes;
    }
}

/// 一帧展开出来的全部几何。
///
/// 分四段而**不是**四个 draw call 参数组：矩形与字形可合批成一次 draw，图像必须
/// 按纹理切批，而"按纹理切批"这件事只有拿到顶点之后才算得出来。多边形因为顶点数
/// 不是 4 的倍数只能单独成段（见 [`Vertex::path`]）。
/// 一段连续顶点，共享同一张纹理与同一种混合模式。
///
/// # 为什么需要它
///
/// [`QuadBatch`] 的三段只说明**顶点在流里的位置**，没说「哪一段来自哪些命令」。而
/// 两样东西必须按段切换，base 拿到合并后的流就无从下手：
///
/// 1. **纹理** —— 一次 draw 只能绑一张。
/// 2. **混合模式** —— 混合方程是**渲染管线状态**。29 个混合模式里绝大多数
///    （Multiply / Screen / Overlay…）必须按段换混合状态或 PS 变体。
///
/// [`QuadBatch::batches`] 只覆盖了第 1 条：它按**纹理**切，但两段相邻的图像若混合
/// 模式不同，仍会被合进同一批 —— base 于是给两段套同一个混合方程。
///
/// # 不变量：runs 恰好划分整条顶点流
///
/// 把所有 run 按 `first_vertex` **排序后**拼接**不留缝、不重叠、不少不漏**，
/// 且拼起来与 [`QuadBatch::flatten`] 的输出逐顶点相同。拼接相等是本类型的
/// 全部意义 —— 漏掉一段的症状是「某个图元不出现」，两段重叠的症状是「某个
/// 图元重复画」（半透明时更糟：同一处叠两层，颜色变深且没有任何报错）。所以
/// 它有专门的测试守着。
///
/// # ⚠ runs 的**先后** = DisplayList 的先后，而**不是** `first_vertex` 的升序
///
/// 段的先后是**绘制顺序** —— 渲染器逐段回放，先画的被后画的压住。
/// 它必须等于 DisplayList 的顺序，否则「照片当背景」会把压在照片上的
/// 卡片盖掉（2026-11-01 由 gallery 的材质页撞出）。
///
/// 而 `first_vertex` 是段在**合并流**里的位置，合并流按图元类型排
/// （实心 → 图像 → 多边形）—— 于是两者的序**不必**一致：一张排在最前
/// 的图像，它的 `first_vertex` 却在所有实心之后。
///
/// 判据用「排序后拼接」而不是「按序拼接」，正是为了不把这两件事混成一件。
///
/// # 为什么只合并**相邻**的同混合模式段
///
/// 重排命令可以把同混合模式的凑到一起，少几次 draw —— 但**不能**：半透明图形互相
/// 叠加时重排会改变可见结果。所以只认「本来就连着」，draw 次数是命令顺序的上界，
/// 不是最小值。这是刻意的取舍。
#[derive(Debug, Clone, PartialEq)]
pub struct DrawRun {
    /// 在 [`QuadBatch::flatten`] 合并流里的起点。
    pub first_vertex: u32,
    /// 顶点数。
    pub vertex_count: u32,
    /// 要绑定的纹理名。`None` = 不换纹理绑定。
    ///
    /// 字形在 `solid` 段里但**也要采样**（字形图集）—— 它记 `None`，因为图集是
    /// 渲染器全局绑的那一张，不参与逐批绑定；只有 [`Command::Image`]
    /// 的纹理是逐段绑的。
    pub texture: Option<Rc<str>>,
    /// 该段的混合模式。
    pub blend: crate::filter::BlendMode,
    /// 该段覆盖的**命令数**（`push_run` 每命令调一次；相邻同模式命令合并成一段时
    /// 段数不变、命令数累加）。
    ///
    /// # 为什么需要它
    ///
    /// [`RenderReport::unimplemented_blends`] 是按**命令**计数的（fx 侧每遇到一个
    /// 系数不可表达的混合模式就 +1），而后端是按**段**决定走不走 PS 变体的。
    /// 没有这个字段，后端想「执行了就减掉」只能按段减 —— 相邻同模式命令合并成
    /// 一段时会少减，计数器继续说谎。D3D11 / D3D12 两个后端都实现着 14 个 PS
    /// 变体模式却都不减，这个计数于是常年虚高（2026-10-24 由
    /// `command_validation` harness 的断言揭出）。
    pub commands: u32,
}

impl DrawRun {
    /// 这一段的结束下标（开区间）。
    pub fn end(&self) -> u32 {
        self.first_vertex + self.vertex_count
    }
}

/// 记录一段「同纹理 + 同混合」的连续顶点；能接上一段就接，否则新开一段。
///
/// 只合并**相邻**段（`last.end() == first`），因为不重排命令 —— 见 [`DrawRun`]。
///
/// # 合并只看**紧邻的上一条**
///
/// 「紧邻」指的是 [`RunTally::ordered`] 里的上一条，而不是「同类别里的上一条」。
/// 这两条在有其它类别插在中间时是不同的：DisplayList 是
/// 「实心矩形 → 图像 → 实心矩形」时，两个实心矩形**不能**并成一段 ——
/// 并了就等于把后一个矩形提到图像之前画，图像会盖住它（这正是
/// `an_image_does_not_cover_later_solids` 那条门禁盯的场景）。
///
/// 同理，「图像 → 图像」只有在中间没有别的图元时才并 —— 中间插了一个
/// 实心矩形时并段会把那个矩形挤到两张图像之后。
///
/// # ⚠ 那条相邻性检查在当前结构下**不是**承重逻辑
///
/// 三份段内记录各自只增长（`solid` / `pending` / `paths` 都是只 append），所以连续两次
/// `push_run` 的偏移天然相等 —— 删掉这条检查没有任何测试会失败（变异测试实测
/// SURVIVED）。它保留下来是当**护栏**：万一哪天 `runs` 因为漏 clear 而带着上一帧的
/// 条目进来，相邻性检查会阻止它把新段接到一个坐标不相干的旧段后面。
///
/// 真正的合并规则是「同纹理 + 同混合」那两条；相邻性只是别把不接的东西硬接上。
fn push_run(
    tally: &mut RunTally,
    class: RunClass,
    first: u32,
    count: u32,
    texture: Option<Rc<str>>,
    blend: crate::filter::BlendMode,
) {
    if count == 0 {
        return;
    }
    if let Some(last) = tally.ordered.last_mut() {
        if last.class == class
            && last.run.end() == first
            && last.run.blend == blend
            && last.run.texture.as_deref() == texture.as_deref()
        {
            last.run.vertex_count += count;
            last.run.commands += 1;
            return;
        }
    }
    tally.ordered.push(OrderedRun {
        class,
        run: DrawRun {
            first_vertex: first,
            vertex_count: count,
            texture,
            blend,
            commands: 1,
        },
    });
}

/// 一条 run 的顶点属于**哪一段**顶点数组 —— 决定它在合并流里的基址。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunClass {
    Solid,
    Image,
    Path,
}

/// 按 **DisplayList 顺序**记录的一条 run（`first_vertex` 是**段内偏移**）。
#[derive(Debug)]
struct OrderedRun {
    /// 顶点属于哪一段数组。
    class: RunClass,
    /// 段内偏移的 run。
    run: DrawRun,
}

/// 分段记录：**一份**，按 DisplayList 顺序。
///
/// # 为什么不按类别分三份
///
/// 曾经是 `solid` / `images` / `paths` 三份，末尾由 [`merge_runs`] 按
/// 「实心 → 图像 → 多边形」的顺序拼起来。那样得到的绘制顺序**不等于**
/// DisplayList 的顺序 —— 于是任何 `Command::Image` 都会排在同一段里
/// **所有**实心四边形之后绘制。
///
/// 症状（2026-11-01 由 gallery 的材质页撞出）：照片当背景时，照片把
/// 压在它上面的实心卡片连同卡片里的文字标签一起盖掉了 —— 而照片自己在
/// DisplayList 里明明排在那些卡片**之前**。
///
/// ⚠ 同一处分组也影响 CPU 参考栅格（它按同一份流绘制），所以那不是
/// 「GPU 的问题」，是展开层的问题。
#[derive(Debug, Default)]
struct RunTally {
    /// 全部 run，按 DisplayList 顺序。
    ordered: Vec<OrderedRun>,
}

/// 把段内偏移的 run 拼成合并流坐标，**保持 DisplayList 顺序**。
///
/// 基址仍然按类别加（实心在流头、图像在中、多边形在尾），但**段的先后**
/// 由 DisplayList 决定 —— 顶点流本身不必重排（重排它会让三后端的索引
/// 定位全要跟着改），只要 draw 的先后对就行。
fn merge_runs(tally: &RunTally, solid_len: u32, images_len: u32, out: &mut Vec<DrawRun>) {
    out.clear();
    out.reserve(tally.ordered.len());
    for e in &tally.ordered {
        let base = match e.class {
            RunClass::Solid => 0,
            RunClass::Image => solid_len,
            RunClass::Path => solid_len + images_len,
        };
        out.push(DrawRun {
            first_vertex: e.run.first_vertex + base,
            vertex_count: e.run.vertex_count,
            texture: e.run.texture.clone(),
            blend: e.run.blend,
            commands: e.run.commands,
        });
    }
}

#[derive(Debug, Default)]
pub struct QuadBatch {
    /// 矩形 + 字形（可一次 draw 画完）。
    pub solid: Vec<Vertex>,
    /// 图像顶点，按 [`QuadBatch::batches`] 的顺序拼接在 `solid` 之后。
    pub images: Vec<Vertex>,
    /// 已三角化的多边形顶点（每 3 个一个三角形），拼接在最后。
    pub paths: Vec<Vertex>,
    /// 图像分批：`(纹理名, 该批顶点数)`。
    pub batches: Vec<(Rc<str>, u32)>,
    /// 逐段元数据：哪段用哪张纹理、哪种混合模式。位置是**合并流**里的下标。
    ///
    /// 与 [`QuadBatch::batches`] 的区别：后者只按纹理切图元段，前者多切了混合模式
    /// —— 两段相邻的图像若混合模式不同，`batches` 是一批而 `runs` 是两段。
    pub runs: Vec<DrawRun>,
    /// 统计。
    pub report: RenderReport,
}

impl QuadBatch {
    /// 全部顶点（`solid` → `images` → `paths`），以及后两段各自的起点。
    ///
    /// 顺序不能变 —— 图像批次用 `image_first` 偏移定位自己的段，路径用
    /// `path_first`。
    ///
    /// ⚠ 这**新分配**一个 Vec 并把三段拷进去。稳态下它是一次可测量的浪费
    /// （demo 里 540 顶点 × 60 字节 = 32 KB），所以稳态路径请用
    /// [`Self::flatten_into`] 配 [`Scratch`]。
    pub fn flatten(&self) -> (Vec<Vertex>, u32, u32) {
        let mut all = Vec::with_capacity(self.solid.len() + self.images.len() + self.paths.len());
        let (image_first, path_first) = self.append_to(&mut all);
        (all, image_first, path_first)
    }

    /// [`Self::flatten`] 的复用版：写进调用方给的缓冲，返回两段起点。
    ///
    /// # 为什么要有这个
    ///
    /// `flatten` 每帧新建一个 `Vec<Vertex>` 并把三段全拷一遍。demo 一帧 540 顶点
    /// × 60 字节 = 32 KB —— 分配加拷贝，实测是 `expand` 阶段的全部开销。
    ///
    /// 更要紧的是**分配次数**：每帧新 Vec 从 0 增长到 540，要经历 4→8→…→512
    /// 共 8 次扩容，也就是 8 次分配 + 8 次 memcpy。分配探针量到的正是这个 ——
    /// `expand` 那几笔"≤256 字节 × 13 次"就是扩容链。
    ///
    /// 复用缓冲把这两样一起消掉：容量只涨不缩（稳态下 `clear()` 后不再分配），
    /// 拷贝也只是一次连续写入。
    ///
    /// # 调用顺序不能反
    ///
    /// 典型用法是先 `clear` 再 `append_to`。`append_to` 自己**不清**目标 ——
    /// 让"要不要接着往已有内容后面写"由调用方决定，那比在这里默默清掉更可控。
    pub fn flatten_into(&self, out: &mut Vec<Vertex>) -> (u32, u32) {
        out.clear();
        self.append_to(out)
    }

    /// 把三段按顺序追加到 `out` 末尾，返回 `(images 起点, paths 起点)`。
    ///
    /// 不清 `out` —— 见 [`Self::flatten_into`] 的说明。
    fn append_to(&self, out: &mut Vec<Vertex>) -> (u32, u32) {
        out.reserve(self.solid.len() + self.images.len() + self.paths.len());
        out.extend_from_slice(&self.solid);
        let image_first = out.len() as u32;
        out.extend_from_slice(&self.images);
        let path_first = out.len() as u32;
        out.extend_from_slice(&self.paths);
        (image_first, path_first)
    }
}

/// 跨帧复用的展开缓冲。
///
/// # 为什么需要它
///
/// [`expand`] 每帧要开六个 `Vec`（三段顶点 + 图像批次 + 图像队列 + 合并流），它们
/// 每帧从 0 长到目标大小，于是每帧都要付一串"扩容 = 一次分配 + 一次 memcpy"。
///
/// 实测（`demo --bench --alloc-probe`，每帧 302 次分配 / 172 KB）：其中约 69% 是这些
/// Vec 的扩容链，单是三笔大的就是 61440 + 30720 + 15360 字节 —— 精确对应 1024 / 512
/// / 256 个 `Vertex`（每个 60 字节）的扩容序列。
///
/// 让调用方持有本结构并传进 [`expand_into`]，容量就只涨不缩，稳态下这些分配**全部
/// 消失**。
///
/// # 为什么不塞进 `QuadBatch` 自己
///
/// 试过，两个原因都不成立不了：
///
/// 1. `QuadBatch` 是**返回值** —— 调用方每帧拿到一个新的它，里面的 Vec 也就不可能
///    跨帧存活。`mem::take` 能把旧 Vec 取出来还给调用方，但那要求调用方自己再存一份，
///    于是"谁拥有缓冲"又变成调用点的隐式约定。
/// 2. `expand` 是纯函数（`DisplayList` → `QuadBatch`），单测里大量这样直接调用。
///    把它改成需要额外状态才能调，会让每个测试都得多造一个 `Scratch`。
///
/// 所以复用是**可选的一层**：纯函数 [`expand`] 保留原样，稳态路径走 [`expand_into`]。
///
/// # 容量只涨不缩是刻意的
///
/// 一旦某个特别复杂的界面把容量撑大，之后就一直占着。取舍很明确：稳态零分配影响
/// **每一帧**，多占的几百 KB 只影响启动时那几毫秒。
#[derive(Debug, Default)]
pub struct Scratch {
    /// 一帧的全部顶点（`solid` → `images` → `paths` 合并后的流）。
    ///
    /// 三段仍然分开存放（[`Scratch::solid`] 等），因为图像批次要按纹理定位自己的
    /// 段、路径段基址与它们不同 —— 合并只发生在最后交给 GPU 之前。
    pub solid: Vec<Vertex>,
    pub images: Vec<Vertex>,
    pub paths: Vec<Vertex>,
    /// 图像分批：`(纹理名, 该批顶点数)`。
    pub batches: Vec<(Rc<str>, u32)>,
    /// 合并后的顶点流（交给 GPU 的那一份）。
    pub vertices: Vec<Vertex>,
    /// 索引流。
    pub indices: Vec<u16>,
    /// 分段记录，**一份**且按 DisplayList 顺序 —— 末尾统一加基址。
    ///
    /// ⚠ 曾经是三份（`solid` / `images` / `paths`），因为图像的顶点在命令遍历
    /// **之后**才分批产生、无法与前两者同序记录。代价是绘制顺序变成了
    /// 「实心 → 图像 → 多边形」的类型分组，与 DisplayList 脱节 ——
    /// 照片当背景时会盖住压在它上面的卡片。
    ///
    /// 现在图像的顶点与 run **在命令遍历里就地产生**（分批规则不变），
    /// 于是三份合成一份，顺序天然正确。
    run_tally: RunTally,
    /// 合并后的 [`DrawRun`] 列表（`run_tally` 按 DisplayList 顺序加基址后的结果）。
    runs: Vec<DrawRun>,
    /// 当前图像批的顶点。换纹理时清空重填。
    ///
    /// 它必须在复用范围内 —— 否则 `out.images = pending` 那一步会把从 `scratch`
    /// 借来的 `images` 缓冲丢掉，末尾再把 `pending`（一个**新建**的 Vec）还回去，
    /// 于是 `images` 段每帧退回"从 0 增长"，实测顶点段逐帧**翻倍**。
    pending: Vec<Vertex>,
    /// 本帧两段的起点（`images` / `paths` 在 `vertices` 里的偏移）。
    pub image_first: u32,
    pub path_first: u32,
    /// 纹理名的**驻留器**。
    ///
    /// # 为什么需要它
    ///
    /// 图像批次这条路上，每帧要为**每个图像四边形**克隆一次纹理名（外加每批两次）。
    /// `String` 的克隆就是一次堆分配，于是 demo（141 个四边形 / 约 60 个图像）实测
    /// 每帧多出 **185 次 ≤128 字节的分配** —— 正是 alloc-probe 直方图里
    /// 56 + 63 + 66 那三桶。
    ///
    /// 换成 `Rc<str>` 后，克隆只是引用计数加一，**不分配**。驻留器让「查已有名字」
    /// 退化成对几个字符串的线性比较（demo 只有一种纹理名，几乎立刻命中），代价
    /// 远小于一次 `malloc`。
    ///
    /// 用 `Rc` 而不是 `&str`：后者的生命周期挂在 `DisplayList` 上，而 `Scratch`
    /// 跨帧存活、存在渲染器里，那个借用根本存不进去 —— 这正是当初写成 `String`
    /// 的原因（见本字段旧注释），但它挡掉的是**一次分配**而不是别的。
    names: Vec<Rc<str>>,
    /// 路径段在 `indices` 里的起点 —— 渲染器填 `DrawIndexed` 的
    /// `StartIndexLocation` 靠它。路径没画出来时它是 0（合法：路径段本来就在最后）。
    pub path_index_start: u32,
}

impl Scratch {
    /// 空缓冲。
    /// 本帧的 [`DrawRun`] 列表 —— 渲染器逐段回放的**目录**。
    ///
    /// 段的下标指向 [`Scratch::vertices`]（合并后的顶点缓冲）。
    pub fn runs(&self) -> &[DrawRun] {
        &self.runs
    }

    /// 把纹理名驻留成 [`Rc<str>`]：命中已有名字就只加引用计数，不分配。
    ///
    /// 线性扫描而不是哈希表：不同纹理名的个数是个位数（demo 只有 1 种），哈希表
    /// 本身要一次分配 + 一次哈希，而比较几个短字符串在 CPU 上几乎免费。
    fn intern(&mut self, name: &str) -> Rc<str> {
        for n in &self.names {
            if &**n == name {
                return n.clone();
            }
        }
        let rc: Rc<str> = Rc::from(name);
        self.names.push(rc.clone());
        rc
    }
    pub fn new() -> Self {
        Self::default()
    }

    /// 清空全部段但**保留容量**。[`expand_into`] 自己会调。
    ///
    /// # ⚠ 每一段都必须在这里清到
    ///
    /// 漏掉任何一段的症状是**帧数越多、缓冲越大**：`append_to` 是往 `vertices`
    /// **末尾追加**的，所以不清它就等于每帧都把上一帧的几何再接一遍。第 100 帧的
    /// `vertices` 会有 100 帧的量，而渲染器照着它画 —— 于是画面上出现 N 层重叠，
    /// 而且**不报任何错**。
    ///
    /// 这条很难靠肉眼发现，因为单帧（`--dump-cpu`）是对的，只有连续跑才炸；
    /// 帧时间也会跟着线性涨（顶点从 540 涨到 54000），但那看起来像"正常变慢"。
    ///
    /// 所以下面有 `reused_scratch_does_not_grow_across_frames` 这条测试守着它。
    pub fn reset(&mut self) {
        self.solid.clear();
        self.images.clear();
        self.paths.clear();
        self.batches.clear();
        self.vertices.clear();
        self.indices.clear();
        self.pending.clear();
        // run 相关三处同样必须清：段记录不清会让 `runs` 每帧多出上一帧的条目，
        // 症状与顶点段不清时一样（合成器按 `runs` 逐段画，于是每帧多画一层）。
        //
        // ⚠ 这几行**无法被测试单独钉住** —— `expand_translated_into` 在借出缓冲后
        // 自己也 clear 一遍，所以删掉这里的 clear 不会有任何测试失败（变异实测
        // SURVIVED）。留着是因为 `reset()` 的契约是"清空全部段"，少清一处就让它
        // 变成一句谎话，而谎话的代价由下一个读文档的人付。
        self.run_tally.ordered.clear();
        self.runs.clear();
    }

    /// 各缓冲的容量，供诊断"稳态是否还在长"。
    ///
    /// 判据是**跨帧不变**：稳态下这几个数在若干帧之后不再增长。
    pub fn capacities(&self) -> ScratchCaps {
        ScratchCaps {
            solid: self.solid.capacity(),
            images: self.images.capacity(),
            paths: self.paths.capacity(),
            batches: self.batches.capacity(),
            vertices: self.vertices.capacity(),
            indices: self.indices.capacity(),
            runs: self.runs.capacity(),
            // 分段记录（一份，按 DisplayList 顺序）。
            runs_ordered: self.run_tally.ordered.capacity(),
        }
    }
}

/// [`Scratch::capacities`] 的返回值。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScratchCaps {
    pub solid: usize,
    pub images: usize,
    pub paths: usize,
    pub batches: usize,
    pub vertices: usize,
    pub indices: usize,
    /// 合并后的 [`DrawRun`] 缓冲。
    pub runs: usize,
    /// 分段记录（段内偏移，按 DisplayList 顺序）。
    pub runs_ordered: usize,
}

/// 把一份 `DisplayList` 展开成顶点流。
///
/// `is_registered` 回答"这个纹理名有没有注册" —— 传函数而不是传表，让本模块不必
/// 认识任何 GPU 类型（也就因此能在无 GPU 的环境下测试）。
///
/// 未注册的图像命令会被跳过且**不**打断当前批次 —— 一个拼错的名字不该把前后两段
/// 同纹理图像拆成两次 draw。但它们会计入
/// [`RenderReport::missing_textures`]：不静默，因为症状是"图标不显示"，
/// 没有其他线索指向拼错。
pub fn expand(
    list: &DisplayList,
    size: (u32, u32),
    is_registered: impl Fn(&str) -> bool,
) -> QuadBatch {
    expand_translated(list, size, is_registered, Point::ZERO)
}

/// [`expand`] 加上**平移**：几何按 `translate` 整体搬移后再换算成 NDC。
///
/// # 为什么平移必须发生在 `expand` **内部**
///
/// [`Vertex::position`] 是**已经算好的 NDC**，而 NDC 是「像素坐标 ÷ 目标尺寸」的
/// 产物。于是要画进一张**紧致**的离屏 RT（尺寸 = `plan_offscreens` 的 `bounds`，
/// 原点在 `bounds.x/y`），就得让「屏幕坐标 − bounds 原点」这一步发生**在换算之前**。
/// 换算之后再平移做不到：那时已经除过一次目标尺寸了。
///
/// 所以调用方要成对传：`size` = RT 的像素尺寸，`translate` = `−bounds` 原点。
/// 两个都传错就会画偏，但**不会**看起来像"完全没画"—— 那是更难查的一类症状。
///
/// # `translate` 为零时逐字节等于 [`expand`]
///
/// 零平移走的是同一条代码路径（没有平移分支），所以这不只是"等价"，是同一份几何。
/// 有测试钉住这条。
pub fn expand_translated(
    list: &DisplayList,
    size: (u32, u32),
    is_registered: impl Fn(&str) -> bool,
    translate: Point,
) -> QuadBatch {
    let mut scratch = Scratch::new();
    let report = expand_translated_into(list, size, &is_registered, translate, &mut scratch);
    QuadBatch {
        solid: scratch.solid,
        images: scratch.images,
        paths: scratch.paths,
        batches: scratch.batches,
        runs: scratch.runs,
        report,
    }
}

/// [`expand`] 的复用版：所有缓冲由调用方跨帧持有。
///
/// # 与 [`expand`] 的差别**只有**"缓冲从哪来"
///
/// 遍历逻辑只有这一份，两个入口共用 —— 所以不会出现"开了优化之后某些图元画错了"
/// 那类漂移。这不是风格偏好：两份遍历迟早会在某个边缘 case 上分叉，而分叉的症状
/// 表现为"某类图元少画/错位"，极难往性能优化上联想。
///
/// 纯函数 [`expand`] 就是本函数的一层包装（自己造缓冲）。
///
/// # 返回值与缓冲的关系
///
/// 返回 [`RenderReport`]（纯统计）而**不是** `QuadBatch`：几何留在
/// [`Scratch`] 里。稳态路径要的正是"顶点流 + 索引"两份数据本身，报告只是附带产物。
/// [`expand`] 因此自己再包一层，把 `Scratch` 拷成 `QuadBatch` 按值返回 —— 测试与
/// 一次性调用仍拿到完整的批次结构。
pub fn expand_into(
    list: &DisplayList,
    size: (u32, u32),
    is_registered: &dyn Fn(&str) -> bool,
    scratch: &mut Scratch,
) -> RenderReport {
    expand_translated_into(list, size, is_registered, Point::ZERO, scratch)
}

/// [`expand_into`] 加上平移 —— 见 [`expand_translated`]。
///
/// 平移作用在**像素坐标**上（换算 NDC 之前），因此四条图元路径全部受影响：
/// 矩形、字形、图像、以及多边形的 `to_ndc`。裁剪矩形同样要平移，否则拿未平移的
/// 屏幕坐标去裁已平移的几何，交集算出来是空的。
pub fn expand_translated_into(
    list: &DisplayList,
    size: (u32, u32),
    is_registered: &dyn Fn(&str) -> bool,
    translate: Point,
    scratch: &mut Scratch,
) -> RenderReport {
    expand_range_translated_into(list, size, is_registered, translate, None, scratch)
}

/// [`expand_translated_into`] 加上**下标区间**筛选 —— E4.4 的分段回放用它。
///
/// # 为什么筛选放在**下标区间**而不是"传一个临时 DisplayList"
///
/// 临时列表要克隆每条 `Command`。`Command::Path` 的顶点是 `Arc<[Vertex]>`、
/// `Command::Text` 的字形是 `Arc<[GlyphQuad]>`，克隆只是引用计数 +1 —— 但
/// `Quad` / `Image` 里还有 `FilterChain`（`Vec<Filter>`），那是**真分配**。
/// 一帧几十条命令就是几十次小分配，而这一层存在的全部意义就是稳态零分配。
///
/// 区间筛选只在**这一个迭代点**生效，命令分派那段一个字都不用动 —— 而把
/// 筛选塞进每个分派分支的话，漏一处就是"某种命令被画两遍"或"漏画"。
///
/// # 区间是**半开**的 `[start, end)`
///
/// 与 Rust 切片一致，也与 `str::len()` 那类习惯一致。传 `end = len` 是合法的
/// （末段总是这样），传 `end > len` 只会让后面的下标取不到，不会 panic。
pub fn expand_range_translated_into(
    list: &DisplayList,
    size: (u32, u32),
    is_registered: &dyn Fn(&str) -> bool,
    translate: Point,
    range: Option<std::ops::Range<usize>>,
    scratch: &mut Scratch,
) -> RenderReport {
    let px = (size.0 as f32, size.1 as f32);
    let shift = |r: Rect| shift_rect(r, translate);
    // 从 `scratch` **借**缓冲：把上一帧的成果取到本地 `out`，末尾再还回去。
    //
    // 为什么是 `take` 而不是让 `out` 直接引用 `scratch` 的字段：`out` 还要在末尾
    // **连同内容一起**被搬进 `scratch`（`out` 是本层的局部结构，而 `scratch` 是
    // 调用方的跨帧缓冲）。若直接引用，末尾就还不了。
    //
    // 这么写的代价是每帧几�� `Vec` 的指针搬移（纳秒级），换来的是函数体一行都不用为
    // 复用而改动 —— 而"函数体不动"正是这份复用的关键：改过的遍历逻辑与原来不一致，
    // 那比不复用还糟。
    //
    // ⚠⚠ `take` 之后**必须立刻 `clear()`**，否则内容会被累加。
    //
    // `mem::take` 的语义是"把 `scratch` 换成 `Default::default()`（空 Vec，容量 0），
    // 并把旧值交出来" —— 交出来的那个 Vec **带着上一帧的内容**。而末尾又要把它
    // 填满后还回去，于是下一帧 `take` 拿到的就是一个**非空**的 Vec：不清的话
    // 每帧都把上一帧的几何叠在上面。
    //
    // 症状特别隐蔽：`RenderReport::quads` 一直是对的（它数 `solid.len()/4`，
    // 而 `solid` 确实有那些顶点），画面也只是"多画一层重叠"，不报任何错。
    // 只有逐帧比对顶点量才看得见 —— 那就是 `reused_scratch_does_not_grow_across_frames` 那条测试。
    //
    // 正确写法是"借容量、清内容"，两步都不能少。
    let mut out = QuadBatch {
        solid: std::mem::take(&mut scratch.solid),
        images: std::mem::take(&mut scratch.images),
        paths: std::mem::take(&mut scratch.paths),
        batches: std::mem::take(&mut scratch.batches),
        runs: std::mem::take(&mut scratch.runs),
        report: RenderReport::default(),
    };
    out.solid.clear();
    out.images.clear();
    out.paths.clear();
    out.batches.clear();
    out.runs.clear();
    // `vertices` 与 `indices` 不走 `take`（末尾还要继续用它们），所以显式清。
    scratch.vertices.clear();
    scratch.indices.clear();
    // 分段记录借出来，末尾连同内容一起还回去。
    let mut tally = std::mem::take(&mut scratch.run_tally);
    tally.ordered.clear();
    // 当前图像批的顶点。换纹理时把它整体搬进 `batches`。
    let mut pending = std::mem::take(&mut scratch.pending);
    // 图像分批状态：**当前**批的纹理名与混合模式，以及它在 `pending` 里的起点。
    //
    // 只合并**相邻**的同纹理同混合段 —— 重排命令会把半透明叠加的可见结果改掉。
    //
    // ⚠ 只按纹理合批是不够的：相邻两段图像若混合模式不同而纹理相同，合进一批后
    // base 只能给它们套**同一个**混合方程 —— 症状是「有一段的混合效果没生效」，
    // 而顶点数、缺失纹理数这些统计全都正常。
    let mut open: Option<Rc<str>> = None;
    let mut open_blend = crate::filter::BlendMode::default();
    // 当前批在 `images` 段里的起点。
    //
    // ⚠⚠ 这里**不能**在换批时 `pending.clear()`：那是本层一个长期存在的 bug ——
    // `pending` 是 `out.images` 的**全部**内容（合并流里的整个 images 段），而
    // `batches` 报的是「每批多少顶点」、渲染器据此从 `image_first` 起逐批推进。
    // 清掉就等于只留下最后一批的顶点：`batches` 声称 12 个、`images` 只有 4 个，
    // 渲染器读到别的图元的位置上 —— 症状是图像错位或消失，而 `batches` 的统计
    // **完全正常**，所以极难往这里联想。
    //
    // 之所以一直没被发现：demo 里所有图像共用一张纹理 ⇒ 永远只有一批 ⇒
    // `clear()` 是空操作。有测试专门钉住多批的情形。
    let mut batch_start = 0u32;
    let mut clip: Option<Rect> = None;
    // 嵌套裁剪栈：`PopClip` 恢复上一级，而不是硬编码 `None`。
    let mut clip_stack: Vec<Rect> = Vec::new();

    for (i, item) in list.iter().enumerate() {
        // 分段回放（E4.4）：只展开落在本段下标区间里的命令。见
        // [`expand_segment_translated_into`]。
        if let Some(r) = &range {
            if !r.contains(&i) {
                continue;
            }
        }
        match &item.command {
            Command::Quad {
                rect,
                radius,
                shape,
                fill,
                stroke,
                filter,
                blend,
                ..
            } => {
                // 效果/混合模式由 GPU 后端执行，本层只展开几何。但要**记一笔**：
                // 效果静默消失时没有任何视觉线索，这个计数是唯一诊断手段。
                //
                // ⚠ 命令**照常画**（不 skip）—— 否则"加了效果"会表现成"元素凭空
                // 消失"，比"效果没生效"更难排查。
                //
                // ⚠ **例外**：SVG 式像素偏移玻璃是**这一层自己**实现的（它不需要
                // 背景、不开离屏 pass）⇒ 它**不算**「未实现的滤镜」。
                let glass = filter.pixel_offset();
                if !filter.is_identity() && glass.is_none() {
                    out.report.unimplemented_filters += 1;
                }
                if blend_is_unimplemented(*blend) {
                    out.report.unimplemented_blends += 1;
                }
                let (stroke_color, stroke_w) = match stroke {
                    Some((c, w)) if *w > 0.0 && c.a > 0.0 => (*c, *w),
                    _ => (Color::rgba(0.0, 0.0, 0.0, 0.0), 0.0),
                };
                // ⚠ **像素偏移玻璃即使填充全透明也要画**。
                //
                // 玻璃的视觉主体是**边缘高光**（`PSMain` 里 `kind == 5` 那一支
                // 的 rim 是**自发光**的，不依赖填充的 alpha）—— 所以「一块全透明的
                // 玻璃」应当是一块**边缘发亮的清玻璃**，而不是什么都不画。
                //
                // 而 `.zstyle` 里两块玻璃恰好都是全透明填充：
                // `control.button.glass`（注释写着「不写 background 即默认透明，
                // 填充必须完全透明」）与 `box.material-swatch.material-glass`。
                // 它们以前靠**物理折射**（把元素区域整个换成被掰弯的背景）出画面，
                // 所以全透明也能看见东西；换成像素偏移后，没有填充就没有表面 ——
                // 症状正是「玻璃按钮/样板只剩一圈描边，中间是空的」。
                if fill.a <= 0.0 && stroke_w <= 0.0 && glass.is_none() {
                    continue;
                }
                // 平移必须发生在**裁剪之前**：`clip` 在 [`Command::PushClip`] 时已经平移到目标
                // 空间，而 `rect` 还是屏幕坐标 —— 两者不在同一空间里，求交算出来是空的
                //（症状是该图元静默消失，而不是"位置略偏"，后者反而好查）。
                let rect = shift(*rect);
                let clipped = intersect(rect, clip.unwrap_or(rect));
                if clipped.width <= 0.0 || clipped.height <= 0.0 {
                    continue;
                }
                // 裁剪后**收缩半个 AA 带**。
                //
                // [`Vertex::quad`] 会把 SDF 四边形向外扩 [`AA_BAND`]，若不收缩，
                // 裁剪线处会多画出本该被裁掉的过渡带 —— 症状是「圆角矩形贴到滚动
                // 容器边缘时，边上有一圈没被裁干净的发白边」。
                //
                // 收缩半个带宽而不是整个：过渡带跨 `d ∈ [-px, px]` 共 2px，
                // 缩一半后仍有1px 在裁剪线内淡出，肉眼才是渐隐而不是硬接缝。
                let rect = shrink(clipped, AA_BAND * 0.5);
                if rect.width <= 0.0 || rect.height <= 0.0 {
                    continue;
                }
                // CSS 重叠曲线规则：半径之和超过边长时等比缩小，避免 SDF 里
                // 四个角的圆弧互相穿插（skia `SkRRect::scaleRadii`）。
                let fit_radius = radius.scaled_to_fit(rect.width, rect.height).radius;
                // 描边单独画一遍环带，而不是把描边色混进填充 ——
                // 混进去会让描边与填充重叠处被填充盖住。
                let solid_before = out.solid.len();
                //
                // ⚠ 玻璃**即使填充全透明也要画**（`fill.a > 0.0 || glass.is_some()`）。
                //
                // 玻璃的视觉主体是**边缘高光**（着色器里 `kind == 5` 那一支的 rim
                // 是**自发光**的，不依赖填充的 alpha）—— 所以「一块全透明的玻璃」
                // 应当是一块**边缘发亮的清玻璃**，而不是什么都不画。
                //
                // 而 `.zstyle` 里两块玻璃恰好都是全透明填充：
                // `control.button.glass`（注释写着「不写 background 即默认透明，
                // 填充必须完全透明」）与 `box.material-swatch.material-glass`。
                // 它们以前靠**物理折射**（把元素区域整个换成被掰弯的背景）出画面，
                // 所以全透明也能看见东西；换成像素偏移后，没有填充就没有表面 ——
                // 症状正是「玻璃按钮/样板只剩一圈描边，中间是空的」。
                if fill.a > 0.0 || glass.is_some() {
                    match glass {
                        // ★ SVG 式像素偏移玻璃：这一层就把「怎么画」定下来 ——
                        // 顶点带上玻璃参数，主趟的 PS 解析地掰形状的边。
                        //
                        // 为什么能这样：它**不采样背景** ⇒ 不需要离屏 RT ⇒
                        // 不需要后端的离屏管线参与。
                        Some((amount, bezel)) => {
                            out.solid.extend_from_slice(&Vertex::from_rect_glass(
                                rect,
                                px,
                                [fill.r, fill.g, fill.b, fill.a],
                                [fit_radius, 0.0],
                                shape.k,
                                amount,
                                bezel,
                            ));
                        }
                        None => {
                            out.solid.extend_from_slice(&Vertex::from_rect_shaped(
                                rect,
                                px,
                                [fill.r, fill.g, fill.b, fill.a],
                                [fit_radius, 0.0],
                                shape.k,
                            ));
                        }
                    }
                    out.report.quads += 1;
                }
                if stroke_w > 0.0 {
                    out.solid.extend_from_slice(&Vertex::from_rect_shaped(
                        rect,
                        px,
                        [
                            stroke_color.r,
                            stroke_color.g,
                            stroke_color.b,
                            stroke_color.a,
                        ],
                        [fit_radius, stroke_w],
                        shape.k,
                    ));
                    out.report.quads += 1;
                }
                push_run(
                    &mut tally,
                    RunClass::Solid,
                    solid_before as u32,
                    (out.solid.len() - solid_before) as u32,
                    None,
                    *blend,
                );
            }
            Command::Image {
                dst,
                src,
                tint,
                texture,
                radius,
                shape,
                filter,
                blend,
            } => {
                if !filter.is_identity() {
                    out.report.unimplemented_filters += 1;
                }
                if blend_is_unimplemented(*blend) {
                    out.report.unimplemented_blends += 1;
                }
                let rect = intersect(shift(*dst), clip.unwrap_or(shift(*dst)));
                if rect.width <= 0.0 || rect.height <= 0.0 || tint.a <= 0.0 {
                    continue;
                }
                // `src` 先钳到 0..1：越界 uv 的症状出现在采样器里（取到相邻
                // 图块的内容），那时已经离病因很远。
                let uv = src.map(|r| r.clamped()).unwrap_or(UvRect::FULL);
                let name = scratch.intern(texture.as_str());
                // 未注册的纹理整条跳过，且**不**打断当前批。
                if !is_registered(&name) {
                    out.report.missing_textures += 1;
                    continue;
                }
                // 图像的顶点与 run **在循环里就地产生** —— 曾经它们被推进一个
                // 临时队列、循环结束后再统一分批，于是所有图像的 run 都排在
                // 所有实心四边形的 run 之后（类型分组）。那张照片于是盖住了
                // 压在它上面的卡片与标签。
                //
                // 分批规则不变：只合并**相邻**的同纹理同混合段。
                if open.as_deref() != Some(&*name) || open_blend != *blend {
                    if let Some(prev) = open.take() {
                        out.batches
                            .push((prev, (pending.len() as u32) - batch_start));
                    }
                    batch_start = pending.len() as u32;
                    open = Some(name.clone());
                    open_blend = *blend;
                }
                let first = pending.len() as u32;
                pending.extend_from_slice(&Vertex::from_rounded_uv_rect_shaped(
                    rect,
                    px,
                    [tint.r, tint.g, tint.b, tint.a],
                    uv,
                    radius.scaled_to_fit(rect.width, rect.height).radius,
                    shape.k,
                ));
                push_run(
                    &mut tally,
                    RunClass::Image,
                    first,
                    (pending.len() as u32) - first,
                    Some(name.clone()),
                    *blend,
                );
                out.report.quads += 1;
            }
            Command::Text {
                glyphs,
                offset,
                color,
                filter,
                blend,
                ..
            } => {
                if !filter.is_identity() {
                    out.report.unimplemented_filters += 1;
                }
                if blend_is_unimplemented(*blend) {
                    out.report.unimplemented_blends += 1;
                }
                if color.a <= 0.0 || glyphs.is_empty() {
                    continue;
                }
                let default_rgba = [color.r, color.g, color.b, color.a];
                let solid_before = out.solid.len();
                // ⚠ 字形的 `dst` 是**局部坐标**（原点 = 元素原点，见
                // `Command::Text::glyphs`），所以这里要把「元素原点」和
                // 「整帧的 translate」**都**加上 —— 少加哪一个都是
                // 「文字整体偏移了一段，且不报任何错」。
                //
                // 两者相加在**展开期**而不是命令构造期，正是为了让四边形能跨帧
                // 复用（构造期平移就等于每帧重算一遍，实测 136 KB/帧）。
                let glyph_shift = |r: Rect| {
                    shift_rect(
                        r,
                        Point::new(translate.x + offset.x, translate.y + offset.y),
                    )
                };
                for g in glyphs.iter() {
                    // 零尺寸字形（空格）不产出几何，但已经推进了后续字形的
                    // offset —— 跳过它即正确的"什么都不画"。
                    if g.dst.width <= 0.0 || g.dst.height <= 0.0 {
                        continue;
                    }
                    let rect = glyph_shift(g.dst);
                    // ⚠ 字形**必须**裁剪 —— 与 `Quad` / `Image` / `Path` 同一条规矩。
                    //
                    // 漏掉这一步的症状特别有迷惑性：滚动容器里的**背景盒子**被裁掉了，
                    // 而**文字**漏到容器外面 —— 于是画面上出现「视口下方飘着一行行
                    // 没有底色的字」。看起来像「裁剪只对矩形生效」，而真相是
                    // 「矩形那条路裁了、文字那条路忘了」。
                    //
                    // uv 必须**按比例**跟着裁：纹理映射在两轴上都是线性的
                    // （见 [`Vertex::quad`]），所以比例裁剪是精确的；只缩几何不缩 uv
                    // ⇒ 纹理被拉伸 ⇒ 字形变形。
                    // 先应用宿主裁剪栈，再叠加 COLR v1 paint graph 自带的 clip box。
                    let mut cut = rect;
                    if let Some(c) = clip {
                        cut = intersect(cut, c);
                    }
                    if let Some(c) = g.clip {
                        cut = intersect(cut, c);
                    }
                    if cut.width <= 0.0 || cut.height <= 0.0 {
                        continue;
                    }
                    // uv 必须按裁剪比例同步收缩（纹理映射两轴线性）。
                    let sx = (cut.x - rect.x) / rect.width;
                    let sy = (cut.y - rect.y) / rect.height;
                    let rect = cut;
                    let uv = UvRect::new(
                        g.uv.x + g.uv.width * sx,
                        g.uv.y + g.uv.height * sy,
                        g.uv.width * (rect.width / g.dst.width),
                        g.uv.height * (rect.height / g.dst.height),
                    );
                    // 逐字形颜色覆盖（文字阴影的副本用它拿独立颜色/透明度）；
                    // None 时沿用 Command::Text 的唯一文字色。
                    let rgba = g.color.map_or(default_rgba, |c| [c.r, c.g, c.b, c.a]);
                    if (g.kind - kind::GLYPH).abs() < 0.01 {
                        if g.rotation != 0.0 || g.transform.is_some() {
                            // 旋转/COLR 变换字形：先按字形中心旋转，再施加 paint graph 仿射。
                            // 裁剪已按未变换矩形做了 uv 同步收缩；变换后的尖角可能略越过
                            // 裁剪框（小字形上可接受，换取零后端改动）。
                            let (cx, cy) = (rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
                            let (s, c) = g.rotation.sin_cos();
                            let rotate = |p: Point| {
                                let dx = p.x - cx;
                                let dy = p.y - cy;
                                Point::new(cx + dx * c - dy * s, cy + dx * s + dy * c)
                            };
                            let transform = |p: Point| match g.transform {
                                Some([a, b, cc, d, e, f]) => {
                                    Point::new(a * p.x + cc * p.y + e, b * p.x + d * p.y + f)
                                }
                                None => p,
                            };
                            let corners = [
                                transform(rotate(Point::new(rect.x, rect.y))),
                                transform(rotate(Point::new(rect.x + rect.width, rect.y))),
                                transform(rotate(Point::new(
                                    rect.x + rect.width,
                                    rect.y + rect.height,
                                ))),
                                transform(rotate(Point::new(rect.x, rect.y + rect.height))),
                            ];
                            out.solid.extend_from_slice(&Vertex::from_glyph_corners(
                                corners,
                                Size::new(rect.width, rect.height),
                                px,
                                rgba,
                                uv,
                                g.mask,
                            ));
                        } else {
                            out.solid.extend_from_slice(&Vertex::from_glyph_rect(
                                rect, px, rgba, uv, g.mask,
                            ));
                        }
                    } else {
                        // 装饰线：纯色圆角矩形（半径取半线宽，得到 1px 抗锯齿），
                        // 不采样纹理。复用 RECT 分支，不增加 shader 变体。
                        let radius = (rect.height * 0.5).min(0.5);
                        out.solid.extend_from_slice(&Vertex::from_rect(
                            rect,
                            px,
                            rgba,
                            [radius, 0.0],
                        ));
                    }
                    out.report.quads += 1;
                }
                // 整段文本记成一段：字形之间没有纹理/混合模式的变化，拆开只会让
                // draw 次数从 1 变成「字形个数」。
                push_run(
                    &mut tally,
                    RunClass::Solid,
                    solid_before as u32,
                    (out.solid.len() - solid_before) as u32,
                    None,
                    *blend,
                );
            }
            Command::Path {
                vertices,
                fill,
                filter,
                blend,
            } => {
                // 效果/混合模式与其它图元同样只记一笔，命令照常画。
                if !filter.is_identity() {
                    out.report.unimplemented_filters += 1;
                }
                if blend_is_unimplemented(*blend) {
                    out.report.unimplemented_blends += 1;
                }
                if fill.a <= 0.0 || vertices.is_empty() {
                    continue;
                }
                // 逐三角形做裁剪：三角形与裁剪矩形求交得到 0~2 个多边形，
                // 再各自扇形三角化。
                //
                // 为什么不用"顶点变换 + 丢弃"：那样只能丢掉**完全**在裁剪区外的
                // 三角形，跨界的那一个会整块消失。症状是"滚动容器边缘的图标被
                // 削掉一整块"，而且削掉多少取决于三角形怎么切 —— 看起来像随机
                // 缺一块，不是像裁剪。
                let clip_rect = clip;
                let before = out.paths.len();
                let (w, h) = (px.0.max(1e-6), px.1.max(1e-6));
                let to_ndc = |p: crate::core::Point| {
                    let x = p.x + translate.x;
                    let y = p.y + translate.y;
                    [x / w * 2.0 - 1.0, 1.0 - y / h * 2.0]
                };
                let rgba = [fill.r, fill.g, fill.b, fill.a];
                match clip_rect {
                    // ---- 无裁剪：快路径 ----
                    //
                    // `geom_clip(_, None)` 原样返回三角形，`fan_triangulate` 对
                    // 三点多边形只做一遍退化检查 —— 所以整条链是**恒等变换**，
                    // 而它原本的成本是每个三角形两次堆分配（`tri.to_vec()` +
                    // `Vec::with_capacity`）。
                    //
                    // 实测（`demo --bench`，8 个图标 / 519 个三角形）：Path 分支
                    // 240 µs，占 `expand`（266 µs）的 90%。那是本层最贵的部分，
                    // 而它算出来的东西**每帧完全相同**。
                    //
                    // ⚠ 退化检查（面积 ≈ 0 的三角形）必须留着 —— 它不是优化，
                    // 是与原实现**行为等价**的一部分：漏掉它会让零面积三角形
                    // 进入顶点流，症状是索引数与几何数不一致（画出来看不见，
                    // 但 `path_triangles` 计数会偏）。
                    None => {
                        for tri in vertices.chunks_exact(3) {
                            let t = [tri[0].position, tri[1].position, tri[2].position];
                            if crate::geom::signed_area2(&t).abs() < 1e-12 {
                                continue;
                            }
                            for p in t {
                                out.paths.push(Vertex::path(to_ndc(p), rgba));
                            }
                        }
                    }
                    // ---- 有裁剪：Sutherland–Hodgman + 扇形三角化 ----
                    Some(clip_rect) => {
                        for tri in vertices.chunks_exact(3) {
                            let poly = crate::render::geom_clip::geom_clip(
                                &[tri[0].position, tri[1].position, tri[2].position],
                                Some(clip_rect),
                            );
                            for fan in crate::render::geom_clip::fan_triangulate(&poly) {
                                for &p in &fan {
                                    out.paths.push(Vertex::path(to_ndc(p), rgba));
                                }
                            }
                        }
                    }
                }
                let added = (out.paths.len() - before) / 3;
                if added > 0 {
                    out.report.path_triangles += added;
                }
                push_run(
                    &mut tally,
                    RunClass::Path,
                    before as u32,
                    (out.paths.len() - before) as u32,
                    None,
                    *blend,
                );
            }
            Command::PushClip(r) => {
                let shifted = shift(*r);
                let combined = clip_stack
                    .last()
                    .map(|c| intersect(*c, shifted))
                    .unwrap_or(shifted);
                clip_stack.push(combined);
                clip = Some(combined);
            }
            Command::PopClip => {
                clip_stack.pop();
                clip = clip_stack.last().copied();
            }
            // 外部渲染源：本层是**几何展开**，画不出宿主自绘内容——计数。
            // 真正的执行点在后端的段回放（`Segment::Custom`）；落到这里的
            // Custom 都是带滤镜进了离屏段的（v1 不支持），或直接调用 `expand`
            // 的 CPU 参考路径。见 `RenderReport::unhandled_custom`。
            Command::Custom { .. } => {
                out.report.unhandled_custom += 1;
            }
        }
    }

    // ---- 图像：收尾最后一批 ----
    //
    // 一次 draw call 只能绑定一张纹理，所以每种纹理一批。批次之间必须保持
    // **原始命令顺序** —— 图像可能半透明互相叠加，重排会改变可见结果。
    // 这里用"仅合并连续同纹理"的分组，而不是把后面同纹理的拉回来合并。
    //
    // 每批记下它要绑的**纹理名**（而不是绑定对象）—— 绑定要活到提交之后，
    // 而纹理表是只读借用，提前取出会造成不必要的借用交叉。
    //
    // ⚠ 收尾必须在这里做：最后一批的顶点已经在 `pending` 里，但它还没被
    // 记进 `batches` —— 漏了这一句，渲染器就少绑一张纹理。
    if let Some(prev) = open.take() {
        out.batches
            .push((prev, (pending.len() as u32) - batch_start));
    }
    // `out.images` 直接吃掉 `pending` 的内容。
    //
    // ⚠ 这里必须**移动**而不是逐帧新建一个 `out.images`：末尾要把缓冲还回
    // `scratch`，所以 `pending` 的所有权此刻就转移给 `out.images` 了 ——
    // 末尾那一行 `scratch.images = out.images` 正是把它还回去。
    //
    // 换个写法（保留 `pending`、只把内容拷进 `out.images`）就等于每帧多一次
    // 拷贝，而复用彻底失效。这是本函数里唯一一处"所有权搬家"，也是最容易
    // 在后续维护中写错的地方。
    out.images = pending;
    out.report.image_batches = out.batches.len();

    // ---- 合并三段 + 展开索引，全部写进 `scratch` ----
    //
    // 顺序不能变：图像批次用 `image_first` 偏移定位自己的段，路径段基址是
    // `quads * 4`（见 `expand_indices_with_paths`）。任何一处调换都会让四边形的
    // 顶点基址全部错位 —— 症状是"路径出现后，它前面所有图元一起变成乱码几何"。
    let report = out.report;
    let (image_first, path_first) = out.append_to(&mut scratch.vertices);
    // runs 的基址 = 合并流里各段的起点，与上面 `append_to` 的顺序**必须**一致。
    // `scratch.vertices` 是给渲染器用的合并流，`out.runs` 是给它导航的目录 ——
    // 两者对不上就是"按 runs 画会画错段"，症状是图元错位而非报错。
    merge_runs(
        &tally,
        out.solid.len() as u32,
        out.images.len() as u32,
        &mut out.runs,
    );
    let total_quads = (out.solid.len() + out.images.len()) / 4;
    let path_tris = out.paths.len() / 3;
    let path_index_start =
        expand_indices_with_paths_into(total_quads, path_tris, &mut scratch.indices);
    scratch.image_first = image_first;
    scratch.path_first = path_first;
    // 路径段的索引起点**必须**留给渲染器 —— 它要用它填 `DrawIndexed` 的
    // `StartIndexLocation`。在这里丢掉它就等于"路径那一批画不出东西"，而症状是
    // 「图标不出现」而不是报错。
    scratch.path_index_start = path_index_start;

    // 把四段还回去（带内容），下一帧就接着用。
    scratch.solid = out.solid;
    // ⚠ `images` 拿的是 `pending`（本帧临时缓冲），所以还回去的**是**它。
    // `pending` 此刻已被移空（见上面 `out.images = pending`）—— 下一帧从
    // `scratch.pending` 借到一个空但有容量的 Vec，正是我们要的。
    scratch.images = out.images;
    scratch.paths = out.paths;
    scratch.batches = out.batches;
    scratch.run_tally = tally;
    scratch.runs = out.runs;

    report
}

/// 把矩形按 `t` 平移（宽高不变）。
///
/// 平移只搬动原点、不改尺寸，所以 `Vertex::local` / `half_size` 这些**局部**量
/// 一概不用动 —— 它们是由 `rect` 的**尺寸**推出来的，与位置无关。
pub fn shift_rect(r: Rect, t: Point) -> Rect {
    if t.x == 0.0 && t.y == 0.0 {
        return r;
    }
    Rect::new(r.x + t.x, r.y + t.y, r.width, r.height)
}

/// 该混合模式是否**尚未**能在 GPU 上表达。
///
/// 判据是 [`as_coeff`](crate::filter::BlendMode::as_coeff)：能用系数对表达的
/// 那 15 个（`Clear`..`Screen`）可以直接映射成 `D3D11_BLEND_*` / `D3D12_BLEND_*`，
/// 不需要片元着色器配合。再往后的 14 个（10 个可分离 + 4 个非可分离）需要 PS 变体
/// 或 `SetLum` / `SetSat`。这些 PS 变体已全部编译进 `zephyra_fx::shaders`，
/// D3D11/D3D12 已接上；本函数只是给 [`RenderReport::unimplemented_blends`]
/// 提供「还差多少」的进度计数，Vulkan/WGSL 仍会计数（回退 SrcOver）。
///
/// # 为什么判据从"非默认"改成这个
///
/// 原来是 `blend != default`，于是 [`RenderReport::unimplemented_blends`] 的含义是
/// "本帧有几个非默认混合模式" —— 那是**用法**的统计，不是**进度**的统计。而它的
/// 文档写着"某个非零值表示'效果被静默忽略'"，两种含义对不上。
///
/// 改成"还不能表达"之后它就成了 E4.1 的判据：那 15 个做完，这个数对它们归零。
fn blend_is_unimplemented(b: crate::filter::BlendMode) -> bool {
    b != crate::filter::BlendMode::default() && b.as_coeff().is_none()
}

/// 两个矩形求交（裁剪用）。
pub fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = a.right().min(b.right());
    let bottom = a.bottom().min(b.bottom());
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
}

/// 把矩形四边各向内收`inset`（DIP）。宽或高被收到 ≤ 0 时返回空矩形。
///
/// 与 [`intersect`] 一样返回**空矩形**而不是负尺寸 —— 负尺寸会让
/// `Vertex::quad` 里的 `nx`/`ny` 产生反向 NDC，三角形翻转后仍然成像。
pub fn shrink(r: Rect, inset: f32) -> Rect {
    Rect::new(
        r.x + inset,
        r.y + inset,
        (r.width - inset * 2.0).max(0.0),
        (r.height - inset * 2.0).max(0.0),
    )
}

#[cfg(test)]
#[path = "../../tests/unit/render/quad_stress_tests.rs"]
mod stress_tests;
#[cfg(test)]
#[path = "../../tests/unit/render/quad_tests.rs"]
mod tests;

/// 顶点色必须是**先编码到 sRGB、再预乘 alpha** 的：rgb 已经乘过自己的 alpha。
///
/// # 为什么这条必须有测试
///
/// `a == 1` 时预乘是恒等 —— 而 demo 与绝大多数测试都用不透明颜色，于是
/// "预乘了" 与 "没预乘" 在全部现有断言下**完全一样**。真正暴露问题的是
/// 半透明：GPU 上会双重预乘，整片偏暗，而几何、alpha、计数器全部正常。
///
/// 色彩空间也一样：不透明色在两种顺序下只是「在顶点编码」与「在截图编码」，
/// 落盘字节相同；只有半透明色能区分 —— 所以两条不变量都在这里钉死。
#[test]
fn vertex_color_is_premultiplied_in_srgb_space() {
    let q = Vertex::from_rect(
        Rect::new(0.0, 0.0, 10.0, 10.0),
        (100.0, 100.0),
        [0.4, 0.2, 0.8, 0.5],
        [0.0, 0.0],
    );
    // 0.4/0.2/0.8 先编码到 sRGB ≈ 0.665185/0.484529/0.906332，再 ×0.5。
    for v in &q {
        assert!(
            (v.color[0] - 0.332_592_5).abs() < 1e-6
                && (v.color[1] - 0.242_264_6).abs() < 1e-6
                && (v.color[2] - 0.453_165_9).abs() < 1e-6,
            "rgb 必须先在 sRGB 空间编码再乘 alpha，实得 {:?}",
            v.color
        );
        assert!(
            (v.color[3] - 0.5).abs() < 1e-6,
            "alpha 本身不能被乘：{:?}",
            v.color
        );
    }
    // 不透明时预乘是恒等，但**编码不是**：原先由截图编码器做的那一次 transfer
    // 现在必须在顶点完成，否则去掉截图编码后所有不透明色都会偏暗。
    let o = Vertex::from_rect(
        Rect::new(0.0, 0.0, 10.0, 10.0),
        (100.0, 100.0),
        [0.4, 0.2, 0.8, 1.0],
        [0.0, 0.0],
    );
    assert!(
        (o[0].color[0] - 0.665_185_1).abs() < 1e-6
            && (o[0].color[1] - 0.484_529_2).abs() < 1e-6
            && (o[0].color[2] - 0.906_331_8).abs() < 1e-6,
        "a=1 时预乘不变、但 RGB 必须已编码到 sRGB，实得 {:?}",
        o[0].color
    );
}

/// [`Vertex::path`] 也必须走同一条边界 —— 它不走 [`Vertex::quad`]，是**另一份**实现。
#[test]
fn path_vertex_color_is_premultiplied_in_srgb_space() {
    let v = Vertex::path([0.0, 0.0], [0.4, 0.2, 0.8, 0.5]);
    assert!(
        (v.color[0] - 0.332_592_5).abs() < 1e-6,
        "实得 {:?}",
        v.color
    );
    assert!((v.color[1] - 0.242_264_6).abs() < 1e-6);
    assert!((v.color[2] - 0.453_165_9).abs() < 1e-6);
    assert!((v.color[3] - 0.5).abs() < 1e-6);
}

/// D1 回归：`oklch(1 0 0 / 0.13)` 在 core 里就是 `rgba(1,1,1,0.13)`
/// （白在两种空间都是 1）。它在黑底上必须落在 **sRGB 空间**的 33，
/// 而不是「线性预乘 + 截图再编码」那条旧路径给出的 101。
#[test]
fn translucent_white_composites_in_srgb_space() {
    let q = Vertex::from_rect(
        Rect::new(0.0, 0.0, 10.0, 10.0),
        (100.0, 100.0),
        [1.0, 1.0, 1.0, 0.13],
        [0.0, 0.0],
    );
    let p = Vertex::path([0.0, 0.0], [1.0, 1.0, 1.0, 0.13]);
    // UNORM 目标：编码后预乘、与黑底 SrcOver 得到 0.13，读回即 33。
    for c in [q[0].color, p.color] {
        let byte = (c[0] * 255.0).round() as u8;
        assert_eq!(byte, 33, "sRGB 空间合成应得 33，实得 {byte}");
    }
    // 旧错误路径：线性 0.13 读出 33 后，截图编码器再 gamma 一次 → 101。
    let old_wrong = (0.13f32.powf(1.0 / 2.2) * 255.0).round() as u8;
    assert_eq!(old_wrong, 101, "参照：旧错误路径的字节");
    assert_ne!((q[0].color[0] * 255.0).round() as u8, old_wrong);
}

/// `kind` 落在着色器划定的**哪个分支** —— 也就是"这块像素会被画成什么"。
///
/// 三类共用一条指令流，靠这个标量在片元里分支，所以"落进哪个区间"就是
/// "画成什么"。配对关系的完整说明见 [`kind`]。
#[cfg(test)]
#[path = "../../tests/unit/render/quad_kind_branch_tests.rs"]
mod kind_branch_tests;

#[cfg(test)]
mod skia_lcd16_shape_tests {
    use super::{glyph_shape_mode, Vertex, SKIA_A8_MODE, SKIA_LCD16_MODE};
    use crate::core::Rect;
    use crate::paint::GlyphMask;

    #[test]
    fn skia_lcd16_selector_reaches_shape_channel() {
        let mode = glyph_shape_mode(GlyphMask::SkiaLcd16);
        assert_eq!(mode, SKIA_LCD16_MODE);
        let v = Vertex::from_glyph_rect(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            (100.0, 100.0),
            [1.0, 1.0, 1.0, 1.0],
            crate::core::UvRect::new(0.0, 0.0, 0.5, 0.5),
            GlyphMask::SkiaLcd16,
        );
        assert!(v.iter().all(|q| q.shape == SKIA_LCD16_MODE));
    }

    #[test]
    fn non_skia_masks_keep_their_original_mode() {
        assert_eq!(glyph_shape_mode(GlyphMask::Sdf { w: 0.3 }), 1.0);
        assert_eq!(glyph_shape_mode(GlyphMask::ColorRgba), 5.0);
        // Coverage 在 SKIA_TEXT=1 时会改走 6/7；此处只断言它不会掉进别的模式。
        let m = glyph_shape_mode(GlyphMask::Coverage);
        assert!(m == 0.0 || m == SKIA_A8_MODE || m == SKIA_LCD16_MODE);
    }
}
