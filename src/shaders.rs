//! 渲染契约资产：顶点布局的对偶端（着色器源与预编译字节码）。
//!
//! 本 crate 的几何/文本层只产出 `Vertex` 流；真正上屏的 GPU 管线由宿主实现。
//! 但顶点的字段语义、`kind` 阈值以及字形 SDF 的采样公式必须与着色器严格一致 ——
//! 所以把这些**契约资产**放在这里做单一真相源，宿主通过本模块消费。
//!
//! HLSL 按功能拆成 `shaders/hlsl/*.hlsli`，`zephyra.hlsl` 只做 `#include` 聚合；
//! WGSL 没有 include，按 `shaders/wgsl/*.wgsl.part` 文件名字典序拼接。
//!
//! # 颜色空间契约（D1）
//!
//! 顶点 `COLOR0` 由 [`crate::render::quad::Vertex::quad`] / `Vertex::path` 写入：
//! RGB **先编码到 sRGB、再预乘 alpha**。所有 PS 变体（含 NV12 与模糊 / 合成）
//! 看到的都是同一个 sRGB 编码预乘色，后缓冲保持 UNORM 且固定功能混合直接在该
//! 空间进行；宿主的截图编码因此必须为 `false`。本模块持有这些契约的源与
//! 已提交的 DXBC —— 改 `.hlsl` / `.hlsli` 必须用 fxc 重编全部 25 + 15 个入口，
//! 由 `tests/unit/shader_sync_tests.rs` 逐字节核对。

/// 聚合入口（`fxc /E <Entry>` 指向它）。
pub const HLSL_ENTRY: &str = include_str!("../shaders/hlsl/zephyra.hlsl");

/// WGSL 各分段，按声明顺序（必须保持：WGSL 要求函数先声明后使用）。
const WGSL_PARTS: [&str; 10] = [
    include_str!("../shaders/wgsl/00_common.wgsl.part"),
    include_str!("../shaders/wgsl/01_sdf.wgsl.part"),
    include_str!("../shaders/wgsl/10_shade.wgsl.part"),
    include_str!("../shaders/wgsl/20_blend.wgsl.part"),
    // NV12 变体入口必须排在 10_shade / 20_blend 之后（WGSL 要求先声明后使用），
    // 且排在 30_blur 之前 —— 与混合入口的顺序契约一致。
    include_str!("../shaders/wgsl/21_nv12.wgsl.part"),
    include_str!("../shaders/wgsl/30_blur.wgsl.part"),
    include_str!("../shaders/wgsl/40_refraction.wgsl.part"),
    include_str!("../shaders/wgsl/41_lens.wgsl.part"),
    include_str!("../shaders/wgsl/42_backdrop.wgsl.part"),
    include_str!("../shaders/wgsl/43_decoration.wgsl.part"),
];

/// 拼接后的完整 WGSL 源。供宿主 build script 交给 naga 编译成 SPIR-V。
pub fn wgsl_source() -> String {
    let mut out = String::new();
    for part in WGSL_PARTS {
        out.push_str(part);
        out.push('\n');
    }
    out
}

/// 顶点着色器字节码（fxc `/T vs_5_0 /E VSMain`）。
pub const VS_BYTECODE: &[u8] = include_bytes!("../shaders/dxbc/zephyra.vs.bin");

/// 像素着色器变体表。哪个混合模式用哪个变体由宿主决定（后端自己的决策）。
pub const PS_VARIANTS: [(&str, &[u8]); 24] = [
    (
        "PSBackdropBlur",
        include_bytes!("../shaders/dxbc/zephyra.PSBackdropBlur.ps.bin"),
    ),
    (
        "PSBlurH",
        include_bytes!("../shaders/dxbc/zephyra.PSBlurH.ps.bin"),
    ),
    (
        "PSBlurV",
        include_bytes!("../shaders/dxbc/zephyra.PSBlurV.ps.bin"),
    ),
    (
        "PSColor",
        include_bytes!("../shaders/dxbc/zephyra.PSColor.ps.bin"),
    ),
    (
        "PSColorBurn",
        include_bytes!("../shaders/dxbc/zephyra.PSColorBurn.ps.bin"),
    ),
    (
        "PSColorDodge",
        include_bytes!("../shaders/dxbc/zephyra.PSColorDodge.ps.bin"),
    ),
    (
        "PSComposite",
        include_bytes!("../shaders/dxbc/zephyra.PSComposite.ps.bin"),
    ),
    (
        "PSDarken",
        include_bytes!("../shaders/dxbc/zephyra.PSDarken.ps.bin"),
    ),
    (
        "PSDifference",
        include_bytes!("../shaders/dxbc/zephyra.PSDifference.ps.bin"),
    ),
    (
        "PSExclusion",
        include_bytes!("../shaders/dxbc/zephyra.PSExclusion.ps.bin"),
    ),
    (
        "PSHardLight",
        include_bytes!("../shaders/dxbc/zephyra.PSHardLight.ps.bin"),
    ),
    (
        "PSHighlight",
        include_bytes!("../shaders/dxbc/zephyra.PSHighlight.ps.bin"),
    ),
    (
        "PSHollowShadow",
        include_bytes!("../shaders/dxbc/zephyra.PSHollowShadow.ps.bin"),
    ),
    (
        "PSHue",
        include_bytes!("../shaders/dxbc/zephyra.PSHue.ps.bin"),
    ),
    (
        "PSInnerShadow",
        include_bytes!("../shaders/dxbc/zephyra.PSInnerShadow.ps.bin"),
    ),
    (
        "PSLens",
        include_bytes!("../shaders/dxbc/zephyra.PSLens.ps.bin"),
    ),
    (
        "PSLighten",
        include_bytes!("../shaders/dxbc/zephyra.PSLighten.ps.bin"),
    ),
    (
        "PSLuminosity",
        include_bytes!("../shaders/dxbc/zephyra.PSLuminosity.ps.bin"),
    ),
    (
        "PSMain",
        include_bytes!("../shaders/dxbc/zephyra.PSMain.ps.bin"),
    ),
    (
        "PSMultiply",
        include_bytes!("../shaders/dxbc/zephyra.PSMultiply.ps.bin"),
    ),
    (
        "PSOverlay",
        include_bytes!("../shaders/dxbc/zephyra.PSOverlay.ps.bin"),
    ),
    (
        "PSRefraction",
        include_bytes!("../shaders/dxbc/zephyra.PSRefraction.ps.bin"),
    ),
    (
        "PSSaturation",
        include_bytes!("../shaders/dxbc/zephyra.PSSaturation.ps.bin"),
    ),
    (
        "PSSoftLight",
        include_bytes!("../shaders/dxbc/zephyra.PSSoftLight.ps.bin"),
    ),
];

/// 具名字节码常量。宿主端 `PS_VARIANTS` 的顺序绑定 `BlendMode` 枚举，不是字典序，
/// 所以不直接复用上面的字典序表，而是按月台自己的顺序从这里逐项取。
#[allow(non_upper_case_globals)] // 常量名与 HLSL 入口名一致，便于核对。
pub mod ps {
    pub const PSMain: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSMain.ps.bin");
    pub const PSOverlay: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSOverlay.ps.bin");
    pub const PSDarken: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSDarken.ps.bin");
    pub const PSLighten: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSLighten.ps.bin");
    pub const PSColorDodge: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSColorDodge.ps.bin");
    pub const PSColorBurn: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSColorBurn.ps.bin");
    pub const PSHardLight: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSHardLight.ps.bin");
    pub const PSSoftLight: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSSoftLight.ps.bin");
    pub const PSDifference: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSDifference.ps.bin");
    pub const PSExclusion: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSExclusion.ps.bin");
    pub const PSMultiply: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSMultiply.ps.bin");
    pub const PSHue: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSHue.ps.bin");
    pub const PSSaturation: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSSaturation.ps.bin");
    pub const PSColor: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSColor.ps.bin");
    pub const PSLuminosity: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSLuminosity.ps.bin");
    pub const PSBlurH: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSBlurH.ps.bin");
    pub const PSBlurV: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSBlurV.ps.bin");
    pub const PSComposite: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSComposite.ps.bin");
    pub const PSRefraction: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSRefraction.ps.bin");
    pub const PSBackdropBlur: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSBackdropBlur.ps.bin");
    pub const PSHollowShadow: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSHollowShadow.ps.bin");
    pub const PSHighlight: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSHighlight.ps.bin");
    pub const PSInnerShadow: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSInnerShadow.ps.bin");
    pub const PSLens: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSLens.ps.bin");
}

/// NV12 纹理的像素着色器变体表（15 个：`PSMainNv12` + 14 个混合模式）。
///
/// 与 [`PS_VARIANTS`] 的区别只在图像分支多一次 YUV→RGB（BT.601 limited range），
/// 矩形 / 字形 / 多边形走的是同一份 `ShadeSource` 代码，行为逐值不变。
/// 这些字节码由 `shaders/hlsl/zephyra_nv12.hlsl` 打开 `ZEPHYRA_NV12` 宏后用 fxc
/// 编译生成；默认 `zephyra.hlsl` 编出的那 25 个入口**一字未改**。
pub const PS_NV12_VARIANTS: [(&str, &[u8]); 15] = [
    (
        "PSMainNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSMainNv12.ps.bin"),
    ),
    (
        "PSOverlayNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSOverlayNv12.ps.bin"),
    ),
    (
        "PSDarkenNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSDarkenNv12.ps.bin"),
    ),
    (
        "PSLightenNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSLightenNv12.ps.bin"),
    ),
    (
        "PSColorDodgeNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSColorDodgeNv12.ps.bin"),
    ),
    (
        "PSColorBurnNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSColorBurnNv12.ps.bin"),
    ),
    (
        "PSHardLightNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSHardLightNv12.ps.bin"),
    ),
    (
        "PSSoftLightNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSSoftLightNv12.ps.bin"),
    ),
    (
        "PSDifferenceNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSDifferenceNv12.ps.bin"),
    ),
    (
        "PSExclusionNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSExclusionNv12.ps.bin"),
    ),
    (
        "PSMultiplyNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSMultiplyNv12.ps.bin"),
    ),
    (
        "PSHueNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSHueNv12.ps.bin"),
    ),
    (
        "PSSaturationNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSSaturationNv12.ps.bin"),
    ),
    (
        "PSColorNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSColorNv12.ps.bin"),
    ),
    (
        "PSLuminosityNv12",
        include_bytes!("../shaders/dxbc/zephyra.PSLuminosityNv12.ps.bin"),
    ),
];

/// 具名 NV12 变体常量，与 [`ps`] 一一对应（只含主路径 + 14 个混合）。
#[allow(non_upper_case_globals)]
pub mod ps_nv12 {
    pub const PSMainNv12: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSMainNv12.ps.bin");
    pub const PSOverlayNv12: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSOverlayNv12.ps.bin");
    pub const PSDarkenNv12: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSDarkenNv12.ps.bin");
    pub const PSLightenNv12: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSLightenNv12.ps.bin");
    pub const PSColorDodgeNv12: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSColorDodgeNv12.ps.bin");
    pub const PSColorBurnNv12: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSColorBurnNv12.ps.bin");
    pub const PSHardLightNv12: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSHardLightNv12.ps.bin");
    pub const PSSoftLightNv12: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSSoftLightNv12.ps.bin");
    pub const PSDifferenceNv12: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSDifferenceNv12.ps.bin");
    pub const PSExclusionNv12: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSExclusionNv12.ps.bin");
    pub const PSMultiplyNv12: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSMultiplyNv12.ps.bin");
    pub const PSHueNv12: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSHueNv12.ps.bin");
    pub const PSSaturationNv12: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSSaturationNv12.ps.bin");
    pub const PSColorNv12: &[u8] = include_bytes!("../shaders/dxbc/zephyra.PSColorNv12.ps.bin");
    pub const PSLuminosityNv12: &[u8] =
        include_bytes!("../shaders/dxbc/zephyra.PSLuminosityNv12.ps.bin");
}

/// 按 `BlendMode` 的下标取 NV12 变体的字节码。
///
/// `0..=14`（系数可表达模式）都走 `PSMainNv12`，与宿主端「`None` ⇒ `ps[0]`」
/// 的规则对称；`15..=28` 与 `ps_for_blend_mode` 的 `Some(k)` 一一对应。
/// 非 NV12 纹理请用宿主自己的 `ps_for_blend_mode` + [`ps`] 表 —— 那才是 RGBA 路径。
pub const fn nv12_ps_for_blend_mode(i: usize) -> Option<&'static [u8]> {
    match i {
        0..=14 => Some(ps_nv12::PSMainNv12),
        15 => Some(ps_nv12::PSOverlayNv12),
        16 => Some(ps_nv12::PSDarkenNv12),
        17 => Some(ps_nv12::PSLightenNv12),
        18 => Some(ps_nv12::PSColorDodgeNv12),
        19 => Some(ps_nv12::PSColorBurnNv12),
        20 => Some(ps_nv12::PSHardLightNv12),
        21 => Some(ps_nv12::PSSoftLightNv12),
        22 => Some(ps_nv12::PSDifferenceNv12),
        23 => Some(ps_nv12::PSExclusionNv12),
        24 => Some(ps_nv12::PSMultiplyNv12),
        25 => Some(ps_nv12::PSHueNv12),
        26 => Some(ps_nv12::PSSaturationNv12),
        27 => Some(ps_nv12::PSColorNv12),
        28 => Some(ps_nv12::PSLuminosityNv12),
        _ => None,
    }
}

/// 着色器资产目录（供同步门禁在磁盘上读源、重编比对）。
pub const SHADER_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/shaders");

// ── WP2：内容寻址的管线缓存键与有界 LRU 存储 ────────────────────────────
//
// 借鉴 Chromium `ProgramCache`（`program_cache.h:33-49`、`:80-149`、`:158` 的
// `Trim`）与 `GrShaderCache`（`gr_shader_cache.h:94-149`）的**算法**：键是稳定
// 序列化 + 64 位非加密摘要，存储有硬容量并按 LRU 淘汰，带命中/未命中/淘汰计数，
// 以及可选的字节序列化钩子。刻意不做：SHA-1 的安全属性、磁盘 I/O（B12）、
// 进程级可变全局状态。本段全部是纯函数与实例方法，`forbid(unsafe_code)` 覆盖。
// 现有预编译 DXBC 常量与导出 API 一字未改；HLSL/WGSL/`.bin` 也不在本段范围。

/// 着色器阶段。显式字节编码保证序列化跨运行、跨平台稳定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum ShaderStage {
    /// 顶点阶段（`VSMain`）。
    Vertex = 0,
    /// 片元/像素阶段（各 `PS*` 入口）。
    Fragment = 1,
    /// 计算阶段（保留给未来后端）。
    Compute = 2,
}

impl ShaderStage {
    /// 稳定的单字节编码，不依赖枚举内存布局。
    pub const fn code(self) -> u8 {
        match self {
            Self::Vertex => 0,
            Self::Fragment => 1,
            Self::Compute => 2,
        }
    }

    /// 从单字节编码还原；未知编码返回 `None`。
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Vertex),
            1 => Some(Self::Fragment),
            2 => Some(Self::Compute),
            _ => None,
        }
    }
}

/// 管线 / PSO 缓存键：六个维度共同决定一份编译产物能否复用。
///
/// 字段对应 WP2 规格的「后端 id、阶段/入口、目标格式、混合模式、采样数、
/// 设备/驱动指纹」。所有字段都进入 [`PipelineCacheKey::serialize`]，因此任一维
/// 变化都会改变 [`PipelineCacheKey::content_hash`]。这里用 FNV-1a 而非 SHA-1：
/// 我们只需要抗碰撞的**分桶**能力，不需要安全属性，且必须零新依赖。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PipelineCacheKey {
    /// 后端标识（D3D11 / D3D12 / Vulkan 由宿主分配稳定编号）。
    pub backend_id: u16,
    /// 着色器阶段。
    pub stage: ShaderStage,
    /// 入口名（HLSL `PSMain` 等），按 UTF-8 原样参与序列化。
    pub entry: String,
    /// 渲染目标格式（DXGI / VkFormat 的后端稳定编号）。
    pub target_format: u32,
    /// 混合模式下标（与 `ps` / `PS_VARIANTS` 的约定一致）。
    pub blend_mode: u16,
    /// MSAA 采样数。
    pub sample_count: u8,
    /// 设备/驱动指纹（驱动版本、设备 id 的后端稳定摘要）。
    pub device_fingerprint: u64,
}

impl PipelineCacheKey {
    /// 从六个维度构造键。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        backend_id: u16,
        stage: ShaderStage,
        entry: impl Into<String>,
        target_format: u32,
        blend_mode: u16,
        sample_count: u8,
        device_fingerprint: u64,
    ) -> Self {
        Self {
            backend_id,
            stage,
            entry: entry.into(),
            target_format,
            blend_mode,
            sample_count,
            device_fingerprint,
        }
    }

    /// 稳定字节序列化：版本字节 + 小端定长字段 + 长度前缀的入口名。
    ///
    /// 不用 `to_ne_bytes`/`memcpy` 之类的平台相关表示，确保同一逻辑输入在
    /// 任何运行、任何架构上都产出逐字节相同的串（Chrome 用 SHA-1 摘要源串，
    /// 我们只需确定性摘要）。
    pub fn serialize(&self) -> Vec<u8> {
        const VERSION: u8 = 1;
        let entry = self.entry.as_bytes();
        let entry_len = u32::try_from(entry.len()).unwrap_or(u32::MAX);
        let mut out = Vec::with_capacity(1 + 2 + 1 + 4 + entry.len() + 4 + 2 + 1 + 8);
        out.push(VERSION);
        out.extend_from_slice(&self.backend_id.to_le_bytes());
        out.push(self.stage.code());
        out.extend_from_slice(&entry_len.to_le_bytes());
        out.extend_from_slice(entry);
        out.extend_from_slice(&self.target_format.to_le_bytes());
        out.extend_from_slice(&self.blend_mode.to_le_bytes());
        out.push(self.sample_count);
        out.extend_from_slice(&self.device_fingerprint.to_le_bytes());
        out
    }

    /// 从 [`PipelineCacheKey::serialize`] 的字节串还原；任何损坏都返回 `None`。
    pub fn deserialize(bytes: &[u8]) -> Option<Self> {
        let mut at = 0;
        if bytes.first()? != &1 {
            return None;
        }
        at += 1;
        let backend_id = read_u16(bytes, &mut at)?;
        let stage = ShaderStage::from_code(*bytes.get(at)?)?;
        at += 1;
        let entry_len = usize::try_from(read_u32(bytes, &mut at)?).ok()?;
        let entry_bytes = bytes.get(at..)?.get(..entry_len)?;
        at += entry_len;
        let entry = String::from_utf8(entry_bytes.to_vec()).ok()?;
        let target_format = read_u32(bytes, &mut at)?;
        let blend_mode = read_u16(bytes, &mut at)?;
        let sample_count = *bytes.get(at)?;
        at += 1;
        let device_fingerprint = read_u64(bytes, &mut at)?;
        if at != bytes.len() {
            return None;
        }
        Some(Self {
            backend_id,
            stage,
            entry,
            target_format,
            blend_mode,
            sample_count,
            device_fingerprint,
        })
    }

    /// 序列化字节的 FNV-1a 64 位摘要（同输入必同值，跨运行稳定）。
    pub fn content_hash(&self) -> u64 {
        fnv1a64(&self.serialize())
    }
}

/// FNV-1a 64 位非加密哈希：纯 Rust、确定性、零依赖。
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

fn read_u16(bytes: &[u8], at: &mut usize) -> Option<u16> {
    let raw = bytes.get(*at..)?.get(..2)?;
    *at += 2;
    Some(u16::from_le_bytes([raw[0], raw[1]]))
}

fn read_u32(bytes: &[u8], at: &mut usize) -> Option<u32> {
    let raw = bytes.get(*at..)?.get(..4)?;
    *at += 4;
    Some(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn read_u64(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let raw = bytes.get(*at..)?.get(..8)?;
    *at += 8;
    Some(u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]))
}

/// 可持久化键的契约：让 [`CacheStore::serialize`] 不绑定具体键类型。
pub trait PipelineKey: Sized {
    /// 键 → 字节。
    fn key_to_bytes(&self) -> Vec<u8>;
    /// 字节 → 键；损坏返回 `None`。
    fn key_from_bytes(bytes: &[u8]) -> Option<Self>;
}

impl PipelineKey for PipelineCacheKey {
    fn key_to_bytes(&self) -> Vec<u8> {
        self.serialize()
    }

    fn key_from_bytes(bytes: &[u8]) -> Option<Self> {
        Self::deserialize(bytes)
    }
}

/// 缓存值的字节计量契约：字节预算按实现报告的大小累加。
pub trait CacheValue {
    /// 本值占用的字节数。
    fn byte_len(&self) -> usize;
}

impl CacheValue for Vec<u8> {
    fn byte_len(&self) -> usize {
        self.len()
    }
}

impl CacheValue for &[u8] {
    fn byte_len(&self) -> usize {
        self.len()
    }
}

impl CacheValue for String {
    fn byte_len(&self) -> usize {
        self.len()
    }
}

/// 可持久化值的契约：默认实现关闭，`Vec<u8>` 等简单值可直接落盘。
pub trait PersistentValue: CacheValue {
    /// 值 → 字节。
    fn encode(&self) -> Vec<u8>;
    /// 字节 → 值；损坏返回 `None`。
    fn decode(bytes: &[u8]) -> Option<Self>
    where
        Self: Sized;
}

impl PersistentValue for Vec<u8> {
    fn encode(&self) -> Vec<u8> {
        self.clone()
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        Some(bytes.to_vec())
    }
}

/// 本地镜像 WP1 `PerfTier::cache_budget()`（`capability.rs:527-550`）的数值。
///
/// 刻意**不**依赖 `zephyra-render-ext`：vector 仓库只允许 Cargo.toml 已声明的
/// 纯 Rust 依赖。WP1 改数值时这里需要同步，并由
/// `budget_constants_match_wp1_mirror` 测试钉住。
pub mod budget {
    /// Low 档 PSO 条目上限（对应 `pso_cache_entries: 32`）。
    pub const PSO_ENTRIES_LOW: usize = 32;
    /// Medium 档 PSO 条目上限（对应 `pso_cache_entries: 128`）。
    pub const PSO_ENTRIES_MEDIUM: usize = 128;
    /// High 档 PSO 条目上限（对应 `pso_cache_entries: 512`）。
    pub const PSO_ENTRIES_HIGH: usize = 512;
    /// Low 档资源字节预算（对应 `resource_cache_bytes: 16 MiB`）。
    pub const RESOURCE_BYTES_LOW: u64 = 16 * 1024 * 1024;
    /// Medium 档资源字节预算（对应 `resource_cache_bytes: 64 MiB`）。
    pub const RESOURCE_BYTES_MEDIUM: u64 = 64 * 1024 * 1024;
    /// High 档资源字节预算（对应 `resource_cache_bytes: 256 MiB`）。
    pub const RESOURCE_BYTES_HIGH: u64 = 256 * 1024 * 1024;
    /// 未接到 `PerfTier` 决策时的默认条目上限（Medium）。
    pub const DEFAULT_PSO_ENTRIES: usize = PSO_ENTRIES_MEDIUM;
    /// 未接到 `PerfTier` 决策时的默认字节预算（Medium）。
    pub const DEFAULT_RESOURCE_BYTES: u64 = RESOURCE_BYTES_MEDIUM;
}

/// 运行期计数：命中/未命中/插入/淘汰都是累加的 `u64`，不会回绕到负数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// `get`/`peek` 之外（`get` 专用）的查询次数。
    pub lookups: u64,
    /// 命中的查询次数。
    pub hits: u64,
    /// 未命中的查询次数。
    pub misses: u64,
    /// 新增条目次数（覆盖更新不计）。
    pub insertions: u64,
    /// 因容量/字节预算被淘汰的条目数。
    pub evictions: u64,
}

#[derive(Debug, Clone)]
struct CacheEntry<K, V> {
    key: K,
    value: V,
    bytes: u64,
}

/// 有界缓存：条目硬上限 + 字节软上限，LRU 淘汰，附运行期计数。
///
/// 条目按 MRU→LRU 顺序存放（下标 0 最近使用）；命中即移到队首，淘汰从队尾。
/// `u64::MAX` 的 `byte_capacity` 表示「字节不受限」，条目上限仍始终生效。
/// 所有状态都在实例里，没有全局可变状态。
#[derive(Debug, Clone)]
pub struct CacheStore<K, V> {
    entries: Vec<CacheEntry<K, V>>,
    capacity: usize,
    byte_capacity: u64,
    total_bytes: u64,
    stats: CacheStats,
}

impl<K, V: CacheValue> CacheStore<K, V> {
    /// 构造一个 bounded 存储；`byte_capacity == u64::MAX` 表示只按条目数限制。
    pub fn new(capacity: usize, byte_capacity: u64) -> Self {
        Self {
            entries: Vec::new(),
            capacity,
            byte_capacity,
            total_bytes: 0,
            stats: CacheStats::default(),
        }
    }

    /// 只按条目数限制的便捷构造。
    pub fn with_entry_capacity(capacity: usize) -> Self {
        Self::new(capacity, u64::MAX)
    }

    /// 当前条目硬上限。
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// 当前字节上限（`u64::MAX` 表示不限字节）。
    pub fn byte_capacity(&self) -> u64 {
        self.byte_capacity
    }

    /// 当前条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 所有条目 `CacheValue::byte_len()` 之和。
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// 运行期计数快照。
    pub fn stats(&self) -> CacheStats {
        self.stats
    }

    /// 查询并刷新 LRU 顺序；命中计数 / 未命中计数都在这里累加。
    pub fn get(&mut self, key: &K) -> Option<&V>
    where
        K: PartialEq,
    {
        self.stats.lookups += 1;
        let Some(index) = self.entries.iter().position(|e| &e.key == key) else {
            self.stats.misses += 1;
            return None;
        };
        self.stats.hits += 1;
        let entry = self.entries.remove(index);
        self.entries.insert(0, entry);
        Some(&self.entries[0].value)
    }

    /// 只读查询，**不**刷新 LRU、也不动计数（与字形图集的 `touch` 纪律一致）。
    pub fn peek(&self, key: &K) -> Option<&V>
    where
        K: PartialEq,
    {
        self.entries
            .iter()
            .find(|e| &e.key == key)
            .map(|e| &e.value)
    }

    /// 插入或覆盖；返回被覆盖的旧值（新插入返回 `None`）。
    ///
    /// 覆盖既有键不计入 `insertions`，因此 `evictions <= insertions` 恒成立。
    pub fn insert(&mut self, key: K, value: V) -> Option<V>
    where
        K: PartialEq,
    {
        let bytes = u64::try_from(value.byte_len()).unwrap_or(u64::MAX);
        if let Some(index) = self.entries.iter().position(|e| e.key == key) {
            let old_bytes = self.entries[index].bytes;
            let old = std::mem::replace(&mut self.entries[index].value, value);
            self.entries[index].bytes = bytes;
            self.total_bytes = self
                .total_bytes
                .saturating_sub(old_bytes)
                .saturating_add(bytes);
            let entry = self.entries.remove(index);
            self.entries.insert(0, entry);
            self.enforce_limits();
            Some(old)
        } else {
            self.stats.insertions += 1;
            self.entries.insert(0, CacheEntry { key, value, bytes });
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            self.enforce_limits();
            None
        }
    }

    /// Chrome `ProgramCache::Trim` 的条目版：把硬上限压到 `max_entries`，
    /// 淘汰尾部超出条目。返回淘汰数；`max_entries == 0` 即清空并禁用缓存。
    pub fn shrink_to(&mut self, max_entries: usize) -> usize {
        self.capacity = self.capacity.min(max_entries);
        self.enforce_limits()
    }

    /// Chrome `ProgramCache::Trim(size_t limit)` 的字节版：把字节上限压到
    /// `max_bytes`，从 LRU 尾部淘汰直到 `total_bytes() <= max_bytes`。
    pub fn trim_bytes(&mut self, max_bytes: u64) -> usize {
        self.byte_capacity = self.byte_capacity.min(max_bytes);
        self.enforce_limits()
    }

    /// 清空条目但**保留**计数（与 Chrome trim 的观测口径一致）。
    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    fn enforce_limits(&mut self) -> usize {
        let mut evicted = 0usize;
        while self.entries.len() > self.capacity
            || (self.byte_capacity != u64::MAX && self.total_bytes > self.byte_capacity)
        {
            let Some(entry) = self.entries.pop() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            evicted += 1;
        }
        self.stats.evictions += evicted as u64;
        evicted
    }
}

impl<K: PipelineKey, V: PersistentValue> CacheStore<K, V> {
    /// 把当前条目按 MRU→LRU 顺序编码成字节（只提供字节钩子，不做磁盘 I/O）。
    pub fn serialize(&self) -> Vec<u8> {
        const MAGIC: &[u8; 4] = b"ZCPS";
        const VERSION: u16 = 1;
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(self.capacity as u64).to_le_bytes());
        out.extend_from_slice(&self.byte_capacity.to_le_bytes());
        let count = u32::try_from(self.entries.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for entry in &self.entries {
            let key = entry.key.key_to_bytes();
            let value = entry.value.encode();
            let key_len = u32::try_from(key.len()).unwrap_or(u32::MAX);
            let value_len = u32::try_from(value.len()).unwrap_or(u32::MAX);
            out.extend_from_slice(&key_len.to_le_bytes());
            out.extend_from_slice(&key);
            out.extend_from_slice(&value_len.to_le_bytes());
            out.extend_from_slice(&value);
        }
        out
    }

    /// 从 [`CacheStore::serialize`] 的字节串还原条目与顺序。
    ///
    /// 运行期计数不落盘（反序列化后从零开始），与 Chrome 持久缓存「预载键、
    /// 命中计数运行时重建」的口径一致。任何长度/版本/格式错误都返回 `None`。
    pub fn deserialize(bytes: &[u8]) -> Option<Self> {
        let mut at = 0;
        if bytes.get(..4)? != &b"ZCPS"[..] {
            return None;
        }
        at += 4;
        if read_u16(bytes, &mut at)? != 1 {
            return None;
        }
        let capacity = usize::try_from(read_u64(bytes, &mut at)?).ok()?;
        let byte_capacity = read_u64(bytes, &mut at)?;
        let count = usize::try_from(read_u32(bytes, &mut at)?).ok()?;
        let mut store = Self::new(capacity, byte_capacity);
        for _ in 0..count {
            let key_len = usize::try_from(read_u32(bytes, &mut at)?).ok()?;
            let key_bytes = bytes.get(at..)?.get(..key_len)?;
            at += key_len;
            let key = K::key_from_bytes(key_bytes)?;
            let value_len = usize::try_from(read_u32(bytes, &mut at)?).ok()?;
            let value_bytes = bytes.get(at..)?.get(..value_len)?;
            at += value_len;
            let value = V::decode(value_bytes)?;
            let value_byte_len = u64::try_from(value_len).unwrap_or(u64::MAX);
            store.entries.push(CacheEntry {
                key,
                value,
                bytes: value_byte_len,
            });
        }
        if at != bytes.len() {
            return None;
        }
        store.total_bytes = store
            .entries
            .iter()
            .fold(0u64, |sum, e| sum.saturating_add(e.bytes));
        Some(store)
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    fn base_key() -> PipelineCacheKey {
        PipelineCacheKey::new(
            2,
            ShaderStage::Fragment,
            "PSMain",
            28,
            7,
            4,
            0x0102_0304_0506_0708,
        )
    }

    #[test]
    fn key_is_stable_across_runs() {
        let a = base_key();
        let b = base_key();
        assert_eq!(a.serialize(), b.serialize());
        assert_eq!(a.content_hash(), b.content_hash());

        let bytes = a.serialize();
        let restored = PipelineCacheKey::deserialize(&bytes).expect("键往返还原失败");
        assert_eq!(restored, a);
        assert_eq!(restored.serialize(), bytes);
        assert_eq!(restored.content_hash(), a.content_hash());
        assert_eq!(fnv1a64(&bytes), a.content_hash());
    }

    #[test]
    fn key_distinguishes_every_dimension() {
        let base = base_key();
        let base_hash = base.content_hash();
        // 六维规格里「阶段/入口」拆成两个原子项检查，共 7 项。
        let variants = [
            (
                "backend_id",
                PipelineCacheKey::new(
                    3,
                    ShaderStage::Fragment,
                    "PSMain",
                    28,
                    7,
                    4,
                    0x0102_0304_0506_0708,
                ),
            ),
            (
                "stage",
                PipelineCacheKey::new(
                    2,
                    ShaderStage::Vertex,
                    "PSMain",
                    28,
                    7,
                    4,
                    0x0102_0304_0506_0708,
                ),
            ),
            (
                "entry",
                PipelineCacheKey::new(
                    2,
                    ShaderStage::Fragment,
                    "PSOverlay",
                    28,
                    7,
                    4,
                    0x0102_0304_0506_0708,
                ),
            ),
            (
                "target_format",
                PipelineCacheKey::new(
                    2,
                    ShaderStage::Fragment,
                    "PSMain",
                    87,
                    7,
                    4,
                    0x0102_0304_0506_0708,
                ),
            ),
            (
                "blend_mode",
                PipelineCacheKey::new(
                    2,
                    ShaderStage::Fragment,
                    "PSMain",
                    28,
                    8,
                    4,
                    0x0102_0304_0506_0708,
                ),
            ),
            (
                "sample_count",
                PipelineCacheKey::new(
                    2,
                    ShaderStage::Fragment,
                    "PSMain",
                    28,
                    7,
                    1,
                    0x0102_0304_0506_0708,
                ),
            ),
            (
                "device_fingerprint",
                PipelineCacheKey::new(
                    2,
                    ShaderStage::Fragment,
                    "PSMain",
                    28,
                    7,
                    4,
                    0x0102_0304_0506_0709,
                ),
            ),
        ];
        assert_eq!(variants.len(), 7);
        for (name, variant) in variants {
            assert_ne!(variant.content_hash(), base_hash, "{name} 未影响哈希");
            assert_ne!(variant.serialize(), base.serialize(), "{name} 未影响序列化");
        }
    }

    #[test]
    fn lru_evicts_least_recently_used() {
        let mut store: CacheStore<PipelineCacheKey, Vec<u8>> = CacheStore::new(3, u64::MAX);
        let a = PipelineCacheKey::new(1, ShaderStage::Fragment, "A", 0, 0, 1, 0);
        let b = PipelineCacheKey::new(1, ShaderStage::Fragment, "B", 0, 0, 1, 0);
        let c = PipelineCacheKey::new(1, ShaderStage::Fragment, "C", 0, 0, 1, 0);
        let d = PipelineCacheKey::new(1, ShaderStage::Fragment, "D", 0, 0, 1, 0);
        let e = PipelineCacheKey::new(1, ShaderStage::Fragment, "E", 0, 0, 1, 0);
        store.insert(a.clone(), vec![1]);
        store.insert(b.clone(), vec![2]);
        store.insert(c.clone(), vec![3]);
        assert!(store.get(&a).is_some());
        store.insert(d.clone(), vec![4]);
        assert_eq!(store.len(), 3);
        assert!(store.peek(&b).is_none(), "B 应是首个被淘汰的 LRU");
        for key in [&a, &c, &d] {
            assert!(store.peek(key).is_some());
        }
        assert!(store.get(&c).is_some());
        assert!(store.get(&d).is_some());
        store.insert(e.clone(), vec![5]);
        assert_eq!(store.len(), 3);
        assert!(store.peek(&a).is_none(), "A 现在是最久未用");
        for key in [&c, &d, &e] {
            assert!(store.peek(key).is_some());
        }
    }

    #[test]
    fn byte_accounting_matches_sum() {
        let mut store = CacheStore::<u64, Vec<u8>>::new(16, 1024);
        let mut expected = 0u64;
        for i in 0..8u64 {
            let value = vec![i as u8; (i + 1) as usize];
            expected += value.len() as u64;
            store.insert(i, value);
        }
        assert_eq!(store.total_bytes(), expected);
        let sum = (0..8u64)
            .map(|i| u64::try_from(store.peek(&i).map(|v| v.len()).unwrap()).unwrap())
            .sum::<u64>();
        assert_eq!(store.total_bytes(), sum);
    }

    #[test]
    fn shrink_to_releases_exact_excess() {
        let mut store = CacheStore::<u64, Vec<u8>>::with_entry_capacity(5);
        for i in 0..5u64 {
            store.insert(i, vec![0]);
        }
        assert_eq!(store.len(), 5);
        assert_eq!(store.shrink_to(2), 3);
        assert_eq!(store.len(), 2);
        assert_eq!(store.capacity(), 2);
        for i in 0..3u64 {
            assert!(store.peek(&i).is_none(), "{i} 应被淘汰");
        }
        for i in 3..5u64 {
            assert!(store.peek(&i).is_some(), "{i} 应存活");
        }
    }

    #[test]
    fn zero_limit_empties_store() {
        let mut store = CacheStore::<u64, Vec<u8>>::new(8, 1024);
        for i in 0..8u64 {
            store.insert(i, vec![1, 2, 3]);
        }
        assert_eq!(store.total_bytes(), 24);
        assert_eq!(store.shrink_to(0), 8);
        assert!(store.is_empty());
        assert_eq!(store.total_bytes(), 0);
        assert_eq!(store.capacity(), 0);
        // 零预算下新条目也应立刻被淘汰（禁用缓存而非绕过容量）。
        store.insert(99, vec![1]);
        assert!(store.is_empty());
    }

    #[test]
    fn counters_are_monotonic() {
        let mut store = CacheStore::<u64, Vec<u8>>::new(3, 64);
        for i in 0..10u64 {
            store.insert(i, vec![0; 4]);
        }
        for i in 0..20u64 {
            let _ = store.get(&(i % 15));
        }
        let stats = store.stats();
        assert_eq!(stats.hits + stats.misses, stats.lookups);
        assert!(stats.evictions <= stats.insertions);
        assert_eq!(stats.insertions, 10);
        assert_eq!(stats.evictions, 7);
        assert!(stats.hits > 0 && stats.misses > 0);
    }

    #[test]
    fn trim_bytes_evicts_to_byte_budget() {
        let mut store = CacheStore::<u64, Vec<u8>>::new(16, u64::MAX);
        for i in 0..8u64 {
            store.insert(i, vec![7; 10]);
        }
        assert_eq!(store.total_bytes(), 80);
        assert_eq!(store.trim_bytes(25), 6);
        assert_eq!(store.len(), 2);
        assert_eq!(store.total_bytes(), 20);
        // Chrome 的 Trim 不重置观测计数。
        assert_eq!(store.stats().insertions, 8);
        assert_eq!(store.stats().evictions, 6);
    }

    #[test]
    fn store_serialize_deserialize_round_trip() {
        let mut store: CacheStore<PipelineCacheKey, Vec<u8>> = CacheStore::new(4, 256);
        store.insert(base_key(), vec![1, 2, 3]);
        store.insert(
            PipelineCacheKey::new(
                2,
                ShaderStage::Fragment,
                "PSOverlay",
                28,
                8,
                4,
                0x0102_0304_0506_0708,
            ),
            vec![4, 5],
        );
        assert!(store.get(&base_key()).is_some());
        let bytes = store.serialize();
        let restored =
            CacheStore::<PipelineCacheKey, Vec<u8>>::deserialize(&bytes).expect("存储往返还原失败");
        assert_eq!(restored.len(), store.len());
        assert_eq!(restored.capacity(), store.capacity());
        assert_eq!(restored.byte_capacity(), store.byte_capacity());
        assert_eq!(restored.total_bytes(), store.total_bytes());
        assert_eq!(restored.serialize(), bytes);
        let order_before: Vec<PipelineCacheKey> =
            store.entries.iter().map(|e| e.key.clone()).collect();
        let order_after: Vec<PipelineCacheKey> =
            restored.entries.iter().map(|e| e.key.clone()).collect();
        assert_eq!(order_before, order_after);
        assert_eq!(restored.stats(), CacheStats::default());
    }

    #[test]
    fn budget_constants_match_wp1_mirror() {
        assert_eq!(budget::PSO_ENTRIES_LOW, 32);
        assert_eq!(budget::PSO_ENTRIES_MEDIUM, 128);
        assert_eq!(budget::PSO_ENTRIES_HIGH, 512);
        assert_eq!(budget::RESOURCE_BYTES_LOW, 16 * 1024 * 1024);
        assert_eq!(budget::RESOURCE_BYTES_MEDIUM, 64 * 1024 * 1024);
        assert_eq!(budget::RESOURCE_BYTES_HIGH, 256 * 1024 * 1024);
        const {
            assert!(budget::PSO_ENTRIES_LOW < budget::PSO_ENTRIES_MEDIUM);
            assert!(budget::PSO_ENTRIES_MEDIUM < budget::PSO_ENTRIES_HIGH);
        }
    }

    #[test]
    fn peek_does_not_touch_recency() {
        let mut store = CacheStore::<u64, Vec<u8>>::new(2, u64::MAX);
        store.insert(1, vec![1]);
        store.insert(2, vec![2]);
        assert!(store.peek(&1).is_some());
        store.insert(3, vec![3]);
        assert!(store.peek(&1).is_none(), "peek 不应刷新 LRU");
        assert!(store.peek(&2).is_some());
        assert!(store.peek(&3).is_some());
        assert_eq!(store.stats().lookups, 0);
    }
}
