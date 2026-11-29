//! Isolated harness for the WAVE 2 PACKAGE G glyph cache / strike cache /
//! atlas / LRU / batching module.
//!
//! `src/text/text_cache.rs` is deliberately NOT declared in `src/text/mod.rs`
//! (forbidden ownership). This integration target compiles it directly so its
//! inline `#[cfg(test)]` vectors run without mutating any lib/module/manifest
//! or shader asset. Run with:
//!
//! ```text
//! cargo test --offline -p zephyra-vector --test text_cache_harness
//! ```

#[path = "../src/text/text_cache.rs"]
mod text_cache;

// ---------------------------------------------------------------------------
// External-consumer surface check
// ---------------------------------------------------------------------------

/// Models `use crate::text::text_cache::*;` from `src/text/stack.rs`: this
/// module sees only the public surface of `text_cache`, including the `pub use`
/// re-exports of the Wave-1 types. `text_cache.rs` already pulls in
/// `coverage_raster.rs` / `gpu_oracle.rs` / `sfnt.rs` by `#[path]`, so a caller
/// needs no sibling module declarations (which would create distinct types).
mod external_consumer {
    // Same import shape as `crate::text::text_cache::*` in `src/text/stack.rs`.
    use crate::text_cache::*;

    #[test]
    fn public_api_is_callable_with_text_cache_star_only() {
        // Mask / MaskMode — re-exported from the private Wave-1 modules.
        let mask = Mask::A8(vec![255u8; 4]);
        assert_eq!(mask_byte_len(&mask), 4);
        assert_eq!(
            normalize_mask_for_rgba8(&mask),
            vec![255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255]
        );

        // AtlasTokenKey -> CacheKey -> AtlasCache::ensure_mask.
        let font = FontIdentity::from_bytes(b"external-consumer-font");
        let token = AtlasTokenKey {
            font_id: font.font_id,
            glyph_id: 42,
            phase_x: 1,
            phase_y: 2,
            mask_mode: MaskMode::LcdRgb,
            px_size: 16,
            hinting: 0,
            contrast_internal: 128,
            gamma_internal: 0,
        };
        let key = CacheKey::new(font, token);
        assert_eq!(key.to_token(font), token);
        let mut atlas = AtlasCache::new(64, 64, 64 * 64 * 4);
        let rect = atlas
            .ensure_mask(key, mask, 2, 2, 0, MaskMode::LcdRgb)
            .expect("mask fits");
        assert_eq!((rect.w, rect.h), (2, 2));
        assert!(atlas.contains(&key));

        // AtlasGeneration is a public return type of AtlasAllocator::generation.
        let generation: &AtlasGeneration = atlas.allocator.generation(MaskMode::LcdRgb);
        assert_eq!(generation.generation, 0);

        // StrikeDescriptor::new(MaskMode, ..) + StrikeCache::find_or_create.
        let desc = StrikeDescriptor::new(
            font,
            16,
            0,
            MaskMode::Coverage,
            [1.0, 0.0, 0.0, 1.0],
            128,
            0,
        );
        let mut strikes = StrikeCache::new();
        assert!(!strikes.find_or_create(desc, 1024, StrikePin::None));
        assert!(strikes.find_or_create(desc, 1024, StrikePin::None));

        // QuadBatch::push with a quad built from the re-exported MaskMode.
        let mut batch = QuadBatch::with_capacity(1);
        batch.push(GlyphQuad::from_atlas(
            (0.0, 0.0),
            (2.0, 2.0),
            rect,
            (64, 64),
            0xFFFF_FFFF,
            MaskMode::LcdRgb,
            generation.generation,
        ));
        assert_eq!(batch.len(), 1);
        assert_ne!(batch.digest_fnv1a64(), 0);

        // rasterize_a8_for_cache: Fixed / GammaTables / FillRule / Mask.
        let square: Vec<Vec<[Fixed; 2]>> = vec![vec![
            [0i64 << 16, 0i64 << 16],
            [2i64 << 16, 0i64 << 16],
            [2i64 << 16, 2i64 << 16],
            [0i64 << 16, 2i64 << 16],
        ]];
        let gamma = GammaTables::linear();
        let raster: Mask =
            rasterize_a8_for_cache(&square, 2, 2, [255, 255, 255], &gamma, FillRule::NonZero);
        assert_eq!(mask_byte_len(&raster), 4);

        // FontRef / GlyphId appear in the public `glyph_extent_px` and
        // `FontIdentity::from_font` signatures as well.
        let mut bytes = vec![0u8; 12];
        bytes[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        let font_ref: FontRef<'_> = FontRef::new(&bytes).expect("minimal sfnt header");
        let gid: GlyphId = 0;
        let extent = glyph_extent_px(&font_ref, gid, 16.0);
        assert!(extent.0 >= 1 && extent.1 >= 1);
        assert_eq!(
            FontIdentity::from_font(&font_ref),
            FontIdentity::from_bytes(&bytes)
        );
    }
}
