//! Authoritative, source-derived Skia text reference (read-only computation).
//!
//! This is an **independent** reconstruction of the Skia byte pipeline, written from
//! `E:\example\skia` source with file:line citations. It is intentionally NOT wired
//! into `src/text/mod.rs` by this change (that file is owned by another agent). The
//! integration test `tests/skia_reference_harness.rs` includes these files with
//! `#[path]` so no other agent's file has to be touched.
//!
//! Nothing here calls into the ported implementation (`coverage_raster`, `gpu_oracle`,
//! shader constants). The reference is computed from Skia's formulas, then the ported
//! output is measured against it.
//!
//! # Important scope statement
//!
//! This checkout of Skia is sparse: `src/core/SkScalerContext.cpp`,
//! `SkMaskGamma.cpp/.h`, `SkBlitter_ARGB32.cpp`, `SkColorData.h` are present, but the
//! path rasterizer (`SkScan_AAAPath.cpp`) and a runnable Skia binary are **not**.
//! Consequently L0 byte-exactness is claimed for the stages that ARE specified by the
//! available source (4x -> FIR -> LUT -> 565 -> LCD16 blit). The 4x intermediate A8
//! samples themselves are supplied to this module by the test harness; the Skia
//! source pins their geometry (`SkScalerContext.cpp:611-681`) but the rasterizer
//! implementation is absent from this machine, so "whole glyph bytes from a real
//! Skia process" cannot be produced here. That limitation is reported, not waived.

#![forbid(unsafe_code)]

pub mod conditions;
pub mod dst_contract;
pub mod mask;
pub mod metrics;
pub mod png_read;
pub mod raster;
pub mod vectors;
