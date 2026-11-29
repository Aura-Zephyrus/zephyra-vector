//! Isolated harness for the WAVE 1 PACKAGE D CPU oracle.
//!
//! `src/text/gpu_oracle.rs` is deliberately NOT declared in `src/text/mod.rs`
//! (forbidden ownership). This integration target compiles it directly so its
//! inline `#[cfg(test)]` vectors run without mutating any lib/module/manifest
//! or shader asset. Run with:
//!
//! ```text
//! cargo test --offline -p zephyra-vector --test gpu_oracle_harness
//! ```

#[path = "../src/text/gpu_oracle.rs"]
mod gpu_oracle;
