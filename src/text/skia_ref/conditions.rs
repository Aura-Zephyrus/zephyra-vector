//! Pinned reference conditions, with the exact source lines that pin each one.

/// Font bytes used by the gallery AND by the old "S1" Edge reference.
///
/// The original gallery asset path (`zephyra-gallery/fonts/MiSans-Regular.ttf`) no
/// longer exists in this workspace; the fixture now points at the byte-identical
/// copy vendored into this crate. SHA-256 of these bytes (see `FONT_SHA256`) was
/// verified to match the original at `tmp/text-compare/` and
/// `zephyra-probes/text/text-lab/fonts/` before repointing.
pub const FONT_PATH: &str =
    r"E:\zephyra-workspace\zephyra-vector\tests\fixtures\MiSans-Regular.ttf";
pub const FONT_SHA256: &str = "6AA32DED55E110A95BE10080E0C322F2382681CD581C5CBB24F4FD4CE96FBB08";

/// `SK_GAMMA_EXPONENT = 0.0f` (sRGB), `E:\example\skia\include\core\SkTypes.h:84-86`.
pub const SK_GAMMA_EXPONENT: f32 = 0.0;
/// `SK_GAMMA_CONTRAST = 0.5f`, `E:\example\skia\include\core\SkTypes.h:88-93`.
pub const SK_GAMMA_CONTRAST: f32 = 0.5;

/// Quantized contrast `trunc(0.5*255 + 0.5) = 128`,
/// `E:\example\skia\src\core\SkScalerContext.h:96-102`.
pub const CONTRAST_INTERNAL: u8 = 128;
/// Quantized gamma for exponent 0.0 is 0,
/// `SkScalerContext.h:89-95`, `SkMaskGamma.cpp:60-72`.
pub const GAMMA_INTERNAL: u8 = 0;

/// Default surface flags keep fake-gamma and boost-contrast enabled on a non-linear
/// (sRGB) surface: `SkGlyphRunPainter.cpp:47-55` returns
/// `kFakeGammaAndBoostContrast`, so `SkScalerContext.cpp:1333-1338` does NOT call
/// `ignoreGamma()` / `setContrast(0)`. The surface defaults therefore reach the
/// correcting LUT: gamma 0 (sRGB transfer), contrast 0.5.
pub const FAKE_GAMMA_AND_BOOST_CONTRAST: bool = true;

/// Horizontal RGB LCD geometry. `SkScalerContext.cpp:1173-1180` selects
/// `kLCD16_Format`; `:1268-1271` applies the luminance LUT; `:635-639` builds a
/// 4x horizontal intermediate. `SK_MAX_SIZE_FOR_LCDTEXT = 48` at `:1185-1202`
/// (sizes above that are downgraded to A8, so the reference pins sizes <= 48).
pub const PIXEL_GEOMETRY_RGB_H: bool = true;
pub const LCD_16_FORMAT: bool = true;
pub const SUPERSAMPLE_X: u8 = 4;
pub const SK_MAX_SIZE_FOR_LCDTEXT: f32 = 48.0;

/// Hinting kNone: `SkFont.cpp:148-166` (`setupForAsPaths`) and the spec's O01/O05
/// vector (`SKIA_TEXT_1TO1_SPEC.md:301,318`). Our port encodes it as
/// `gpu_oracle::rounding_spec(true, AxisAlignment::None)` in
/// `src/text/stack.rs:492-495`; the reference uses the same unhinted outline path.
pub const HINTING_NONE: bool = true;

/// Text colour of the A/B crops (`docs/skia-shader/ab_metrics.py:15-17`). Its
/// three 3-bit canonical buckets are all 7 (see `mask::bucket`), which makes the
/// per-channel Skia LUT rows identical to the single luminance bucket used by the
/// current shader — that specific shader shortcut is NOT the source of the gap.
pub const TEXT_RGB: [u8; 3] = [231, 240, 244];
/// Header background of the title crop (`ab_metrics.py:15,20`).
pub const HEADER_BG_RGB: [u8; 3] = [21, 28, 39];
/// Page background of the other crops (`ab_metrics.py:15`).
pub const PAGE_BG_RGB: [u8; 3] = [28, 46, 56];

/// Fixed strings used by the A/B crops. See `vectors.rs` for the full crop table.
pub const STRING_NAV_TITLE: &str = "WinUI Gallery";
pub const STRING_HOME_TITLE: &str = "WinUI Gallery";
pub const STRING_HOME_HEADING: &str = "Home";

/// The historical "S1" reference is NOT Skia. `FONT_SMOOTHING_FIX.md:37` records
/// "Edge wght700", and `docs/TEXT_PARITY_R5.md:12,20-30` proves it was produced by
/// Edge/ClearType using **NotoSansSC-VF.ttf at wght 700**, not this font and not
/// Skia LCD16. Its numbers (fringe 14.19%, runMean 3.345, g95 0.608) are therefore
/// an invalid baseline for judging the Skia port.
pub const S1_REFERENCE_IS_EDGE_NOT_SKIA: bool = true;
pub const S1_FONT: &str = r"E:\zephyra-workspace\zephyra-richtext\assets\fonts\NotoSansSC-VF.ttf";
pub const S1_WEIGHT: u16 = 700;
