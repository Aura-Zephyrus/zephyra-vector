//! Isolated harness for the WAVE 2 PACKAGE F hinting-equivalent module.
//!
//! `src/text/hinting.rs` is deliberately NOT declared in `src/text/mod.rs`
//! (forbidden ownership). This integration target compiles it together with the
//! two Wave-1 modules it reuses (`sfnt` = Package B, `gpu_oracle` = Package D)
//! so its inline `#[cfg(test)]` vectors run without mutating any lib/module/
//! manifest or shader asset. Run with:
//!
//! ```text
//! cargo test --offline -p zephyra-vector --test hinting_harness
//! ```

// The reused Wave-1 B module is self-contained and has no crate-level lint
// allowances of its own; this harness only exercises part of its API.
#![allow(dead_code)]

#[path = "../src/text/gpu_oracle.rs"]
mod gpu_oracle;
#[path = "../src/text/hinting.rs"]
mod hinting;
#[path = "../src/text/sfnt.rs"]
mod sfnt;
