#![forbid(unsafe_code)]
// This module is compiled in isolation; its API is wider than any single
// harness uses (the integrator consumes the rest). Mirrors gpu_oracle.rs.
#![allow(dead_code)]
//! Skia-equivalent glyph cache / strike cache / atlas allocator / LRU / batching
//! (WAVE 2 PACKAGE G — spec §1 O01–O67 items that live in the cache/atlas layer).
//!
//! This is a **new, isolated** file. It is intentionally not declared in
//! `mod.rs` / `lib.rs` (forbidden ownership); the integrator owns that one-line
//! hook. It changes no shader, no DXBC, no Wave-1 file and no existing text
//! module. All tests are inline (`#[cfg(test)] mod tests`) and run through
//! `tests/text_cache_harness.rs`.
//!
//! # Wave-1 APIs reused (never duplicated)
//!
//! The three Wave-1 source files are included below by path, so this module
//! consumes their *actual* implementation, not a copy:
//!
//! - `gpu_oracle.rs`: [`AtlasTokenKey`], [`AtlasGeneration`], `hash_fnv1a64`,
//!   `packed_glyph_id`, `sk_relax`, `resolve_padding`, `padded_dimensions`,
//!   [`MaskMode`] (spec §2 P05/P13/P24, §5 V14/V17/V26/V41).
//! - `coverage_raster.rs`: [`Mask`], `generate_a8_mask`, `GammaTables`,
//!   `Fixed`, `FillRule` (spec §2 P07, §5 V01–V13).
//! - `sfnt.rs`: [`FontRef`], `GlyphId` (spec §2 P17/P19, §5 V29–V32).
//!
//! # Skia source anchors (all from `E:\example\skia`, the real sparse checkout)
//!
//! | Concern | Skia source | Here |
//! |---|---|---|
//! | Strike LRU, MRU head, purge tail, byte/count debt `>>2` | `src/core/SkStrikeCache.cpp:40-48,99-123,206-265`; `SkStrikeCache.h:29-37,102-117` | [`StrikeCache`], [`LruCache`] |
//! | Digest 2-bit actions, 256/254 atlas gate, 50%/16.7% load factors | `src/core/SkGlyph.h:304-407`; `SkGlyph.cpp:612-687` | [`GlyphDigest`] |
//! | Descriptor `sk_relax` matrix quantization | `src/core/SkScalerContext.cpp:1162-1170` | [`StrikeDescriptor`] |
//! | Atlas padding / per-format generation / bulk-use token | `src/gpu/ganesh/text/GrAtlasManager.cpp:163-253`; `GlyphData.cpp:188-260`; `TextStrike.cpp:19-45` | [`AtlasAllocator`], [`AtlasCache`], [`GlyphDataBulk`] |
//! | Pre-sized accepted/rejected buffers, one scan per run | `src/core/SkGlyphRunPainter.cpp:219-234` | [`QuadBatch`] |
//! | Direct quad fill + clipped UV delta | `src/gpu/ganesh/text/GlyphData.cpp:59-124` | [`GlyphQuad::clipped`] |
//! | Run merging (same font/positioning) | `src/core/SkTextBlob.cpp:428-486` | [`merge_runs`] |
//! | Device-position guard (NaN-safe) | `src/core/SkDraw_text.cpp:42-51` | [`glyph_position_valid`] |
//! | Deterministic key: font bytes + glyph + phase + mode + size + hinting | `src/core/SkGlyph.h:44-73`; `SkDescriptor.cpp` (S15) | [`FontIdentity`], [`CacheKey`] |
//!
//! # O-item coverage and exact handoffs (§1 / §4.1)
//!
//! Implemented here: O06 (relaxed descriptor key), O07 (digest actions +
//! load factors), O08 (256/254 gate), O09 (strike LRU + debt amortization +
//! pinned protection), O10 (per-strike memory accounting — byte debt, no
//! mutex needed in a single-threaded pure-data crate), O11/O12/O13/O14 at the
//! *descriptor/key* level (mask-mode code + LCD size cap + hinting bit),
//! O35 (pre-sized batch), O38 (position guard), O43 (run merge), O44/O58
//! (batched quads + clipped UV delta), O54/O55/O56/O57 (padding, per-format
//! generation, bulk token, keyed atlas entry), O67 (no-op debug switch).
//!
//! Handoffs (not silently dropped — each names the owning WP/file):
//!
//! - O01–O05 (packed-ID bit layout / rounding / phase *coverage synthesis*):
//!   bit packing and phase quantization are reused from `gpu_oracle.rs`
//!   ([`CacheKey::packed_word`]); the phase→coverage synthesis is WP9
//!   `skia/phase.rs` (V43) — this layer only makes phase part of the key.
//! - O15/O16–O21/O22–O27/O28–O32 (gamma LUT, FIR, BW, path/effect decisions,
//!   filter consistency): Wave-1 `coverage_raster.rs` / `gpu_oracle.rs` and
//!   WP1/WP2/WP11 `skia/{gamma,lcd,blur}.rs`; this layer only stores the
//!   resulting [`Mask`] (see [`rasterize_a8_for_cache`]).
//! - O33/O34/O36/O37/O39–O42/O45 (device props, position rounding, exact-CTM,
//!   transform-mask fallback, blit fast path, LCD alpha/blend, scaler flags):
//!   WP5 `stack.rs` / `paint.rs` / `render/quad.rs` and WP9
//!   `skia/shader_math.rs`; batching here consumes their quads.
//! - O46–O53 (SDF generation fidelity): WP3 `skia/sdf.rs` + `sdf.rs`/`msdf.rs`.
//! - O59–O66 (blur nine-patch, shaping/BiDi/fallback, COLR/CBDT, variable
//!   fonts, SkSL): WP11/WP7/WP6/WP8/WP9 respectively.
//!
//! # Before/after MCP criteria for the integrator (spec §4.1, §5.2)
//!
//! | Metric | Source in this module | Expected change |
//! |---|---|---|
//! | frame quad count | [`QuadBatch::len`] (deterministic digest [`QuadBatch::digest_fnv1a64`]) | unchanged after batching/run-merge; same quads in one batch |
//! | cache hit rate | [`CacheCounters::hit_rate`] on [`StrikeCache`] / [`AtlasCache`] | rises on repaint; steady state no eviction (V19/V20) |
//! | atlas rebuild count | [`CacheCounters::generation_bumps`] and [`AtlasCache::atlas_generation`] | changes only on generation change; one bulk refresh per final chunk (V41) |
//! | strike count stability | [`StrikeCache::cache_count`] | stable across 3 repaints |
//!
//! Capture S6 (scroll past >196 CJK glyphs) and the paint-time probe in
//! `zephyra-probes/text/text-perf` are the A/B surfaces; the pinned pixel
//! gates (V08/V41, S1–S7) must not change.
//!
//! # Note on the per-render shape cache
//!
//! ZephyraCore already owns a `render()`-scoped `ShapeCache`
//! (`ZephyraCore/zephyra-core/src/paint/shape_cache.rs:1-22,60-89`). This
//! module is a different layer (glyph/strike/atlas identity + eviction), and
//! deliberately does **not** duplicate it.

// Reuse Wave-1 implementations by path rather than copying any code.
// Lint suppression is scoped to these foreign, separately-owned modules.
#[allow(dead_code, clippy::all)]
#[path = "coverage_raster.rs"]
mod coverage_raster;
#[allow(dead_code, clippy::all)]
#[path = "gpu_oracle.rs"]
mod gpu_oracle;
#[allow(dead_code, clippy::all)]
#[path = "sfnt.rs"]
mod sfnt;
// New helper (this task): the atlas-independent, byte-bounded raster-result
// tier. It is deliberately a sibling `#[path]` module so the isolated
// `tests/text_cache_harness.rs` compiles it from the same source file.
#[allow(dead_code, clippy::all)]
#[path = "cache/raster_cache.rs"]
mod raster_cache;

pub use self::raster_cache::RasterResultCache;

// Public re-exports of the Wave-1 types that appear in this module's public
// signatures. The owning #[path] modules stay private so no Wave-1 file is
// edited; external consumers can name every parameter/return type through
// `crate::text::text_cache::*` alone (see tests/text_cache_harness.rs).
pub use self::coverage_raster::{FillRule, Fixed, GammaTables, Mask};
pub use self::gpu_oracle::{AtlasGeneration, AtlasTokenKey, MaskMode};
pub use self::sfnt::{FontRef, GlyphId};

use self::coverage_raster::{generate_a8_mask, NUM_TABLES, TABLE_WIDTH};
use self::gpu_oracle::{packed_glyph_id, padded_dimensions, resolve_padding, sk_relax};
use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::sync::OnceLock;

/// `ZEPHYRA_TEXT_CACHE=0` 关闭新增的第二层（图集无关的栅格结果缓存），
/// 便于用同一个二进制做 before/after 对照。默认开启。
pub fn cache_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        !matches!(
            std::env::var("ZEPHYRA_TEXT_CACHE").ok().as_deref(),
            Some("0" | "false" | "off")
        )
    })
}

/// Local inverse of `MaskMode::code()` (the Wave-1 enum has no `from_code`).
/// Only the 0..=5 values emitted by `MaskMode::code()` are meaningful.
fn mask_mode_from_code(code: u8) -> MaskMode {
    match code {
        0 => MaskMode::Coverage,
        1 => MaskMode::Sdf,
        2 => MaskMode::Msdf,
        3 => MaskMode::LcdRgb,
        4 => MaskMode::LcdBgr,
        5 => MaskMode::ColorRgba,
        _ => MaskMode::Coverage,
    }
}

// ===========================================================================
// 0. Deterministic hash primitive (same FNV-1a as Wave-1 `hash_fnv1a64`)
// ===========================================================================

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a over raw bytes, little-endian byte order, cross-build deterministic.
/// Uses the exact same constants as `AtlasTokenKey::hash_fnv1a64` (Wave-1 D).
#[inline]
pub fn fnv1a64_bytes(bytes: &[u8]) -> u64 {
    let mut h = FNV_OFFSET;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[inline]
fn fnv_feed_word(h: &mut u64, word: u64) {
    for b in word.to_le_bytes() {
        *h ^= b as u64;
        *h = h.wrapping_mul(FNV_PRIME);
    }
}

// ===========================================================================
// 1. Identity + deterministic cache key
// ===========================================================================

/// Stable identity of an immutable font's bytes.
///
/// Skia keys a strike by a descriptor checksum (`SkStrikeCache.cpp:339-341`);
/// we key by the FNV-1a of the font bytes, so two different font files can
/// never share a strike even if their glyph IDs coincide.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct FontIdentity {
    /// FNV-1a 64 of the full font byte slice.
    pub hash: u64,
    /// Low 16 bits, used by the reused `AtlasTokenKey::packed_glyph_id`.
    pub font_id: u16,
}

impl FontIdentity {
    /// Hash an immutable font byte slice.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let hash = fnv1a64_bytes(bytes);
        Self {
            hash,
            font_id: (hash & 0xFFFF) as u16,
        }
    }

    /// Derive identity from a Wave-1 [`FontRef`] (reuses `FontRef::data`).
    pub fn from_font(font: &FontRef<'_>) -> Self {
        Self::from_bytes(font.data())
    }
}

/// The full deterministic key demanded by the spec: font bytes hash + glyph
/// id + phase + mask mode + size + hinting flag (plus contrast/gamma, which
/// select the gamma LUT and therefore the mask bytes).
///
/// Built *from* the Wave-1 [`AtlasTokenKey`]; every field mirrors one of its
/// fields, so no identity dimension is invented or omitted here.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct CacheKey {
    pub font_hash: u64,
    pub glyph_id: u16,
    /// 0..3, `SkGlyph` X phase field (bits 0..1).
    pub phase_x: u8,
    /// 0..3, `SkGlyph` Y phase field (bits 18..19).
    pub phase_y: u8,
    /// `MaskMode::code()` — coverage/SDF/MSDF/LCD-RGB/LCD-BGR/colour.
    pub mask_mode: u8,
    pub px_size: u16,
    /// 0 = hint-free (path/canonical size 64); 1 = snapped metrics.
    pub hinting: u8,
    pub contrast_internal: u8,
    pub gamma_internal: u8,
}

impl CacheKey {
    /// Construct from a font identity and the reused Wave-1 token.
    pub fn new(font: FontIdentity, token: AtlasTokenKey) -> Self {
        Self {
            font_hash: font.hash,
            glyph_id: token.glyph_id,
            phase_x: token.phase_x,
            phase_y: token.phase_y,
            mask_mode: token.mask_mode.code(),
            px_size: token.px_size,
            hinting: token.hinting,
            contrast_internal: token.contrast_internal,
            gamma_internal: token.gamma_internal,
        }
    }

    /// Recover the Wave-1 token (identity round-trip).
    pub fn to_token(self, font: FontIdentity) -> AtlasTokenKey {
        AtlasTokenKey {
            font_id: font.font_id,
            glyph_id: self.glyph_id,
            phase_x: self.phase_x,
            phase_y: self.phase_y,
            mask_mode: mask_mode_from_code(self.mask_mode),
            px_size: self.px_size,
            hinting: self.hinting,
            contrast_internal: self.contrast_internal,
            gamma_internal: self.gamma_internal,
        }
    }

    /// The packed `SkPackedGlyphID` word produced by the Wave-1 API.
    pub fn packed_word(self, font: FontIdentity) -> u32 {
        self.to_token(font).packed_glyph_id()
    }

    /// Glyph-id-only extraction, reusing Wave-1 `packed_glyph_id`.
    pub fn packed_glyph_id(self, font: FontIdentity) -> u32 {
        packed_glyph_id(self.packed_word(font))
    }

    /// Deterministic 64-bit digest: font bytes + the Wave-1 token digest.
    /// This *calls* `AtlasTokenKey::hash_fnv1a64` — it does not re-implement it.
    pub fn digest_fnv1a64(self) -> u64 {
        let mut h = self.font_hash;
        fnv_feed_word(
            &mut h,
            self.to_token(FontIdentity {
                hash: 0,
                font_id: 0,
            })
            .hash_fnv1a64(),
        );
        h
    }
}

// ===========================================================================
// 2. Strike descriptor (O06 / O11–O14 at key level)
// ===========================================================================

/// Quantized descriptor. `sk_relax` (`SkScalerContext.cpp:1162-1170`) rounds
/// each matrix component to 1/1024 so tiny transform changes share a strike.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct StrikeDescriptor {
    pub font_hash: u64,
    pub px_size: u16,
    pub hinting: u8,
    /// Resolved mask mode (after the LCD 48 px / geometry cap).
    pub mask_mode: u8,
    /// Relaxed 2x2 matrix, stored as `round(sk_relax(x)*1024)`.
    pub matrix_relaxed: [i32; 4],
    pub contrast_internal: u8,
    pub gamma_internal: u8,
}

impl StrikeDescriptor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        font: FontIdentity,
        px_size: u16,
        hinting: u8,
        mask_mode: MaskMode,
        matrix: [f32; 4],
        contrast_internal: u8,
        gamma_internal: u8,
    ) -> Self {
        let mut matrix_relaxed = [0i32; 4];
        for (slot, &m) in matrix_relaxed.iter_mut().zip(matrix.iter()) {
            *slot = (sk_relax(m) * 1024.0).round() as i32;
        }
        Self {
            font_hash: font.hash,
            px_size,
            hinting,
            mask_mode: mask_mode.code(),
            matrix_relaxed,
            contrast_internal,
            gamma_internal,
        }
    }

    /// Deterministic descriptor checksum (`SkStrikeCache.cpp:339-341`).
    pub fn checksum(self) -> u64 {
        let mut h = self.font_hash;
        fnv_feed_word(&mut h, self.px_size as u64);
        fnv_feed_word(&mut h, self.hinting as u64);
        fnv_feed_word(&mut h, self.mask_mode as u64);
        for &m in self.matrix_relaxed.iter() {
            fnv_feed_word(&mut h, (m as i64) as u64);
        }
        fnv_feed_word(&mut h, self.contrast_internal as u64);
        fnv_feed_word(&mut h, self.gamma_internal as u64);
        h
    }
}

// ===========================================================================
// 3. Generic safe LRU with MRU head / LRU tail (O09 mechanism)
// ===========================================================================

#[derive(Debug)]
struct LruNode<K, V> {
    key: Option<K>,
    value: Option<V>,
    prev: Option<usize>,
    next: Option<usize>,
}

/// Indexed intrusive doubly-linked list (safe Rust: indices, never pointers).
///
/// `internalFindStrikeOrNull` fast-paths on the head and relinks a hit to the
/// head (`SkStrikeCache.cpp:99-123`); purge walks from the tail
/// (`SkStrikeCache.cpp:240-253`). Both are reproduced exactly.
#[derive(Debug)]
pub struct LruCache<K, V>
where
    K: Eq + Hash + Clone,
{
    nodes: Vec<LruNode<K, V>>,
    lookup: HashMap<K, usize>,
    head: Option<usize>,
    tail: Option<usize>,
    free: Vec<usize>,
}

impl<K, V> Default for LruCache<K, V>
where
    K: Eq + Hash + Clone,
{
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> LruCache<K, V>
where
    K: Eq + Hash + Clone,
{
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            lookup: HashMap::new(),
            head: None,
            tail: None,
            free: Vec::new(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.lookup.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.lookup.is_empty()
    }

    #[inline]
    pub fn contains_key(&self, key: &K) -> bool {
        self.lookup.contains_key(key)
    }

    #[inline]
    pub fn mru_key(&self) -> Option<&K> {
        self.head.and_then(|i| self.nodes[i].key.as_ref())
    }

    /// "Does the head match?" — Skia's first fast-path check.
    #[inline]
    pub fn is_mru(&self, key: &K) -> bool {
        self.mru_key() == Some(key)
    }

    /// Lookup without changing recency.
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.lookup
            .get(key)
            .and_then(|&i| self.nodes[i].value.as_ref())
    }

    pub fn peek_mut(&mut self, key: &K) -> Option<&mut V> {
        let i = *self.lookup.get(key)?;
        self.nodes[i].value.as_mut()
    }

    /// Relink a hit to the MRU head (returns false on miss).
    pub fn touch(&mut self, key: &K) -> bool {
        let Some(&i) = self.lookup.get(key) else {
            return false;
        };
        if self.head == Some(i) {
            return true;
        }
        self.unlink(i);
        self.link_head(i);
        true
    }

    /// Lookup **and** touch; the standard Skia `internalFind` behaviour.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        if !self.touch(key) {
            return None;
        }
        let i = *self.lookup.get(key)?;
        self.nodes[i].value.as_ref()
    }

    /// Insert or replace at MRU head; returns the replaced value, if any.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        if let Some(&i) = self.lookup.get(&key) {
            let old = self.nodes[i].value.replace(value);
            if self.head != Some(i) {
                self.unlink(i);
                self.link_head(i);
            }
            return old;
        }
        let i = match self.free.pop() {
            Some(i) => i,
            None => {
                let i = self.nodes.len();
                self.nodes.push(LruNode {
                    key: None,
                    value: None,
                    prev: None,
                    next: None,
                });
                i
            }
        };
        self.nodes[i].key = Some(key.clone());
        self.nodes[i].value = Some(value);
        self.lookup.insert(key, i);
        self.link_head(i);
        None
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        let i = *self.lookup.get(key)?;
        Some(self.unlink_index(i))
    }

    /// Tail (LRU) entry, without removing it.
    pub fn peek_lru(&self) -> Option<(&K, &V)> {
        self.tail
            .and_then(|i| match (&self.nodes[i].key, &self.nodes[i].value) {
                (Some(k), Some(v)) => Some((k, v)),
                _ => None,
            })
    }

    /// Walk from tail to head and remove the first entry accepted by `pred`.
    /// Skia skips pinned strikes during purge instead of stopping at them
    /// (`SkStrikeCache.cpp:242-253`).
    pub fn pop_lru_where<F>(&mut self, mut pred: F) -> Option<(K, V)>
    where
        F: FnMut(&K, &V) -> bool,
    {
        let mut idx = self.tail;
        while let Some(i) = idx {
            let matched = match (&self.nodes[i].key, &self.nodes[i].value) {
                (Some(k), Some(v)) => pred(k, v),
                _ => false,
            };
            if matched {
                self.unlink(i);
                let key = self.nodes[i].key.take().expect("linked node has a key");
                self.lookup.remove(&key);
                let value = self.nodes[i].value.take().expect("linked node has a value");
                self.free.push(i);
                return Some((key, value));
            }
            idx = self.nodes[i].prev;
        }
        None
    }

    pub fn pop_lru(&mut self) -> Option<(K, V)> {
        self.pop_lru_where(|_, _| true)
    }

    /// Keys in MRU→LRU order (deterministic repack order).
    pub fn iter_mru_keys(&self) -> Vec<K> {
        let mut out = Vec::with_capacity(self.len());
        let mut i = self.head;
        while let Some(idx) = i {
            if let Some(k) = &self.nodes[idx].key {
                out.push(k.clone());
            }
            i = self.nodes[idx].next;
        }
        out
    }

    fn unlink(&mut self, i: usize) {
        let p = self.nodes[i].prev;
        let n = self.nodes[i].next;
        if let Some(p) = p {
            self.nodes[p].next = n;
        } else {
            self.head = n;
        }
        if let Some(n) = n {
            self.nodes[n].prev = p;
        } else {
            self.tail = p;
        }
        self.nodes[i].prev = None;
        self.nodes[i].next = None;
    }

    fn link_head(&mut self, i: usize) {
        let old = self.head;
        self.nodes[i].prev = None;
        self.nodes[i].next = old;
        if let Some(old) = old {
            self.nodes[old].prev = Some(i);
        } else {
            self.tail = Some(i);
        }
        self.head = Some(i);
    }

    fn unlink_index(&mut self, i: usize) -> V {
        self.unlink(i);
        let key = self.nodes[i].key.take().expect("linked node has a key");
        self.lookup.remove(&key);
        let value = self.nodes[i].value.take().expect("linked node has a value");
        self.free.push(i);
        value
    }
}

// ===========================================================================
// 4. Counters (before/after MCP metrics)
// ===========================================================================

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct CacheCounters {
    pub lookups: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub generation_bumps: u64,
    pub bulk_refreshes: u64,
}

impl CacheCounters {
    #[inline]
    pub fn hit_rate(&self) -> f64 {
        if self.lookups == 0 {
            0.0
        } else {
            self.hits as f64 / self.lookups as f64
        }
    }
}

// ===========================================================================
// 5. Strike cache (O09 / O10 / V19 / V20)
// ===========================================================================

/// `SkStrikePinner` equivalent: a pinned strike is normally protected; with
/// `check_pinners = true` it is deletable only when `can_delete` is set.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum StrikePin {
    #[default]
    None,
    Pinned {
        can_delete: bool,
    },
}

impl StrikePin {
    #[inline]
    pub fn is_pinned(self) -> bool {
        matches!(self, Self::Pinned { .. })
    }

    #[inline]
    pub fn can_delete(self) -> bool {
        matches!(self, Self::Pinned { can_delete: true })
    }
}

#[derive(Clone, Debug)]
pub struct StrikeValue {
    /// Charged bytes (`SkStrike::fMemoryUsed`).
    pub bytes: usize,
    pub pin: StrikePin,
}

/// Process-level strike cache with MRU-head LRU, byte/count budgets and the
/// "no small purges" debt amortization of `SkStrikeCache::internalPurge`.
pub struct StrikeCache {
    entries: LruCache<StrikeDescriptor, StrikeValue>,
    size_limit: usize,
    count_limit: usize,
    total_bytes: usize,
    pub counters: CacheCounters,
}

impl Default for StrikeCache {
    fn default() -> Self {
        Self::new()
    }
}

impl StrikeCache {
    /// `SK_DEFAULT_FONT_CACHE_COUNT_LIMIT` (`SkStrikeCache.h:31-33`).
    pub const DEFAULT_COUNT_LIMIT: usize = 2048;
    /// `SK_DEFAULT_FONT_CACHE_LIMIT` = 2 MiB (`SkStrikeCache.h:35-37`).
    pub const DEFAULT_SIZE_LIMIT: usize = 2 * 1024 * 1024;

    pub fn new() -> Self {
        Self::with_limits(Self::DEFAULT_SIZE_LIMIT, Self::DEFAULT_COUNT_LIMIT)
    }

    pub fn with_limits(size_limit: usize, count_limit: usize) -> Self {
        Self {
            entries: LruCache::new(),
            size_limit,
            count_limit,
            total_bytes: 0,
            counters: CacheCounters::default(),
        }
    }

    /// Direct insert without the automatic purge, for deterministic
    /// fixed-input vectors that need to observe a specific `internalPurge`
    /// state (Skia's `internalAttachToHead`, `:267-287`).
    pub fn insert_strike(&mut self, desc: StrikeDescriptor, bytes: usize, pin: StrikePin) {
        if !self.entries.contains_key(&desc) {
            self.entries.insert(desc, StrikeValue { bytes, pin });
            self.total_bytes += bytes;
        }
    }

    /// `findStrike` (`SkStrikeCache.cpp:92-97`) — lookup + touch + purge.
    pub fn find(&mut self, desc: &StrikeDescriptor) -> bool {
        self.counters.lookups += 1;
        let hit = self.entries.touch(desc);
        if hit {
            self.counters.hits += 1;
        } else {
            self.counters.misses += 1;
        }
        self.internal_purge(0, false);
        hit
    }

    /// `findOrCreateStrike` (`SkStrikeCache.cpp:40-48`); returns true on hit.
    pub fn find_or_create(&mut self, desc: StrikeDescriptor, bytes: usize, pin: StrikePin) -> bool {
        self.counters.lookups += 1;
        let hit = self.entries.touch(&desc);
        if hit {
            self.counters.hits += 1;
        } else {
            self.counters.misses += 1;
            self.entries.insert(desc, StrikeValue { bytes, pin });
            self.total_bytes += bytes;
        }
        self.internal_purge(0, false);
        hit
    }

    /// 1:1 port of `SkStrikeCache::internalPurge` (`SkStrikeCache.cpp:206-265`).
    /// Returns bytes freed.
    pub fn internal_purge(&mut self, min_bytes: usize, check_pinners: bool) -> usize {
        let pinner_count = self.pinner_count();
        if pinner_count == self.entries.len() && !check_pinners {
            return 0;
        }

        let mut bytes_needed = self
            .total_bytes
            .saturating_sub(self.size_limit)
            .max(min_bytes);
        if bytes_needed > 0 {
            // "no small purges!" — `fTotalMemoryUsed >> 2`.
            bytes_needed = bytes_needed.max(self.total_bytes >> 2);
        }

        let count = self.entries.len();
        let count_needed = if count > self.count_limit {
            (count - self.count_limit).max(count >> 2)
        } else {
            0
        };

        if bytes_needed == 0 && count_needed == 0 {
            return 0;
        }

        let mut bytes_freed = 0usize;
        let mut count_freed = 0usize;
        while bytes_freed < bytes_needed || count_freed < count_needed {
            let victim = self
                .entries
                .pop_lru_where(|_, v| !v.pin.is_pinned() || (check_pinners && v.pin.can_delete()));
            match victim {
                Some((_, v)) => {
                    bytes_freed += v.bytes;
                    count_freed += 1;
                    self.total_bytes -= v.bytes;
                    self.counters.evictions += 1;
                }
                None => break,
            }
        }
        bytes_freed
    }

    /// `setCacheSizeLimit` (`SkStrikeCache.cpp:169-176`).
    pub fn set_size_limit(&mut self, limit: usize) -> usize {
        let prev = self.size_limit;
        self.size_limit = limit;
        self.internal_purge(0, false);
        prev
    }

    /// `setCacheCountLimit` clamps negatives to zero (`:183-194`).
    pub fn set_count_limit(&mut self, limit: i64) -> i64 {
        let new_limit = limit.max(0) as usize;
        let prev = self.count_limit as i64;
        self.count_limit = new_limit;
        self.internal_purge(0, false);
        prev
    }

    #[inline]
    pub fn total_memory_used(&self) -> usize {
        self.total_bytes
    }

    #[inline]
    pub fn cache_count(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn pinner_count(&self) -> usize {
        self.entries
            .iter_mru_keys()
            .iter()
            .filter(|k| self.entries.peek(k).is_some_and(|v| v.pin.is_pinned()))
            .count()
    }

    #[inline]
    pub fn size_limit(&self) -> usize {
        self.size_limit
    }

    #[inline]
    pub fn count_limit(&self) -> usize {
        self.count_limit
    }

    #[inline]
    pub fn contains(&self, desc: &StrikeDescriptor) -> bool {
        self.entries.contains_key(desc)
    }

    /// Keys MRU→LRU, for diagnostics / MCP logging.
    pub fn strikes_mru(&self) -> Vec<StrikeDescriptor> {
        self.entries.iter_mru_keys()
    }
}

// ===========================================================================
// 6. Glyph digest action state machine (O07 / O08 / V21)
// ===========================================================================

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum GlyphAction {
    Unset = 0,
    Accept = 1,
    Reject = 2,
    Drop = 3,
}

// Variant spelling mirrors Skia's `kSDFT` (`SkGlyph.h:316`).
#[allow(clippy::upper_case_acronyms)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ActionType {
    DirectMask = 0,
    DirectMaskCPU = 2,
    Mask = 4,
    SDFT = 6,
    Path = 8,
    Drawable = 10,
}

impl ActionType {
    #[inline]
    pub const fn shift(self) -> u32 {
        self as u32
    }
}

/// `SkGlyphDigest::kSkSideTooBigForAtlas` (`SkGlyph.h:333`).
pub const K_SIDE_TOO_BIG_FOR_ATLAS: u16 = 256;
/// `kSkSideTooBigForAtlas - 2` (`SkGlyph.h:359`, interpolated padding gate).
pub const K_SIDE_TOO_BIG_INTERPOLATED: u16 = 254;

/// Stands in for the three `strike->prepareFor*` probes in
/// `SkGlyph.cpp:653,673,679`; the caller supplies the result of its own
/// path/image feasibility test.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct PrepareFlags {
    pub image: bool,
    pub path: bool,
    pub drawable: bool,
}

/// 2-bit-per-action digest (`SkGlyph.h:326-407`, `SkGlyph.cpp:612-687`).
#[derive(Clone, Debug)]
pub struct GlyphDigest {
    pub packed_id: u32,
    pub index: u32,
    pub is_empty: bool,
    pub mask_format: u8,
    pub width: u16,
    pub height: u16,
    actions: u32,
}

impl GlyphDigest {
    pub fn new(
        packed_id: u32,
        index: u32,
        is_empty: bool,
        mask_format: u8,
        width: u16,
        height: u16,
    ) -> Self {
        // `init_actions`: empty glyphs are kDrop on every route (`SkGlyph.cpp:613-624`).
        let actions = if is_empty {
            let d = GlyphAction::Drop as u32;
            d << ActionType::DirectMask.shift()
                | d << ActionType::DirectMaskCPU.shift()
                | d << ActionType::Mask.shift()
                | d << ActionType::SDFT.shift()
                | d << ActionType::Path.shift()
                | d << ActionType::Drawable.shift()
        } else {
            0
        };
        Self {
            packed_id,
            index,
            is_empty,
            mask_format,
            width,
            height,
            actions,
        }
    }

    #[inline]
    pub fn action_for(&self, action: ActionType) -> GlyphAction {
        match (self.actions >> action.shift()) & 0b11 {
            0 => GlyphAction::Unset,
            1 => GlyphAction::Accept,
            2 => GlyphAction::Reject,
            _ => GlyphAction::Drop,
        }
    }

    #[inline]
    pub fn set_action(&mut self, action: ActionType, value: GlyphAction) {
        debug_assert!(value != GlyphAction::Unset);
        let mask = 0b11u32 << action.shift();
        self.actions &= !mask;
        self.actions |= (value as u32) << action.shift();
    }

    /// `setActionFor` (`SkGlyph.cpp:639-687`). Returns the resolved action.
    pub fn resolve(
        &mut self,
        action: ActionType,
        prepare: PrepareFlags,
        sdf_format_code: u8,
    ) -> GlyphAction {
        let current = self.action_for(action);
        if current != GlyphAction::Unset {
            return current;
        }
        let mut resolved = GlyphAction::Reject;
        match action {
            ActionType::DirectMask => {
                if self.fits_direct() {
                    resolved = GlyphAction::Accept;
                }
            }
            ActionType::DirectMaskCPU => {
                if prepare.image {
                    resolved = GlyphAction::Accept;
                }
            }
            ActionType::Mask => {
                if self.fits_interpolated() {
                    resolved = GlyphAction::Accept;
                }
            }
            ActionType::SDFT => {
                if self.fits_direct() && self.mask_format == sdf_format_code {
                    resolved = GlyphAction::Accept;
                }
            }
            ActionType::Path => {
                if prepare.path {
                    resolved = GlyphAction::Accept;
                }
            }
            ActionType::Drawable => {
                if prepare.drawable {
                    resolved = GlyphAction::Accept;
                }
            }
        }
        self.set_action(action, resolved);
        resolved
    }

    #[inline]
    pub fn max_dimension(&self) -> u16 {
        self.width.max(self.height)
    }

    #[inline]
    pub fn fits_direct(&self) -> bool {
        self.max_dimension() <= K_SIDE_TOO_BIG_FOR_ATLAS
    }

    #[inline]
    pub fn fits_interpolated(&self) -> bool {
        self.max_dimension() <= K_SIDE_TOO_BIG_INTERPOLATED
    }

    /// `SkGlyphDigest::ShouldGrow` (`SkGlyph.h:375-379`, 50% load).
    #[inline]
    pub fn should_grow(count: usize, capacity: usize) -> bool {
        capacity > 0 && 2 * count >= capacity
    }

    /// `SkGlyphDigest::ShouldShrink` (`SkGlyph.h:380-383`, 1/6 load).
    #[inline]
    pub fn should_shrink(count: usize, capacity: usize) -> bool {
        6 * count <= capacity
    }
}

/// Hash table of digests keyed by the packed glyph ID, with Skia's load factor
/// decisions exposed to the owner (the owner decides when to rehash).
#[derive(Default)]
pub struct DigestTable {
    entries: HashMap<u32, GlyphDigest>,
}

impl DigestTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, digest: GlyphDigest) {
        self.entries.insert(digest.packed_id, digest);
    }

    pub fn get(&self, packed_id: u32) -> Option<&GlyphDigest> {
        self.entries.get(&packed_id)
    }

    pub fn get_mut(&mut self, packed_id: u32) -> Option<&mut GlyphDigest> {
        self.entries.get_mut(&packed_id)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn should_grow(&self, capacity: usize) -> bool {
        GlyphDigest::should_grow(self.len(), capacity)
    }

    #[inline]
    pub fn should_shrink(&self, capacity: usize) -> bool {
        GlyphDigest::should_shrink(self.len(), capacity)
    }
}

// ===========================================================================
// 7. Atlas allocation / packing / generation (O08/O44/O54–O57)
// ===========================================================================

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct AtlasRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl AtlasRect {
    /// Normalized `[0,1]` UVs, matching the crate's `UV_EPS = 1e-4` contract.
    pub fn uvs(self, atlas_width: u32, atlas_height: u32) -> [f32; 4] {
        let w = atlas_width.max(1) as f32;
        let h = atlas_height.max(1) as f32;
        [
            self.x as f32 / w,
            self.y as f32 / h,
            (self.x + self.w) as f32 / w,
            (self.y + self.h) as f32 / h,
        ]
    }
}

/// Shelf packer plus one Wave-1 [`AtlasGeneration`] per mask format.
///
/// Skia keeps a generation per `MaskFormat`
/// (`GlyphData.cpp:196`: `atlasManager->atlasGeneration(fResolvedMaskFormat)`);
/// eviction/repack bumps it, which is the only condition under which UVs are
/// recomputed (V41).
#[derive(Debug)]
pub struct AtlasAllocator {
    pub width: u32,
    pub height: u32,
    cursor_x: u32,
    cursor_y: u32,
    shelf_height: u32,
    generations: [AtlasGeneration; 6],
    pub allocations: u64,
}

impl AtlasAllocator {
    pub fn new(width: u32, height: u32) -> Self {
        assert!(width > 0 && height > 0, "atlas must have a positive size");
        Self {
            width,
            height,
            cursor_x: 0,
            cursor_y: 0,
            shelf_height: 0,
            generations: [AtlasGeneration::new(); 6],
            allocations: 0,
        }
    }

    #[inline]
    pub fn generation(&self, mode: MaskMode) -> &AtlasGeneration {
        &self.generations[mode.code() as usize]
    }

    #[inline]
    pub fn generation_mut(&mut self, mode: MaskMode) -> &mut AtlasGeneration {
        &mut self.generations[mode.code() as usize]
    }

    #[inline]
    pub fn atlas_generation(&self, mode: MaskMode) -> u64 {
        self.generation(mode).generation
    }

    /// Eviction / destructive repack: bump the format's generation and reset
    /// the shelf cursor. Mirrors `GrAtlasManager` generation invalidation.
    pub fn bump_generation(&mut self, mode: MaskMode) {
        self.generation_mut(mode).bump_generation();
        self.reset_shelves();
    }

    fn reset_shelves(&mut self) {
        self.cursor_x = 0;
        self.cursor_y = 0;
        self.shelf_height = 0;
    }

    /// Reserve a rect. `None` means "evict then retry" (the caller bumps the
    /// generation and repacks). Padding is resolved by the reused Wave-1
    /// `padded_dimensions` before this call; see [`AtlasCache::ensure_mask`].
    pub fn reserve(&mut self, width: u32, height: u32) -> Option<AtlasRect> {
        if width == 0 || height == 0 || width > self.width || height > self.height {
            return None;
        }
        if self.cursor_x + width > self.width {
            self.cursor_x = 0;
            self.cursor_y += self.shelf_height;
            self.shelf_height = 0;
        }
        if self.cursor_y + height > self.height {
            return None;
        }
        let rect = AtlasRect {
            x: self.cursor_x,
            y: self.cursor_y,
            w: width,
            h: height,
        };
        self.cursor_x += width;
        self.shelf_height = self.shelf_height.max(height);
        self.allocations += 1;
        Some(rect)
    }

    /// Resolve the atlas padding policy (`GrAtlasManager.cpp:189-214`),
    /// reusing the Wave-1 API (V26).
    #[inline]
    pub fn padded_size(width: u32, height: u32, src_padding: u32) -> (u32, u32) {
        padded_dimensions(width, height, src_padding)
    }

    /// `SkGlyphDigest::fitsInAtlasDirect` / `fitsInAtlasInterpolated` (O08).
    #[inline]
    pub fn fits_atlas(width: u32, height: u32, interpolated: bool) -> bool {
        let gate = if interpolated {
            K_SIDE_TOO_BIG_INTERPOLATED as u32
        } else {
            K_SIDE_TOO_BIG_FOR_ATLAS as u32
        };
        width <= gate && height <= gate
    }

    #[inline]
    pub fn resolved_padding(src_padding: u32) -> u32 {
        resolve_padding(src_padding)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CacheError {
    /// Empty masks are never admitted (Skia `kError` at `GrAtlasManager.cpp:168-170`).
    EmptyMask,
    /// Entry is larger than the whole atlas capacity.
    TooLarge,
    /// No shelf space remains after eviction.
    NoSpace,
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyMask => f.write_str("empty glyph mask"),
            Self::TooLarge => f.write_str("glyph exceeds atlas capacity"),
            Self::NoSpace => f.write_str("atlas is full after eviction"),
        }
    }
}

impl std::error::Error for CacheError {}

#[derive(Clone, Debug)]
pub struct AtlasEntry {
    pub rect: AtlasRect,
    pub mask: Mask,
    /// RGBA8 slot cost (`MaskFormatBytesPerPixel`, `GrAtlasManager.cpp:187`).
    pub bytes: usize,
}

/// Byte length of a Wave-1 [`Mask`] (A8 = 1 byte/px, LCD16 = 2 bytes/px).
pub fn mask_byte_len(mask: &Mask) -> usize {
    match mask {
        Mask::A8(v) => v.len(),
        Mask::Lcd16(v) => v.len() * 2,
    }
}

/// Glyph-atlas cache with LRU eviction and generation-token UV stability.
///
/// Two tiers:
///
/// 1. `entries` — atlas-resident masks with a valid rect. Generation bumps
///    repack these.
/// 2. `overflow` — masks whose rect has been invalidated (or never obtained
///    because the shelves are full). The **bytes** are still valid for the
///    same [`CacheKey`], so a later request skips rasterization entirely.
///    Strictly byte-bounded LRU (see [`RasterResultCache`]).
pub struct AtlasCache {
    pub allocator: AtlasAllocator,
    entries: LruCache<CacheKey, AtlasEntry>,
    overflow: RasterResultCache,
    overflow_enabled: bool,
    capacity_bytes: usize,
    total_bytes: usize,
    pub counters: CacheCounters,
}

impl AtlasCache {
    pub fn new(width: u32, height: u32, capacity_bytes: usize) -> Self {
        Self {
            allocator: AtlasAllocator::new(width, height),
            entries: LruCache::new(),
            overflow: RasterResultCache::new(RasterResultCache::DEFAULT_CAPACITY_BYTES),
            overflow_enabled: cache_enabled(),
            capacity_bytes,
            total_bytes: 0,
            counters: CacheCounters::default(),
        }
    }

    /// Construct with an explicit byte cap on the atlas-independent tier.
    pub fn with_overflow_limit(
        width: u32,
        height: u32,
        capacity_bytes: usize,
        overflow_bytes: usize,
    ) -> Self {
        let mut cache = Self::new(width, height, capacity_bytes);
        cache.overflow = RasterResultCache::new(overflow_bytes);
        cache
    }

    /// Read-only view of the second tier (diagnostics / A/B counters).
    #[inline]
    pub fn overflow(&self) -> &RasterResultCache {
        &self.overflow
    }

    /// Invalidate every atlas-independent result on a font/LUT/algorithm
    /// generation change. Returns `true` when the epoch actually changed.
    #[inline]
    pub fn set_epoch(&mut self, epoch: u64) -> bool {
        self.overflow.set_epoch(epoch)
    }

    /// Turn an atlas-resident entry into an atlas-independent one: identical
    /// mask bytes, rect deliberately reset (the old rect belongs to a dead
    /// generation and must never be sampled again).
    fn demote(entry: AtlasEntry) -> AtlasEntry {
        AtlasEntry {
            rect: AtlasRect::default(),
            mask: entry.mask,
            bytes: entry.bytes,
        }
    }

    /// Lookup + touch. On a hit the mask is **not** regenerated
    /// (`stack.rs:697-712` two-pass contract); only recency changes.
    ///
    /// Both tiers are consulted: an atlas-resident entry first, then the
    /// byte-bounded raster-result tier. A second-tier hit still avoids the
    /// full `O(pixels × segments)` rasterization — only the quad's rect is
    /// stale, and callers of `get()` consume `entry.mask` only.
    pub fn get(&mut self, key: &CacheKey) -> Option<&AtlasEntry> {
        self.counters.lookups += 1;
        if self.entries.touch(key) {
            self.counters.hits += 1;
            let i = *self.lookup_index(key)?;
            return self.entries.node_value(i);
        }
        if self.overflow_enabled {
            if let Some(entry) = self.overflow.get(key) {
                self.counters.hits += 1;
                return Some(entry);
            }
        }
        self.counters.misses += 1;
        None
    }

    #[inline]
    fn lookup_index(&self, key: &CacheKey) -> Option<&usize> {
        // Exposed through a tiny helper so `get` can return a borrow of the
        // node value after touching without fighting the borrow checker.
        self.entries.index_of(key)
    }

    pub fn contains(&self, key: &CacheKey) -> bool {
        self.entries.contains_key(key)
    }

    /// Current per-format generation (V41: changes only on rebuild).
    #[inline]
    pub fn atlas_generation(&self, mode: MaskMode) -> u64 {
        self.allocator.atlas_generation(mode)
    }

    /// Insert or refresh an entry. On eviction the generation is bumped **once**
    /// and every surviving entry is repacked, so UVs are stable between
    /// generation changes (P24/V41).
    pub fn ensure_mask(
        &mut self,
        key: CacheKey,
        mask: Mask,
        width: u32,
        height: u32,
        src_padding: u32,
        mode: MaskMode,
    ) -> Result<AtlasRect, CacheError> {
        if mask_byte_len(&mask) == 0 {
            return Err(CacheError::EmptyMask);
        }

        // Fast hit path: no rasterization, no allocation, no generation change.
        if let Some(rect) = self.entries.peek(&key).map(|e| e.rect) {
            self.counters.lookups += 1;
            self.counters.hits += 1;
            self.entries.touch(&key);
            return Ok(rect);
        }
        // Second tier: the mask bytes are still valid even though the rect is
        // not. Do not re-rasterize; return the (default) rect for API shape.
        if self.overflow_enabled && self.overflow.get(&key).is_some() {
            self.counters.lookups += 1;
            self.counters.hits += 1;
            return Ok(AtlasRect::default());
        }
        self.counters.lookups += 1;
        self.counters.misses += 1;

        let (pw, ph) = AtlasAllocator::padded_size(width, height, src_padding);
        let bytes = mask_byte_len(&mask) * 4; // RGBA8 atlas slot
        if bytes > self.capacity_bytes || pw > self.allocator.width || ph > self.allocator.height {
            return Err(CacheError::TooLarge);
        }

        // Debt-amortized eviction (same shape as Skia's "no small purges").
        let mut evicted_any = false;
        let mut need = self.total_bytes + bytes;
        if need > self.capacity_bytes {
            let mut missing = need - self.capacity_bytes;
            missing = missing.max(self.total_bytes >> 2);
            while missing > 0 && !self.entries.is_empty() {
                match self.entries.pop_lru() {
                    Some((victim_key, victim)) => {
                        missing = missing.saturating_sub(victim.bytes);
                        self.total_bytes -= victim.bytes;
                        self.counters.evictions += 1;
                        evicted_any = true;
                        if self.overflow_enabled {
                            self.overflow.insert(victim_key, Self::demote(victim));
                        }
                    }
                    None => break,
                }
            }
        }
        need = self.total_bytes + bytes;
        while need > self.capacity_bytes && !self.entries.is_empty() {
            match self.entries.pop_lru() {
                Some((victim_key, victim)) => {
                    self.total_bytes -= victim.bytes;
                    self.counters.evictions += 1;
                    evicted_any = true;
                    if self.overflow_enabled {
                        self.overflow.insert(victim_key, Self::demote(victim));
                    }
                    need = self.total_bytes + bytes;
                }
                None => break,
            }
        }

        if evicted_any {
            self.allocator.bump_generation(mode);
            self.counters.generation_bumps += 1;
            self.repack();
        }

        let Some(rect) = self.allocator.reserve(pw, ph) else {
            // Shelves full: keep the freshly rasterized bytes anyway. Without
            // this tier the same glyph is re-rasterized on every single frame.
            if self.overflow_enabled {
                self.overflow.insert(
                    key,
                    Self::demote(AtlasEntry {
                        rect: AtlasRect::default(),
                        mask,
                        bytes,
                    }),
                );
            }
            return Err(CacheError::NoSpace);
        };
        self.entries.insert(key, AtlasEntry { rect, mask, bytes });
        self.total_bytes += bytes;
        Ok(rect)
    }

    fn repack(&mut self) {
        let keys = self.entries.iter_mru_keys();
        for key in keys {
            let (w, h) = {
                let entry = self.entries.peek(&key).expect("MRU key is resident");
                (entry.rect.w, entry.rect.h)
            };
            if let Some(rect) = self.allocator.reserve(w, h) {
                if let Some(entry) = self.entries.peek_mut(&key) {
                    entry.rect = rect;
                }
            }
        }
    }

    #[inline]
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[inline]
    pub fn capacity_bytes(&self) -> usize {
        self.capacity_bytes
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// `LruCache` helpers needed by `AtlasCache::get` / `repack`.
impl<K, V> LruCache<K, V>
where
    K: Eq + Hash + Clone,
{
    fn index_of(&self, key: &K) -> Option<&usize> {
        self.lookup.get(key)
    }

    fn node_value(&self, index: usize) -> Option<&V> {
        self.nodes.get(index).and_then(|n| n.value.as_ref())
    }
}

// ===========================================================================
// 8. Atlas generation / bulk-use token (P24 / V41)
// ===========================================================================

/// 1:1 state machine of `GlyphData::regenerateAtlas`
/// (`GlyphData.cpp:188-260`), built on the reused Wave-1 [`AtlasGeneration`].
#[derive(Clone, Debug)]
pub struct GlyphDataBulk {
    generation: AtlasGeneration,
    glyph_count: usize,
    bulk_plots: Vec<u32>,
}

impl GlyphDataBulk {
    pub fn new(glyph_count: usize) -> Self {
        Self {
            generation: AtlasGeneration::new(),
            glyph_count,
            bulk_plots: Vec::new(),
        }
    }

    /// `fAtlasGeneration != gen` test (`GlyphData.cpp:198`). Returns true when
    /// all UVs must be recomputed and the bulk updater must be reset.
    pub fn begin(&mut self, atlas_generation: u64) -> bool {
        if self.generation.generation != atlas_generation {
            self.bulk_plots.clear();
            true
        } else {
            false
        }
    }

    /// Commit a successful full rebuild (`GlyphData.cpp:242-246`).
    pub fn commit_rebuild(&mut self, atlas_generation: u64) {
        self.generation.generation = atlas_generation;
        self.generation.commit_rebuild();
    }

    pub fn add_plot(&mut self, plot: u32) {
        self.bulk_plots.push(plot);
    }

    #[inline]
    pub fn plot_count(&self) -> usize {
        self.bulk_plots.len()
    }

    /// Final chunk with unchanged generation: one bulk token refresh for all
    /// plots (`GlyphData.cpp:249-257`).
    pub fn refresh_bulk_if_final(&mut self, end: usize) -> bool {
        if end == self.glyph_count {
            self.generation.refresh_bulk_token();
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn use_token(&self) -> u64 {
        self.generation.use_token()
    }

    #[inline]
    pub fn needs_rebuild(&self) -> bool {
        self.generation.needs_rebuild()
    }
}

// ===========================================================================
// 9. Batching (O35/O38/O43/O44/O58)
// ===========================================================================

/// One batched glyph quad — the pure-Rust counterpart of
/// `fillDirectNoClipping` (`GlyphData.cpp:59-75`).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GlyphQuad {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
    pub color: u32,
    pub mask_mode: u8,
    pub atlas_generation: u64,
    /// Atlas dimensions, needed for the integer-style clipped UV delta (O58).
    pub atlas_size: (u32, u32),
}

impl GlyphQuad {
    pub fn from_atlas(
        device_left_top: (f32, f32),
        device_size: (f32, f32),
        rect: AtlasRect,
        atlas_size: (u32, u32),
        color: u32,
        mode: MaskMode,
        generation: u64,
    ) -> Self {
        let uv = rect.uvs(atlas_size.0, atlas_size.1);
        Self {
            x0: device_left_top.0,
            y0: device_left_top.1,
            x1: device_left_top.0 + device_size.0,
            y1: device_left_top.1 + device_size.1,
            u0: uv[0],
            v0: uv[1],
            u1: uv[2],
            v1: uv[3],
            color,
            mask_mode: mode.code(),
            atlas_generation: generation,
            atlas_size,
        }
    }

    /// Clipped variant of `fillDirectClipped` (`GlyphData.cpp:84-124`): the UV
    /// delta is the same integer device delta divided by the atlas size, so no
    /// resampling is introduced. Fully clipped quads are dropped.
    pub fn clipped(self, clip: (f32, f32, f32, f32)) -> Option<Self> {
        let x0 = self.x0.max(clip.0);
        let y0 = self.y0.max(clip.1);
        let x1 = self.x1.min(clip.2);
        let y1 = self.y1.min(clip.3);
        if !(x0 < x1 && y0 < y1) {
            return None;
        }
        let mut q = self;
        let aw = q.atlas_size.0.max(1) as f32;
        let ah = q.atlas_size.1.max(1) as f32;
        q.u0 += (x0 - self.x0) / aw;
        q.u1 += (x1 - self.x1) / aw;
        q.v0 += (y0 - self.y0) / ah;
        q.v1 += (y1 - self.y1) / ah;
        q.x0 = x0;
        q.y0 = y0;
        q.x1 = x1;
        q.y1 = y1;
        Some(q)
    }
}

/// Deterministic, pre-sized quad batch (`SkGlyphRunPainter.cpp:219-234`: one
/// `resize(maxGlyphRunSize)` per run, no per-glyph allocation).
#[derive(Debug)]
pub struct QuadBatch {
    quads: Vec<GlyphQuad>,
    capacity: usize,
}

impl QuadBatch {
    pub fn with_capacity(max_glyphs: usize) -> Self {
        Self {
            quads: Vec::with_capacity(max_glyphs),
            capacity: max_glyphs,
        }
    }

    #[inline]
    pub fn push(&mut self, quad: GlyphQuad) {
        self.quads.push(quad);
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.quads.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.quads.is_empty()
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    #[inline]
    pub fn as_slice(&self) -> &[GlyphQuad] {
        &self.quads
    }

    pub fn into_quads(self) -> Vec<GlyphQuad> {
        self.quads
    }

    /// FNV-1a byte digest over every quad's float bit pattern. Two runs with
    /// identical inputs produce the identical digest (batch determinism).
    pub fn digest_fnv1a64(&self) -> u64 {
        let mut h = FNV_OFFSET;
        for q in &self.quads {
            let words: [u64; 13] = [
                q.x0.to_bits() as u64,
                q.y0.to_bits() as u64,
                q.x1.to_bits() as u64,
                q.y1.to_bits() as u64,
                q.u0.to_bits() as u64,
                q.v0.to_bits() as u64,
                q.u1.to_bits() as u64,
                q.v1.to_bits() as u64,
                q.color as u64,
                q.mask_mode as u64,
                q.atlas_generation,
                q.atlas_size.0 as u64,
                q.atlas_size.1 as u64,
            ];
            for w in words {
                fnv_feed_word(&mut h, w);
            }
        }
        h
    }
}

/// `SkTextBlob::GlyphPositioning` (`SkTextBlob.cpp:192-197`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum GlyphPositioning {
    Default = 0,
    Horizontal = 1,
    Full = 2,
    RSXform = 3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextRun {
    pub font_id: u16,
    pub positioning: GlyphPositioning,
    pub offset_y: f32,
    pub glyphs: Vec<u16>,
    pub positions: Vec<[f32; 2]>,
}

impl TextRun {
    /// `SkTextBlobBuilder::mergeRun` eligibility (`SkTextBlob.cpp:428-458`):
    /// same font + positioning; full positioning always merges; horizontal
    /// also requires the same y offset; default and RSXform never merge.
    pub fn can_merge_with(&self, other: &TextRun) -> bool {
        if self.font_id != other.font_id || self.positioning != other.positioning {
            return false;
        }
        match self.positioning {
            GlyphPositioning::Full => true,
            GlyphPositioning::Horizontal => self.offset_y.to_bits() == other.offset_y.to_bits(),
            GlyphPositioning::Default | GlyphPositioning::RSXform => false,
        }
    }

    pub fn merge(&mut self, other: TextRun) {
        self.glyphs.extend_from_slice(&other.glyphs);
        self.positions.extend_from_slice(&other.positions);
    }
}

/// Merge adjacent compatible runs (O43); fewer runs → fewer strikes/draws.
pub fn merge_runs(runs: Vec<TextRun>) -> Vec<TextRun> {
    let mut out: Vec<TextRun> = Vec::with_capacity(runs.len());
    for run in runs {
        if let Some(last) = out.last_mut() {
            if last.can_merge_with(&run) {
                last.merge(run);
                continue;
            }
        }
        out.push(run);
    }
    out
}

/// Bounds used by Skia's `check_glyph_position` (`SkDraw_text.cpp:42-51`):
/// `INT_MAX - (INT16_MAX + UINT16_MAX)` and `INT_MIN - INT16_MIN`.
const GLYPH_POS_HI: f32 = (i32::MAX as i64 - (i16::MAX as i64 + u16::MAX as i64)) as f32;
const GLYPH_POS_LO: f32 = (i32::MIN as i64 - i16::MIN as i64) as f32;

/// NaN-safe device-position guard (O38). The inverted comparisons deliberately
/// treat NaN as invalid, exactly like Skia's `gt`/`lt` lambdas.
#[allow(clippy::neg_cmp_op_on_partial_ord)] // 1:1 with SkDraw_text.cpp:45-46
pub fn glyph_position_valid(pos: [f32; 2]) -> bool {
    let gt = |a: f32, b: f32| !(a <= b);
    let lt = |a: f32, b: f32| !(a >= b);
    !(gt(pos[0], GLYPH_POS_HI)
        || lt(pos[0], GLYPH_POS_LO)
        || gt(pos[1], GLYPH_POS_HI)
        || lt(pos[1], GLYPH_POS_LO))
}

// ===========================================================================
// 10. Mask rasterization reuse (Wave-1 coverage rasterizer)
// ===========================================================================

/// Produce an A8 mask through the Wave-1 `generate_a8_mask` and wrap it in the
/// Wave-1 [`Mask`] enum, so the cache stores exactly the bytes the coverage
/// layer produced (no second rasterizer).
pub fn rasterize_a8_for_cache(
    contours: &[Vec<[Fixed; 2]>],
    width: usize,
    height: usize,
    color: [u8; 3],
    gamma: &GammaTables,
    fill: FillRule,
) -> Mask {
    Mask::A8(generate_a8_mask(
        contours, width, height, color, gamma, fill,
    ))
}

/// Glyph extent in pixels from a Wave-1 [`FontRef`], used to size atlas slots.
pub fn glyph_extent_px(font: &FontRef<'_>, gid: GlyphId, size: f32) -> (u32, u32) {
    let upem = font.units_per_em().unwrap_or(1000) as f32;
    let outline = font.glyph_outline(gid).unwrap_or_default();
    let scale = size / upem.max(1.0);
    let w = ((outline.bbox.x_max - outline.bbox.x_min) * scale)
        .ceil()
        .max(1.0) as u32;
    let h = ((outline.bbox.y_max - outline.bbox.y_min) * scale)
        .ceil()
        .max(1.0) as u32;
    (w, h)
}

/// LUT table count / width from Wave-1 `coverage_raster.rs`, exposed so the
/// integrator can pin the 2048-byte gamma table in the same cache key.
pub const fn gamma_lut_dimensions() -> (usize, usize) {
    (NUM_TABLES, TABLE_WIDTH)
}

// ===========================================================================
// 10b. Atlas upload normalization (O26 / O55)
// ===========================================================================

/// Normalize a Wave-1 [`Mask`] into the RGBA8 slot layout our atlas uses
/// (`GrAtlasManager.cpp:78-161`, O55). A8 coverage goes to the alpha plane
/// (shader mode 0 reads `texel.a`, `shade.hlsli:282`); LCD16 is unpacked with
/// the Wave-1 5-6-5 extractor and upscaled 5→8 bits, alpha using the opaque
/// source `max` rule (`SkBlitter_ARGB32.cpp:115`).
pub fn normalize_mask_for_rgba8(mask: &Mask) -> Vec<u8> {
    match mask {
        Mask::A8(v) => {
            let mut out = Vec::with_capacity(v.len() * 4);
            for &a in v {
                out.extend_from_slice(&[255, 255, 255, a]);
            }
            out
        }
        Mask::Lcd16(v) => {
            let mut out = Vec::with_capacity(v.len() * 4);
            let up5 = |value: u32| -> u8 { (((value << 3) | (value >> 2)) & 0xFF) as u8 };
            for &word in v {
                let [r5, g5, b5] = coverage_raster::unpack_rgb16_to_5bit(word);
                let (r, g, b) = (up5(r5), up5(g5), up5(b5));
                let a = r.max(g).max(b);
                out.extend_from_slice(&[r, g, b, a]);
            }
            out
        }
    }
}

/// Expand a 1-bit BW mask (MSB-first, O26) back to 0/255 A8, using the same
/// bit order as Wave-1 `pack_a8_to_a1` (`SkScalerContext.cpp:534-578`).
pub fn expand_bw_to_a8(bw: &[u8], pixel_count: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixel_count);
    for i in 0..pixel_count {
        let bit = (bw[i / 8] >> (7 - (i % 8))) & 1;
        out.push(if bit != 0 { 255 } else { 0 });
    }
    out
}

/// Pack A8 coverage to BW through Wave-1 `pack_a8_to_a1` (O26 / V13).
pub fn pack_a8_to_bw_for_atlas(a8: &[u8], width: usize, height: usize) -> Vec<u8> {
    coverage_raster::pack_a8_to_a1(a8, width, height, width)
}

// ===========================================================================
// 11. Fixed-input tests (spec §5 vectors + required layer tests)
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn font(bytes: &[u8]) -> FontIdentity {
        FontIdentity::from_bytes(bytes)
    }

    fn token(gid: u16, px: u16, sx: u8, sy: u8, mode: MaskMode) -> AtlasTokenKey {
        AtlasTokenKey {
            font_id: 7,
            glyph_id: gid,
            phase_x: sx,
            phase_y: sy,
            mask_mode: mode,
            px_size: px,
            hinting: 0,
            contrast_internal: 128,
            gamma_internal: 0,
        }
    }

    fn descriptor(id: u32, px: u16) -> StrikeDescriptor {
        StrikeDescriptor {
            font_hash: id as u64,
            px_size: px,
            hinting: 0,
            mask_mode: MaskMode::Coverage.code(),
            matrix_relaxed: [1024, 0, 0, 1024],
            contrast_internal: 128,
            gamma_internal: 0,
        }
    }

    // ---- cache hit / miss -------------------------------------------------

    #[test]
    fn cache_hit_miss_and_hit_rate() {
        let mut lru: LruCache<u32, u32> = LruCache::new();
        assert!(lru.insert(1, 10).is_none());
        assert!(lru.insert(2, 20).is_none());
        let mut counters = CacheCounters::default();
        for key in [1, 2, 3] {
            counters.lookups += 1;
            if lru.get(&key).is_some() {
                counters.hits += 1;
            } else {
                counters.misses += 1;
            }
        }
        assert_eq!((counters.hits, counters.misses), (2, 1));
        assert_eq!(counters.hit_rate(), 2.0 / 3.0);
        assert_eq!(CacheCounters::default().hit_rate(), 0.0);
    }

    #[test]
    fn strike_find_or_create_counts_hits() {
        let mut cache = StrikeCache::new();
        let d = descriptor(1, 16);
        assert!(!cache.find_or_create(d, 100, StrikePin::None));
        assert!(cache.find_or_create(d, 100, StrikePin::None));
        assert_eq!(cache.cache_count(), 1);
        assert_eq!(cache.counters.hits, 1);
        assert_eq!(cache.counters.misses, 1);
        assert!(cache.contains(&d));
    }

    // ---- eviction order ---------------------------------------------------

    #[test]
    fn lru_touch_changes_eviction_order() {
        let mut lru: LruCache<u32, u32> = LruCache::new();
        lru.insert(1, 10);
        lru.insert(2, 20);
        lru.insert(3, 30);
        assert_eq!(lru.mru_key(), Some(&3));
        assert!(lru.touch(&1)); // 1 becomes MRU; 2 is now the tail
        assert_eq!(lru.mru_key(), Some(&1));
        let (key, _) = lru.pop_lru().unwrap();
        assert_eq!(key, 2, "least-recently-used entry must be evicted first");
        assert_eq!(lru.iter_mru_keys(), vec![1, 3]);
    }

    #[test]
    fn v19_strike_byte_purge_no_small_purges() {
        // Insert without the automatic post-insert purge so the vector observes
        // the exact over-budget state (Skia's internalPurge is called by the
        // test directly, not by findOrCreate).
        let mut cache = StrikeCache::with_limits(250, 3);
        for id in 1..=3 {
            cache.insert_strike(descriptor(id, 16), 100, StrikePin::None);
        }
        assert_eq!(cache.cache_count(), 3);
        assert_eq!(cache.total_memory_used(), 300);
        // bytesNeeded = max(50, 300>>2 = 75) = 75 -> one 100-byte strike freed.
        let freed = cache.internal_purge(0, false);
        assert_eq!(freed, 100);
        assert_eq!(cache.cache_count(), 2);
        assert_eq!(cache.total_memory_used(), 200);
        assert_eq!(cache.counters.evictions, 1);
    }

    #[test]
    fn v20_strike_count_purge() {
        let mut cache = StrikeCache::with_limits(usize::MAX, 1);
        for id in 1..=3 {
            cache.insert_strike(descriptor(id, 16), 100, StrikePin::None);
        }
        // countNeeded = max(2, 3>>2 = 0) = 2 -> two tail strikes removed.
        let freed = cache.internal_purge(0, false);
        assert_eq!(freed, 200);
        assert_eq!(cache.cache_count(), 1);
        assert_eq!(
            cache.strikes_mru()[0].font_hash,
            3,
            "newest (MRU) strike survives"
        );
    }

    #[test]
    fn strike_pin_protects_tail_until_check_pinners() {
        let mut cache = StrikeCache::with_limits(usize::MAX, 1);
        cache.insert_strike(descriptor(1, 16), 100, StrikePin::None);
        cache.insert_strike(
            descriptor(2, 16),
            100,
            StrikePin::Pinned { can_delete: true },
        );
        assert_eq!(cache.pinner_count(), 1);
        let freed = cache.internal_purge(0, false);
        assert_eq!(freed, 100, "pinned tail skipped, unpinned head evicted");
        assert_eq!(cache.cache_count(), 1);
        assert!(cache.contains(&descriptor(2, 16)));
        // With checkPinners = true the pinned tail becomes deletable; pass a
        // non-zero min-bytes debt to request the purge explicitly.
        let freed = cache.internal_purge(1, true);
        assert_eq!(freed, 100);
        assert_eq!(cache.cache_count(), 0);
    }

    #[test]
    fn strike_limit_setters_purge() {
        let mut cache = StrikeCache::with_limits(usize::MAX, 10);
        for id in 1..=4 {
            cache.find_or_create(descriptor(id, 16), 100, StrikePin::None);
        }
        assert_eq!(cache.set_size_limit(150), usize::MAX);
        assert!(cache.total_memory_used() <= 150 + (400 >> 2));
        assert_eq!(cache.set_count_limit(-1), 10);
        assert_eq!(cache.count_limit(), 0);
    }

    // ---- digest state machine --------------------------------------------

    #[test]
    fn v21_digest_actions() {
        let empty = GlyphDigest::new(1, 0, true, 0, 0, 0);
        for action in [
            ActionType::DirectMask,
            ActionType::DirectMaskCPU,
            ActionType::Mask,
            ActionType::SDFT,
            ActionType::Path,
            ActionType::Drawable,
        ] {
            assert_eq!(empty.action_for(action), GlyphAction::Drop);
        }

        let mut small = GlyphDigest::new(2, 0, false, 0, 64, 64);
        assert_eq!(
            small.resolve(ActionType::DirectMask, PrepareFlags::default(), 1),
            GlyphAction::Accept
        );
        assert_eq!(
            small.action_for(ActionType::DirectMask),
            GlyphAction::Accept
        );

        // 255 max dimension: direct (<=256) accepts, interpolated (<=254) rejects.
        let mut big = GlyphDigest::new(3, 0, false, 0, 255, 200);
        assert!(big.fits_direct());
        assert!(!big.fits_interpolated());
        assert_eq!(
            big.resolve(ActionType::Mask, PrepareFlags::default(), 1),
            GlyphAction::Reject
        );
        // Second resolution of the same action returns the cached decision.
        assert_eq!(
            big.resolve(ActionType::Mask, PrepareFlags::default(), 1),
            GlyphAction::Reject
        );

        let mut sdf = GlyphDigest::new(4, 0, false, 2, 100, 100);
        assert_eq!(
            sdf.resolve(ActionType::SDFT, PrepareFlags::default(), 2),
            GlyphAction::Accept
        );
        let mut non_sdf = GlyphDigest::new(5, 0, false, 0, 100, 100);
        assert_eq!(
            non_sdf.resolve(ActionType::SDFT, PrepareFlags::default(), 2),
            GlyphAction::Reject
        );
    }

    #[test]
    fn digest_hash_load_factors() {
        assert!(GlyphDigest::should_grow(8, 16)); // 2*8 >= 16
        assert!(!GlyphDigest::should_grow(7, 16));
        assert!(GlyphDigest::should_shrink(2, 16)); // 6*2 <= 16
        assert!(!GlyphDigest::should_shrink(3, 16));
        let mut table = DigestTable::new();
        table.insert(GlyphDigest::new(9, 0, false, 0, 10, 10));
        assert_eq!(table.len(), 1);
        assert!(table.get(9).is_some());
        assert!(table.should_grow(2));
    }

    // ---- deterministic key / phase sensitivity ---------------------------

    #[test]
    fn cache_key_is_deterministic_and_phase_sensitive() {
        let f = font(b"font-A-bytes");
        let k = CacheKey::new(f, token(0x1234, 16, 1, 3, MaskMode::LcdRgb));
        assert_eq!(
            k,
            CacheKey::new(f, token(0x1234, 16, 1, 3, MaskMode::LcdRgb))
        );
        assert_eq!(
            k.to_token(f).hash_fnv1a64(),
            k.to_token(f).hash_fnv1a64(),
            "reused Wave-1 AtlasTokenKey hash must be deterministic"
        );
        assert_eq!(k.digest_fnv1a64(), k.digest_fnv1a64());
        assert_eq!(k.glyph_id, 0x1234);
        assert_eq!(k.mask_mode, MaskMode::LcdRgb.code());
        let mut k2 = k;
        k2.phase_x = 2;
        assert_ne!(k, k2, "phase must change the key");
        assert_ne!(k.digest_fnv1a64(), k2.digest_fnv1a64());
        let mut k3 = k;
        k3.hinting = 1;
        assert_ne!(k, k3, "hinting flag must change the key");
        let mut k4 = k;
        k4.mask_mode = MaskMode::Coverage.code();
        assert_ne!(k, k4, "mask mode must change the key");
    }

    #[test]
    fn atlas_key_sensitive_to_all_four_phases() {
        let f = font(b"font-B-bytes");
        let mut seen = std::collections::HashSet::new();
        for sy in 0..4u8 {
            for sx in 0..4u8 {
                let key = CacheKey::new(f, token(5, 12, sx, sy, MaskMode::Coverage));
                assert!(seen.insert(key), "phase ({sx},{sy}) collided");
            }
        }
        assert_eq!(seen.len(), 16);
    }

    #[test]
    fn font_identity_uses_font_bytes_and_wave1_fontref() {
        let a = font(b"font-one");
        let b = font(b"font-two");
        assert_eq!(a, font(b"font-one"));
        assert_ne!(a, b);
        assert_ne!(a.hash, b.hash);
        // `FontRef::new` rejects junk but still gives us the byte slice for
        // hashing when parsing succeeds; here we exercise the reuse path on a
        // minimal sfnt header.
        let mut bytes = vec![0u8; 12];
        bytes[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        bytes[4..6].copy_from_slice(&0u16.to_be_bytes());
        let font_ref = FontRef::new(&bytes).expect("minimal sfnt header");
        assert_eq!(FontIdentity::from_font(&font_ref), font(&bytes));
    }

    #[test]
    fn packed_word_reuses_wave1_packer() {
        let f = font(b"font-C-bytes");
        let key = CacheKey::new(f, token(7, 16, 1, 3, MaskMode::Coverage));
        let word = key.packed_word(f);
        assert_eq!(word & 3, 1);
        assert_eq!((word >> 18) & 3, 3);
        // Wave-1 `packed_glyph_id` extracts the 16-bit glyph id from bits 2..17
        // (font_id lives above that field), so the extracted id is 7.
        assert_eq!(packed_glyph_id(word), 7);
        assert_eq!(key.packed_glyph_id(f), 7);
        // Bits 18..19 are the Y phase, so only font-id bits 2..13 survive in
        // this 20-bit word; the full font hash lives in `CacheKey`.
        assert_eq!((word >> 18) & 0x3FFC, (f.font_id as u32) & 0x3FFC);
        assert_ne!(
            key.packed_word(f),
            key.packed_word(font(b"font-X-bytes")),
            "different font bytes must produce a different packed word"
        );
    }

    // ---- descriptor relaxation / LCD cap ---------------------------------

    #[test]
    fn v17_relaxed_descriptor_matrix() {
        let f = font(b"font-D-bytes");
        let a = StrikeDescriptor::new(f, 16, 0, MaskMode::Coverage, [1.0, 0.0, 0.0, 1.0], 128, 0);
        let b = StrikeDescriptor::new(
            f,
            16,
            0,
            MaskMode::Coverage,
            [1.0001, 0.0, 0.0, 1.0],
            128,
            0,
        );
        assert_eq!(
            a.matrix_relaxed, b.matrix_relaxed,
            "sk_relax must share strikes"
        );
        assert_eq!(a.checksum(), b.checksum());
        let c = StrikeDescriptor::new(f, 16, 0, MaskMode::Coverage, [1.01, 0.0, 0.0, 1.0], 128, 0);
        assert_ne!(a.checksum(), c.checksum());
        // LCD cap is part of the reused Wave-1 API, checked here for wiring.
        assert_eq!(
            gpu_oracle::compute_mask_mode(MaskMode::LcdRgb, 49.0, true).0,
            MaskMode::Coverage
        );
    }

    // ---- atlas packing / padding / generation ----------------------------

    #[test]
    fn v26_padding_and_shelf_packing() {
        assert_eq!(AtlasAllocator::resolved_padding(0), 0);
        assert_eq!(AtlasAllocator::resolved_padding(1), 1);
        assert_eq!(AtlasAllocator::resolved_padding(2), 0); // SDF inset baked in
        assert_eq!(AtlasAllocator::padded_size(10, 12, 1), (12, 14));
        assert_eq!(AtlasAllocator::padded_size(10, 12, 2), (10, 12));
        let mut atlas = AtlasAllocator::new(64, 64);
        let a = atlas.reserve(10, 12).unwrap();
        let b = atlas.reserve(10, 12).unwrap();
        assert_eq!(a.x, 0);
        assert_eq!(b.x, 10);
        assert_eq!(a.uvs(64, 64), [0.0, 0.0, 10.0 / 64.0, 12.0 / 64.0]);
        assert!(AtlasAllocator::fits_atlas(256, 256, false));
        assert!(!AtlasAllocator::fits_atlas(255, 100, true));
    }

    #[test]
    fn atlas_lru_eviction_bumps_generation_once() {
        let f = font(b"font-E-bytes");
        // 4 A8 16x16 slots at 4 B/px = 4096 B; the 5th insert must evict.
        let mut cache = AtlasCache::new(64, 64, 4 * 16 * 16 * 4);
        let masks: Vec<Mask> = (0..5).map(|_| Mask::A8(vec![128u8; 16 * 16])).collect();
        for (i, mask) in masks.into_iter().enumerate() {
            let key = CacheKey::new(f, token(i as u16, 16, 0, 0, MaskMode::Coverage));
            cache
                .ensure_mask(key, mask, 16, 16, 0, MaskMode::Coverage)
                .expect("fit");
        }
        assert!(cache.counters.evictions > 0);
        assert_eq!(cache.counters.generation_bumps, 1);
        assert_eq!(cache.atlas_generation(MaskMode::Coverage), 1);
        assert_eq!(
            cache.len(),
            4,
            "one slot was freed; the new entry refills it"
        );
    }

    #[test]
    fn atlas_hit_does_not_regenerate_or_bump_generation() {
        let f = font(b"font-F-bytes");
        let mut cache = AtlasCache::new(64, 64, 64 * 64 * 4);
        let key = CacheKey::new(f, token(1, 16, 0, 0, MaskMode::Coverage));
        let mask = Mask::A8(vec![255u8; 16 * 16]);
        let first = cache
            .ensure_mask(key, mask, 16, 16, 0, MaskMode::Coverage)
            .unwrap();
        let gen = cache.atlas_generation(MaskMode::Coverage);
        let second = cache
            .ensure_mask(
                key,
                Mask::A8(vec![0u8; 16 * 16]),
                16,
                16,
                0,
                MaskMode::Coverage,
            )
            .unwrap();
        assert_eq!(first, second, "UVs stable while generation is unchanged");
        assert_eq!(cache.atlas_generation(MaskMode::Coverage), gen);
        assert!(cache.get(&key).is_some());
        assert_eq!(cache.counters.evictions, 0);
    }

    #[test]
    fn atlas_generation_is_per_format() {
        let mut atlas = AtlasAllocator::new(64, 64);
        atlas.bump_generation(MaskMode::LcdRgb);
        assert_eq!(atlas.atlas_generation(MaskMode::LcdRgb), 1);
        assert_eq!(atlas.atlas_generation(MaskMode::Coverage), 0);
    }

    #[test]
    fn empty_and_oversized_masks_are_rejected() {
        let f = font(b"font-G-bytes");
        let mut cache = AtlasCache::new(16, 16, 16 * 16 * 4);
        let key = CacheKey::new(f, token(1, 16, 0, 0, MaskMode::Coverage));
        assert_eq!(
            cache.ensure_mask(key, Mask::A8(Vec::new()), 4, 4, 0, MaskMode::Coverage),
            Err(CacheError::EmptyMask)
        );
        assert_eq!(
            cache.ensure_mask(
                key,
                Mask::A8(vec![0u8; 32 * 32]),
                32,
                32,
                0,
                MaskMode::Coverage
            ),
            Err(CacheError::TooLarge)
        );
    }

    // ---- V41: generation rebuild vs bulk refresh -------------------------

    #[test]
    fn v41_generation_rebuild_vs_bulk_refresh() {
        let mut bulk = GlyphDataBulk::new(2);

        // First draw: generation mismatch -> rebuild all UVs, reset bulk.
        assert!(bulk.begin(5));
        assert!(bulk.needs_rebuild());
        bulk.add_plot(1);
        bulk.add_plot(2);
        bulk.commit_rebuild(5);
        assert!(!bulk.needs_rebuild());
        assert_eq!(bulk.plot_count(), 2);
        let token = bulk.use_token();

        // Second draw, generation unchanged, final chunk: one bulk refresh,
        // UVs stable (no rebuild).
        assert!(!bulk.begin(5));
        assert!(!bulk.needs_rebuild());
        assert!(bulk.refresh_bulk_if_final(2));
        assert_eq!(bulk.use_token(), token + 1);
        assert_eq!(bulk.plot_count(), 2, "bulk plots retained on fast path");

        // Partial chunk does not refresh.
        let token = bulk.use_token();
        assert!(!bulk.refresh_bulk_if_final(1));
        assert_eq!(bulk.use_token(), token);

        // Generation bump: bulk reset, all UVs recomputed, one refresh.
        assert!(bulk.begin(6));
        assert_eq!(
            bulk.plot_count(),
            0,
            "bulk updater reset on generation change"
        );
        bulk.add_plot(1);
        bulk.commit_rebuild(6);
        assert!(!bulk.needs_rebuild());
        assert_eq!(bulk.use_token(), token + 1);
    }

    // ---- batching / run merge / position guard ---------------------------

    #[test]
    fn batch_determinism() {
        let f = font(b"font-H-bytes");
        let key = CacheKey::new(f, token(1, 16, 0, 0, MaskMode::Coverage));
        let rect = AtlasRect {
            x: 4,
            y: 8,
            w: 10,
            h: 12,
        };
        let build = || {
            let mut batch = QuadBatch::with_capacity(2);
            for i in 0..2u32 {
                batch.push(GlyphQuad::from_atlas(
                    (i as f32 * 10.0, 0.0),
                    (10.0, 12.0),
                    rect,
                    (64, 64),
                    0xFFFF_FFFF,
                    MaskMode::Coverage,
                    3,
                ));
            }
            batch
        };
        let a = build();
        let b = build();
        assert_eq!(a.digest_fnv1a64(), b.digest_fnv1a64());
        assert_eq!(a.as_slice(), b.as_slice());
        let mut c = build();
        c.push(GlyphQuad::from_atlas(
            (0.0, 0.0),
            (1.0, 1.0),
            rect,
            (64, 64),
            0,
            MaskMode::Coverage,
            3,
        ));
        assert_ne!(a.digest_fnv1a64(), c.digest_fnv1a64());
        assert_eq!(key.glyph_id, 1);
    }

    #[test]
    fn batch_preallocation_is_stable() {
        let mut batch = QuadBatch::with_capacity(4);
        let q = GlyphQuad::from_atlas(
            (0.0, 0.0),
            (1.0, 1.0),
            AtlasRect::default(),
            (64, 64),
            0,
            MaskMode::Coverage,
            0,
        );
        for _ in 0..4 {
            batch.push(q);
        }
        assert_eq!(batch.capacity(), 4);
        assert_eq!(batch.len(), 4);
        assert_eq!(batch.into_quads().len(), 4);
    }

    #[test]
    fn clipped_quad_adjusts_uv_by_same_delta() {
        let q = GlyphQuad::from_atlas(
            (10.0, 10.0),
            (10.0, 10.0),
            AtlasRect {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
            },
            (100, 100),
            0,
            MaskMode::Coverage,
            0,
        );
        let clipped = q.clipped((12.0, 13.0, 18.0, 17.0)).unwrap();
        assert_eq!(
            (clipped.x0, clipped.y0, clipped.x1, clipped.y1),
            (12.0, 13.0, 18.0, 17.0)
        );
        assert!((clipped.u0 - 0.02).abs() < 1e-6);
        assert!((clipped.v0 - 0.03).abs() < 1e-6);
        assert!((clipped.u1 - 0.08).abs() < 1e-6);
        assert!((clipped.v1 - 0.07).abs() < 1e-6);
        assert!(q.clipped((100.0, 100.0, 200.0, 200.0)).is_none());
    }

    #[test]
    fn v43_style_run_merge_rules() {
        let run = |font_id, pos, y| TextRun {
            font_id,
            positioning: pos,
            offset_y: y,
            glyphs: vec![1],
            positions: vec![[0.0, y]],
        };
        let runs = vec![
            run(1, GlyphPositioning::Full, 0.0),
            run(1, GlyphPositioning::Full, 0.0),
            run(1, GlyphPositioning::Horizontal, 1.0),
            run(1, GlyphPositioning::Horizontal, 2.0),
            run(2, GlyphPositioning::Full, 0.0),
            run(1, GlyphPositioning::Default, 0.0),
        ];
        let merged = merge_runs(runs);
        assert_eq!(merged.len(), 5, "two full runs merge; others do not");
        assert_eq!(merged[0].glyphs.len(), 2);
    }

    #[test]
    fn v38_position_guard_nan_safe() {
        assert!(glyph_position_valid([10.0, 20.0]));
        assert!(!glyph_position_valid([f32::NAN, 0.0]));
        assert!(!glyph_position_valid([0.0, f32::INFINITY]));
        // Use a delta larger than the f32 ULP at ~2^31 (128) so the value is
        // representable above/below the threshold.
        assert!(!glyph_position_valid([GLYPH_POS_HI + 1024.0, 0.0]));
        assert!(!glyph_position_valid([0.0, GLYPH_POS_LO - 1024.0]));
    }

    // ---- mask raster reuse ------------------------------------------------

    #[test]
    fn o55_mask_normalization_to_rgba8() {
        let a8 = Mask::A8(vec![0, 128, 255]);
        assert_eq!(
            normalize_mask_for_rgba8(&a8),
            vec![255, 255, 255, 0, 255, 255, 255, 128, 255, 255, 255, 255]
        );
        let lcd = Mask::Lcd16(vec![coverage_raster::pack_888_to_rgb16(255, 128, 0)]);
        let rgba = normalize_mask_for_rgba8(&lcd);
        assert_eq!(rgba.len(), 4);
        assert_eq!(
            rgba[3],
            rgba[0].max(rgba[1]).max(rgba[2]),
            "opaque max rule"
        );
    }

    #[test]
    fn v13_bw_pack_and_expand_roundtrip() {
        let cov = [0u8, 127, 128, 255, 1, 254, 64, 200];
        let bw = pack_a8_to_bw_for_atlas(&cov, 8, 1);
        assert_eq!(bw[0], 0x35, "V13 MSB-first BW byte");
        assert_eq!(
            expand_bw_to_a8(&bw, 8),
            vec![0, 0, 255, 255, 0, 255, 0, 255]
        );
    }

    #[test]
    fn mask_raster_uses_wave1_coverage_raster() {
        let gamma = GammaTables::linear();
        let square = vec![vec![
            [0i64 << 16, 0i64 << 16],
            [4i64 << 16, 0i64 << 16],
            [4i64 << 16, 4i64 << 16],
            [0i64 << 16, 4i64 << 16],
        ]];
        let mask =
            rasterize_a8_for_cache(&square, 4, 4, [255, 255, 255], &gamma, FillRule::NonZero);
        match mask {
            Mask::A8(v) => {
                assert_eq!(v.len(), 16);
                assert_eq!(
                    v[0], 255,
                    "interior of an axis-aligned square is fully covered"
                );
            }
            Mask::Lcd16(_) => panic!("A8 raster must produce A8"),
        }
        assert_eq!(gamma_lut_dimensions(), (8, 256));
    }

    // ---- second-tier raster-result cache (this task) ----------------------

    fn mask_bytes(mask: &Mask) -> Vec<u8> {
        match mask {
            Mask::A8(v) => v.clone(),
            Mask::Lcd16(v) => v.iter().flat_map(|w| w.to_le_bytes()).collect(),
        }
    }

    #[test]
    fn raster_result_cache_hit_miss_and_lru_order() {
        let f = font(b"raster-tier-font");
        let mut cache = RasterResultCache::new(3 * 4); // 3 one-byte slots
        let entry = |v: u8| AtlasEntry {
            rect: AtlasRect::default(),
            mask: Mask::A8(vec![v]),
            bytes: 4,
        };
        let k1 = CacheKey::new(f, token(1, 16, 0, 0, MaskMode::Coverage));
        let k2 = CacheKey::new(f, token(2, 16, 0, 0, MaskMode::Coverage));
        let k3 = CacheKey::new(f, token(3, 16, 0, 0, MaskMode::Coverage));
        cache.insert(k1, entry(1));
        cache.insert(k2, entry(2));
        cache.insert(k3, entry(3));
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.total_bytes(), 12);
        assert!(cache.get(&k1).is_some()); // k1 becomes MRU, k2 is tail
        let k4 = CacheKey::new(f, token(4, 16, 0, 0, MaskMode::Coverage));
        cache.insert(k4, entry(4));
        assert_eq!(cache.keys_mru(), vec![k4, k1, k3], "LRU tail evicted first");
        assert!(cache.get(&k2).is_none());
        assert_eq!(cache.total_bytes(), 12, "byte budget is a hard cap");
        assert_eq!(cache.counters.evictions, 1);
    }

    #[test]
    fn raster_result_cache_epoch_invalidates_all_results() {
        let f = font(b"epoch-font");
        let mut cache = RasterResultCache::new(1024);
        let key = CacheKey::new(f, token(9, 16, 0, 0, MaskMode::Coverage));
        cache.insert(
            key,
            AtlasEntry {
                rect: AtlasRect::default(),
                mask: Mask::A8(vec![7]),
                bytes: 4,
            },
        );
        assert!(cache.get(&key).is_some());
        assert!(cache.set_epoch(1), "epoch change must invalidate");
        assert!(
            cache.get(&key).is_none(),
            "no stale result after epoch change"
        );
        assert_eq!(cache.total_bytes(), 0);
        assert!(!cache.set_epoch(1), "same epoch is a no-op");
    }

    #[test]
    fn raster_result_cache_digest_is_deterministic() {
        let f = font(b"digest-font");
        let build = || {
            let mut cache = RasterResultCache::new(1024);
            for gid in 1..=3u16 {
                cache.insert(
                    CacheKey::new(f, token(gid, 16, 1, 2, MaskMode::LcdRgb)),
                    AtlasEntry {
                        rect: AtlasRect::default(),
                        mask: Mask::A8(vec![gid as u8]),
                        bytes: 4,
                    },
                );
            }
            cache
        };
        assert_eq!(build().digest_fnv1a64(), build().digest_fnv1a64());
    }

    #[test]
    fn evicted_glyph_mask_survives_in_second_tier_byte_identically() {
        let f = font(b"demote-font");
        // 4 slots at 16x16 (1024 B each); the 5th insert evicts the LRU tail.
        let mut cache = AtlasCache::with_overflow_limit(64, 64, 4 * 16 * 16 * 4, 1 << 20);
        for gid in 0..5u16 {
            let key = CacheKey::new(f, token(gid, 16, 0, 0, MaskMode::Coverage));
            let mask = Mask::A8(vec![(gid as u8).wrapping_mul(37); 16 * 16]);
            cache
                .ensure_mask(key, mask, 16, 16, 0, MaskMode::Coverage)
                .expect("fits");
        }
        assert!(cache.counters.evictions > 0);
        // The evicted glyph's bytes must still be available and byte-identical.
        let evicted = CacheKey::new(f, token(0, 16, 0, 0, MaskMode::Coverage));
        let expected = vec![0u8; 16 * 16];
        let hit = cache.get(&evicted).expect("second-tier hit");
        assert_eq!(mask_bytes(&hit.mask), expected);
        assert_eq!(
            cache.overflow().peek(&evicted).unwrap().rect,
            AtlasRect::default(),
            "demoted entries must not carry a stale uv rect"
        );
        // No re-rasterization: another get() hits again with unchanged bytes.
        assert_eq!(mask_bytes(&cache.get(&evicted).unwrap().mask), expected);
        assert!(cache.overflow().counters.hits >= 2);
    }

    #[test]
    fn no_space_still_keeps_the_raster_result() {
        let f = font(b"nospace-font");
        // 1x1 shelves: the first mask fills the atlas, every later one fails
        // to reserve but must remain cached as bytes.
        let mut cache = AtlasCache::with_overflow_limit(1, 1, 1 << 20, 1 << 20);
        let k1 = CacheKey::new(f, token(1, 16, 0, 0, MaskMode::Coverage));
        cache
            .ensure_mask(k1, Mask::A8(vec![11]), 1, 1, 0, MaskMode::Coverage)
            .expect("first fits");
        let k2 = CacheKey::new(f, token(2, 16, 0, 0, MaskMode::Coverage));
        assert_eq!(
            cache.ensure_mask(k2, Mask::A8(vec![22]), 1, 1, 0, MaskMode::Coverage),
            Err(CacheError::NoSpace)
        );
        assert_eq!(mask_bytes(&cache.get(&k2).unwrap().mask), vec![22]);
        assert_eq!(cache.overflow().len(), 1);
    }

    #[test]
    fn atlas_cache_epoch_drops_second_tier_only() {
        let f = font(b"atlas-epoch-font");
        let mut cache = AtlasCache::with_overflow_limit(64, 64, 1 << 20, 1 << 20);
        let k1 = CacheKey::new(f, token(1, 16, 0, 0, MaskMode::Coverage));
        cache
            .ensure_mask(k1, Mask::A8(vec![9]), 1, 1, 0, MaskMode::Coverage)
            .expect("fit");
        cache.set_epoch(7);
        assert_eq!(cache.overflow().epoch(), 7);
        assert!(
            cache.get(&k1).is_some(),
            "atlas-resident entries stay valid"
        );
    }

    #[test]
    fn second_tier_memory_is_bounded_over_many_frames() {
        let f = font(b"bounded-font");
        let mut cache = AtlasCache::with_overflow_limit(8, 8, 256, 256);
        for frame in 0..60u32 {
            for gid in 0..64u16 {
                let key = CacheKey::new(f, token(gid, 16, 0, 0, MaskMode::Coverage));
                let _ = cache.ensure_mask(
                    key,
                    Mask::A8(vec![(gid % 251) as u8; 4]),
                    2,
                    2,
                    0,
                    MaskMode::Coverage,
                );
            }
            assert!(cache.overflow().total_bytes() <= 256, "frame {frame}");
            assert!(cache.overflow().len() <= 64, "frame {frame}");
        }
    }
}
