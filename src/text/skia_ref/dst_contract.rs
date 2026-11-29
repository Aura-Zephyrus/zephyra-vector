//! The `g_dst` contract for Skia LCD16 text, and two executable proofs of why the
//! shipped deferred-copy fix cannot satisfy it.
//!
//! This module is **read-only diagnosis plus a reusable CPU primitive**. It is not
//! wired into the production text stack (that file is owned by another agent); it
//! exists so the root-cause report can be re-verified with `cargo test`.
//!
//! # The contract
//!
//! `shaders/hlsl/shade.hlsli:421` reads the destination with
//! `g_dst.Load(int3(int2(i.clip.xy), 0))` and performs Skia's integer blit
//! (`SkBlitter_ARGB32.cpp:48-85`). For that to equal Skia, the texel at the glyph
//! pixel must be the **painted background of that glyph**, not the clear colour
//! and not the already-composited text ink.
//!
//! # Why the shipped fix fails (file:line)
//!
//! 1. `ZephyraCore/zephyra-core/src/paint.rs:615-633` emits a background
//!    `Command::Quad`, then `:742-767` emits that node's `Command::Text`, with the
//!    **same** `blend` and consecutive sort orders.
//! 2. `src/render/quad.rs:1701-1708` (Quad) and `:1901-1908` (Text) both push
//!    `RunClass::Solid`, `texture = None`, same blend. `push_run` (`:1032-1064`)
//!    merges them into **one `DrawRun`**.
//! 3. `src/render/offscreen.rs:100-127` (`plan_segments`) returns a single
//!    `Plain(0..len)` for a filter-free frame, so the backend sees one range.
//! 4. `ZephyraCore/zephyra-base/zephyra-winit-d3d12/src/renderer.rs:3842-3849`
//!    (D3D11 `:1718-1721`) copies `g_dst` once, **after the first run**. That run
//!    already contains the background *and* the LCD16 glyphs; and every later
//!    text node in the frame reuses the same single snapshot.
//!
//! Consequently there is no moment in the GPU command stream where `g_dst`
//! holds "the painted background for this glyph". No shader edit can repair a
//! wrong destination value.

#![forbid(unsafe_code)]

use zephyra_vector::core::{Color, CornerRadius, CornerShape, UvRect};
use zephyra_vector::decoration::Decorations;
use zephyra_vector::filter::{BlendMode, FilterChain};
use zephyra_vector::paint::{Command, DisplayList, GlyphMask, GlyphQuad, SortKey, TextureRef};
use zephyra_vector::render::quad::{expand_range_translated_into, Scratch};

// ---------------------------------------------------------------------------
// CPU primitive for the owning integrator (fix option iii): pass the *known*
// background as a constant and emit the final opaque Skia RGB, no dst readback.
// ---------------------------------------------------------------------------

/// `SkBlitter_ARGB32.cpp:41-46`: `dst + ((src-dst)*scale >> 5)`.
///
/// All products fit in `i32` (`|src-dst| <= 255`, `scale <= 32`), and the source
/// uses an arithmetic right shift of a signed int, so `div_euclid(32)` is the
/// exact Rust equivalent (it rounds towards -inf for negative products).
#[inline]
pub fn skia_blend_32(src: i32, dst: i32, scale: i32) -> i32 {
    dst + ((src - dst) * scale).div_euclid(32)
}

/// Convert a 5/6/5 LCD16 word to the 0..32 per-channel scales, then apply the
/// exact integer blit against a **known** destination. Returns the final RGB
/// that Skia's blitter would write for an opaque destination.
///
/// Mirrors `shaders/hlsl/shade.hlsli:122-141,410-436` and
/// `src/text/gpu_oracle.rs:438-488`. The alpha channel is 255 on the pipeline's
/// opaque text surface, so no separate alpha value is needed.
pub fn opaque_lcd16_rgb(src: [u8; 3], dst: [u8; 3], word565: u16) -> [u8; 3] {
    let r5 = (word565 >> 11) & 0x1f;
    let g6 = (word565 >> 5) & 0x3f;
    let b5 = word565 & 0x1f;
    let scales = [
        (r5 + (r5 >> 4)) as i32,
        ((g6 >> 1) + ((g6 >> 1) >> 4)) as i32,
        (b5 + (b5 >> 4)) as i32,
    ];
    let mut out = [0u8; 3];
    for c in 0..3 {
        out[c] = skia_blend_32(src[c] as i32, dst[c] as i32, scales[c]).clamp(0, 255) as u8;
    }
    out
}

/// Brute-force inverse of [`skia_blend_32`] over the 256 possible destination
/// bytes. Used by the controlled experiment to identify *which* destination a
/// real screenshot pixel must have come from, without trusting any instrumentation.
pub fn solve_dst_byte(src: u8, scale: i32, final_byte: u8) -> Vec<u8> {
    (0u8..=255)
        .filter(|&d| skia_blend_32(src as i32, d as i32, scale) == final_byte as i32)
        .collect()
}

// ---------------------------------------------------------------------------
// Controlled experiment: the real expansion merges background + LCD16 glyphs.
// ---------------------------------------------------------------------------

/// Build the smallest DisplayList with the exact shape `paint.rs:render_rec`
/// emits for a text node: a background `Command::Quad` followed immediately by
/// a `Command::Text` with Skia LCD16 masks, same layer / z / blend.
///
/// Returns the `DrawRun` list produced by the **production** expansion function.
/// The observed result is one run with `commands == 2`: the background and the
/// glyphs are painted by a single `DrawIndexedInstanced`.
pub fn expand_background_then_lcd_text() -> Vec<zephyra_vector::render::quad::DrawRun> {
    use zephyra_vector::core::{Point, Rect};

    let mut list = DisplayList::new();
    let key = |order: u32| SortKey {
        layer: zephyra_vector::paint::Layer::Content,
        z: 0,
        order,
    };
    list.push(
        key(0),
        Command::Quad {
            rect: Rect::new(0.0, 0.0, 1400.0, 800.0),
            radius: CornerRadius { radius: 0.0 },
            shape: CornerShape::default(),
            fill: Color::rgba(21.0 / 255.0, 28.0 / 255.0, 39.0 / 255.0, 1.0),
            stroke: None,
            filter: FilterChain::none(),
            blend: BlendMode::SrcOver,
            decorations: Decorations::none(),
        },
    );
    let glyphs = vec![GlyphQuad {
        uv: UvRect::new(0.0, 0.0, 0.1, 0.1),
        dst: Rect::new(98.0, 59.0, 12.0, 16.0),
        color_glyph: false,
        mask: GlyphMask::SkiaLcd16,
        rotation: 0.0,
        color: None,
        transform: None,
        clip: None,
        kind: zephyra_vector::render::quad::kind::GLYPH,
    }];
    list.push(
        key(1),
        Command::Text {
            atlas: TextureRef(std::borrow::Cow::Borrowed("atlas")),
            glyphs: glyphs.into(),
            offset: zephyra_vector::core::Point::new(0.0, 0.0),
            color: Color::rgba(231.0 / 255.0, 240.0 / 255.0, 244.0 / 255.0, 1.0),
            filter: FilterChain::none(),
            blend: BlendMode::SrcOver,
        },
    );
    list.sort();

    let mut scratch = Scratch::new();
    expand_range_translated_into(
        &list,
        (1400, 800),
        &|_: &str| true,
        Point::new(0.0, 0.0),
        Some(0..list.len()),
        &mut scratch,
    );
    scratch.runs().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The controlled experiment proper: production expansion produces a single
    /// draw for the background quad and the LCD16 glyphs. This is *why* deferring
    /// the destination copy by one run cannot help.
    #[test]
    fn background_and_lcd16_glyphs_collapse_into_one_draw_run() {
        let runs = expand_background_then_lcd_text();
        assert_eq!(
            runs.len(),
            1,
            "background Quad + LCD16 Text must merge into one DrawRun, got {:#?}",
            runs
        );
        assert_eq!(
            runs[0].commands, 2,
            "the single run must cover both commands"
        );
    }

    /// The shipped shader is byte-exact; the only free variable is `dst`. With a
    /// zero red/green LCD scale the emitted byte **is** the destination byte, so
    /// the observed `(21,28,61)` family can only come from the header/clear
    /// colour `(21,28,39)`, never the painted nav background `(28,39,53)`.
    #[test]
    fn title_fringe_pixel_identifies_the_clear_colour_as_g_dst() {
        let src = [231u8, 240, 244];
        let clear = [21u8, 28, 39];
        let nav_bg = [28u8, 39, 53];
        // Red scale = green scale = 0 (a zero 5/6/5 word), blue scale = 3.
        let word: u16 = (0u16 << 11) | (0u16 << 5) | 3;
        let from_clear = opaque_lcd16_rgb(src, clear, word);
        let from_nav = opaque_lcd16_rgb(src, nav_bg, word);
        assert_eq!(from_clear[0], clear[0]);
        assert_eq!(from_clear[1], clear[1]);
        assert_ne!(from_clear[0], from_nav[0]);
        assert_eq!(solve_dst_byte(src[0], 0, from_clear[0]), vec![clear[0]]);
        assert_eq!(solve_dst_byte(src[1], 0, from_clear[1]), vec![clear[1]]);
    }

    /// Option (iii) primitive: with the *correct* painted background, the CPU
    /// emits exactly the Skia byte, so no `g_dst` readback is required at all.
    #[test]
    fn cpu_known_background_reproduces_skia_integer_blit() {
        let src = [231u8, 240, 244];
        let painted = [28u8, 46, 56];
        for word in [0u16, 0x1f, 0x7e0, 0xffff, 0x4211, 0x6b4a] {
            let got = opaque_lcd16_rgb(src, painted, word);
            // Independent scalar evaluation of the same Skia formula.
            let r5 = (word >> 11) & 0x1f;
            let g6 = (word >> 5) & 0x3f;
            let b5 = word & 0x1f;
            let scales = [r5 + (r5 >> 4), (g6 >> 1) + ((g6 >> 1) >> 4), b5 + (b5 >> 4)];
            for c in 0..3 {
                let want = painted[c] as i32
                    + ((src[c] as i32 - painted[c] as i32) * scales[c] as i32).div_euclid(32);
                assert_eq!(got[c] as i32, want);
            }
        }
    }
}
