//! Fixed strings, crop rectangles and sample vectors for the directional audit.
//!
//! The crop rectangles come verbatim from `docs/skia-shader/ab_metrics.py:19-31`;
//! the inline test rows are deliberately deterministic so the FIR/LUT stage can be
//! compared byte-for-byte without needing a GPU or a font file.

use super::conditions;

#[derive(Clone, Copy, Debug)]
pub struct Crop {
    pub name: &'static str,
    /// (x, y, width, height) in the 1400x800 MCP screenshot.
    pub rect: (u32, u32, u32, u32),
    pub bg: [u8; 3],
    pub text: [u8; 3],
}

pub const HOME_CROPS: &[Crop] = &[
    Crop {
        name: "top CJK title",
        rect: (4, 6, 150, 40),
        bg: conditions::HEADER_BG_RGB,
        text: conditions::TEXT_RGB,
    },
    Crop {
        name: "Home heading",
        rect: (288, 84, 70, 28),
        bg: conditions::PAGE_BG_RGB,
        text: conditions::TEXT_RGB,
    },
    Crop {
        name: "WinUI Gallery title",
        rect: (288, 170, 220, 28),
        bg: conditions::PAGE_BG_RGB,
        text: conditions::TEXT_RGB,
    },
    Crop {
        name: "card title",
        rect: (300, 272, 160, 22),
        bg: conditions::PAGE_BG_RGB,
        text: conditions::TEXT_RGB,
    },
    Crop {
        name: "card body",
        rect: (300, 297, 220, 20),
        bg: conditions::PAGE_BG_RGB,
        text: conditions::TEXT_RGB,
    },
];

pub const ALLCONTROLS_CROPS: &[Crop] = &[
    Crop {
        name: "AC title",
        rect: (288, 84, 120, 30),
        bg: conditions::PAGE_BG_RGB,
        text: conditions::TEXT_RGB,
    },
    Crop {
        name: "AC subtitle",
        rect: (288, 145, 250, 20),
        bg: conditions::PAGE_BG_RGB,
        text: conditions::TEXT_RGB,
    },
    Crop {
        name: "AC card title",
        rect: (300, 272, 180, 22),
        bg: conditions::PAGE_BG_RGB,
        text: conditions::TEXT_RGB,
    },
    Crop {
        name: "AC card body",
        rect: (300, 294, 220, 28),
        bg: conditions::PAGE_BG_RGB,
        text: conditions::TEXT_RGB,
    },
];

/// Font size pinned by `zephyra-gallery/frontend/shell.zstyle:713-715`
/// (`text.nav-app-title { text-size: 16px; }`). The home hero title uses the
/// `text-title` level; both are <= `SK_MAX_SIZE_FOR_LCDTEXT` (48), so LCD16 is live.
pub const NAV_TITLE_SIZE_PX: f32 = 16.0;
/// The CJK corpus crop is the 15px case from `docs/TEXT_PARITY_R5.md:6`.
pub const CJK_TITLE_SIZE_PX: f32 = 15.0;

/// Deterministic 4x intermediate samples used for byte-level stage tests. The
/// values are chosen to exercise: all-zero (outside a glyph), uniform partial
/// coverage (a stem interior), a hard vertical edge, and a sloped/ramp edge.
pub fn sample_row(kind: SampleRow) -> Vec<u8> {
    const N: usize = 64;
    match kind {
        SampleRow::Empty => vec![0u8; N],
        SampleRow::UniformHalf => vec![128u8; N],
        SampleRow::VerticalEdge => (0..N).map(|i| if i < 24 { 0 } else { 255 }).collect(),
        SampleRow::Ramp => (0..N).map(|i| ((i * 4).min(255)) as u8).collect(),
        SampleRow::SparseStem => (0..N)
            .map(|i| {
                if (16..28).contains(&i) || (40..52).contains(&i) {
                    255
                } else {
                    0
                }
            })
            .collect(),
    }
}

#[derive(Clone, Copy, Debug)]
pub enum SampleRow {
    Empty,
    UniformHalf,
    VerticalEdge,
    Ramp,
    SparseStem,
}

pub const ALL_SAMPLE_ROWS: &[SampleRow] = &[
    SampleRow::Empty,
    SampleRow::UniformHalf,
    SampleRow::VerticalEdge,
    SampleRow::Ramp,
    SampleRow::SparseStem,
];

/// The historical S1 numbers, kept ONLY to show why they are the wrong baseline.
pub struct WrongBaseline {
    pub fringe_pct: f32,
    pub run_mean: f32,
    pub g95: f32,
}

/// `FONT_SMOOTHING_FIX.md:37` and `docs/TEXT_PARITY_R5.md:12` — Edge/ClearType,
/// NotoSansSC-VF wght 700, 15px CJK. NOT Skia, NOT MiSans-Regular.
pub const S1_EDGE_WRONG_BASELINE: WrongBaseline = WrongBaseline {
    fringe_pct: 14.19,
    run_mean: 3.345,
    g95: 0.608,
};

/// Integrator's current ON measurement of the home title (from `tmp/lcd16-metrics.log:3`).
/// Cited for attribution only; the harness re-measures from the real MCP PNG.
pub const CURRENT_ON_TITLE: WrongBaseline = WrongBaseline {
    fringe_pct: 15.07,
    run_mean: 3.097,
    g95: 0.563,
};
