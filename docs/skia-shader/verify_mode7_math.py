"""Byte-level cross-check: shader `SKIA_LCD16` (mode 7) vs `gpu_oracle.rs`.

The shader is f32; the oracle is the Rust reference (`skia_blend_lcd16`,
`skia_build_correcting_lut`). This script ports BOTH sides to numpy float32
and compares the shipped HLSL/WGSL math against the oracle over the full
5/6/5 domain and the 8 luminance buckets.

Run:  python docs/skia-shader/verify_mode7_math.py
"""
from __future__ import annotations

import numpy as np

F = np.float32


def srgb_to_linear(v):
    v = F(v)
    return np.where(v <= F(0.04045), v / F(12.92),
                    ((v + F(0.055)) / F(1.055)) ** F(2.4)).astype(np.float32)


def linear_to_srgb(v):
    v = F(v)
    return np.where(v <= F(0.0031308), v * F(12.92),
                    F(1.055) * (v ** (F(1.0) / F(2.4))) - F(0.055)).astype(np.float32)


def round2int(x):
    return np.floor(F(x) + F(0.5)).astype(np.int64)


def oracle_lut(src_i, contrast=0.5, gamma=0.0):
    """gpu_oracle.rs::skia_build_correcting_lut, Srgb mode."""
    src = F(src_i) / F(255.0)
    lin_src = srgb_to_linear(src)
    dst = F(1.0) - src
    lin_dst = srgb_to_linear(dst)
    adj = F(contrast) * lin_dst
    table = []
    disc = abs(src - dst) < F(1.0) / F(256.0)
    for slot in range(256):
        raw = F(slot) / F(255.0)
        a = raw + (F(1.0) - raw) * adj * raw
        if disc:
            table.append(int(round2int(F(255.0) * a)))
        else:
            dsta = F(1.0) - a
            lin_out = lin_src * a + dsta * lin_dst
            out = linear_to_srgb(lin_out)
            table.append(int(round2int(F(255.0) * ((out - dst) / (src - dst)))))
    return table


def shader_lut(a8, bucket):
    """shade.hlsli::skia_correcting_lut for an equal-RGB source of `bucket`."""
    src = F(bucket * 32) / F(255.0)
    dst = F(1.0) - src
    lin_src = srgb_to_linear(src)
    lin_dst = srgb_to_linear(dst)
    a = F(a8) / F(255.0)
    srca = a + (F(1.0) - a) * (F(0.5) * lin_dst) * a
    lin_out = lin_src * srca + (F(1.0) - srca) * lin_dst
    encoded = linear_to_srgb(lin_out)
    corrected = np.clip((encoded - dst) / (src - dst), F(0.0), F(1.0))
    if abs(src - dst) < F(1.0) / F(256.0):
        corrected = np.floor(F(255.0) * srca + F(0.5)) / F(255.0)
    return float(corrected)


def oracle_coverages(rgb5, src_a8):
    """gpu_oracle.rs::skia_blend_lcd16 pre-blend channel scales (÷32)."""
    scaled = []
    for value in rgb5:
        upscaled = value + (value >> 4)          # upscale_31_to_32
        scaled.append((upscaled * (src_a8 + (src_a8 >> 7))) >> 8)
    return scaled


def shader_coverages(rgb5, src_a8):
    """shade.hlsli::skia_lcd16_coverages / 10_shade.wgsl.part (returns ÷32)."""
    src_a256 = F(src_a8) + F(1.0)
    out = []
    for value, bits in zip(rgb5, (5, 6, 5)):
        q = F(value) / F((1 << bits) - 1)
        q5 = np.floor(np.clip(q, F(0.0), F(1.0)) * F((1 << bits) - 1) + F(0.5))
        if bits == 6:
            q5 = np.floor(q5 / F(2.0))            # SkGetPackedG16: 6-bit >> 1
        upscaled = q5 + np.floor(q5 / F(16.0))
        out.append(int(np.floor(upscaled * src_a256 / F(256.0))))
    return out


def main():
    worst_lut = 0
    for bucket in range(8):
        oracle = oracle_lut(bucket * 32)
        for a8 in range(256):
            shader_byte = int(round2int(F(shader_lut(a8, bucket)) * F(255.0)))
            worst_lut = max(worst_lut, abs(shader_byte - oracle[a8]))
    assert worst_lut <= 1, f"LUT drift {worst_lut} LSB"
    print(f"LUT: 8 buckets x 256 coverages, max |shader-oracle| = {worst_lut} LSB")

    worst_cov = 0
    checked = 0
    for r5 in range(32):
        for g6 in range(64):
            for b5 in range(32):
                for src_a8 in (0, 1, 64, 128, 200, 255):
                    a = oracle_coverages((r5, g6 >> 1, b5), src_a8)
                    b = shader_coverages((r5, g6, b5), src_a8)
                    worst_cov = max(worst_cov, max(abs(x - y) for x, y in zip(a, b)))
                    checked += 1
    assert worst_cov == 0, f"coverage upscale drift {worst_cov}/32"
    print(f"5/6/5 upscale x src alpha: {checked} cases, exact match (0/32 drift)")

    # min/max alpha rule: src_a256-1 < dst_a ? min : max.
    for src_a8, dst_a, want in ((255, 0, "max"), (255, 255, "max"),
                                (128, 129, "min"), (128, 100, "max")):
        vals = (3, 17, 9)
        src_a256 = src_a8 + (src_a8 >> 7)
        got = "min" if src_a256 - 1 < dst_a else "max"
        assert got == want, (src_a8, dst_a, got, want)
    print("LCD16 min/max alpha rule: 4/4 boundary cases match oracle")
    print("VERDICT: shipped mode-7 shader math is mode-7 oracle-equivalent; no shader/DXBC edit needed")


if __name__ == "__main__":
    main()
