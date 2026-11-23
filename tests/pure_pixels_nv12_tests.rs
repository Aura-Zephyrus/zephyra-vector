//! Exact-value gates for NV12 conversion and BMP/pixel helpers.

use zephyra_vector::core::Color;
use zephyra_vector::nv12::{nv12_planes_to_rgba8, nv12_to_rgb8};
use zephyra_vector::render::pixels::{bmp_bytes, srgb_bytes, ChannelOrder, PixelRead};

#[test]
fn nv12_single_pixel_exact_reference_values() {
    // Neutral chroma: black and white range endpoints.
    assert_eq!(nv12_to_rgb8(16, 128, 128), [0, 0, 0]);
    assert_eq!(nv12_to_rgb8(235, 128, 128), [254, 254, 254]);
    assert_eq!(nv12_to_rgb8(128, 128, 128), [130, 130, 130]);
    // Saturated red: U below 128, V above 128.
    assert_eq!(nv12_to_rgb8(81, 90, 240), [254, 0, 0]);
    // Fully saturated chroma at mid luma never exceeds u8 bounds.
    for y in [16u8, 81, 128, 235] {
        for u in [0u8, 90, 128, 255] {
            for v in [0u8, 90, 128, 255] {
                let _ = nv12_to_rgb8(y, u, v); // must not panic
            }
        }
    }
}

#[test]
fn nv12_planes_exact_layout_and_rejections() {
    let y = vec![16u8; 4];
    let uv = vec![128u8; 2];
    assert_eq!(
        nv12_planes_to_rgba8(&y, &uv, 2, 2),
        Some(vec![0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255])
    );
    // Extra plane bytes are ignored.
    let mut y2 = y.clone();
    y2.extend_from_slice(&[99; 8]);
    let mut uv2 = uv.clone();
    uv2.extend_from_slice(&[99; 8]);
    assert_eq!(
        nv12_planes_to_rgba8(&y2, &uv2, 2, 2),
        nv12_planes_to_rgba8(&y, &uv, 2, 2)
    );

    // 4x2: each UV pair covers a 2x2 Y block.
    let y4 = vec![16u8; 8];
    let uv4 = vec![128u8; 4];
    let out = nv12_planes_to_rgba8(&y4, &uv4, 4, 2).unwrap();
    assert_eq!(out.len(), 32);
    assert!(out.chunks_exact(4).all(|p| p == [0, 0, 0, 255]));

    // Odd dimensions and short buffers are rejected, never silently truncated.
    assert!(nv12_planes_to_rgba8(&y, &uv, 1, 2).is_none());
    assert!(nv12_planes_to_rgba8(&y, &uv, 2, 1).is_none());
    assert!(nv12_planes_to_rgba8(&y, &uv, 0, 2).is_none());
    assert!(nv12_planes_to_rgba8(&y, &uv, 2, 0).is_none());
    assert!(nv12_planes_to_rgba8(&y[..3], &uv, 2, 2).is_none());
    assert!(nv12_planes_to_rgba8(&y, &uv[..1], 2, 2).is_none());
}

fn sample_px(order: ChannelOrder, row_pitch: u32) -> PixelRead {
    // Top-down 2x2: row0 = red, green; row1 = blue, white.
    // Identical byte values for both orders on purpose: the decoder must interpret
    // them differently, so the BMP output must differ.
    let _ = order;
    let data = vec![
        255, 0, 0, 255, 0, 255, 0, 255, // row 0
        0, 0, 0, 0, 0, 0, 0, 0, // row-pitch padding
        0, 0, 255, 255, 255, 255, 255, 255, // row 1
        0, 0, 0, 0, 0, 0, 0, 0, // row-pitch padding
    ];
    PixelRead {
        data,
        order,
        row_pitch,
        width: 2,
        height: 2,
        declared_width: 2,
        declared_height: 2,
    }
}

#[test]
fn pixel_read_row_tight_and_distinct_colors() {
    let px = sample_px(ChannelOrder::Rgba, 16);
    assert!(px.size_matches());
    assert_eq!(px.row(0), &[255, 0, 0, 255, 0, 255, 0, 255]);
    assert_eq!(px.row(1), &[0, 0, 255, 255, 255, 255, 255, 255]);
    assert_eq!(px.to_tight().len(), 16);
    assert_eq!(
        px.to_tight(),
        vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]
    );
    assert_eq!(px.distinct_colors(1), 4);
    assert_eq!(px.distinct_colors(2), 1); // only top-left sampled in each 2x2 block

    let mut mismatch = sample_px(ChannelOrder::Rgba, 16);
    mismatch.declared_width = 3;
    assert!(!mismatch.size_matches());
    mismatch.declared_width = 2;
    mismatch.declared_height = 1;
    assert!(!mismatch.size_matches());
}

#[test]
fn bmp_bytes_header_rows_channel_order_and_padding() {
    let px = sample_px(ChannelOrder::Rgba, 16);
    let b = bmp_bytes(&px, false);
    // 54-byte header + 2 rows * 8-byte stride.
    assert_eq!(b.len(), 70);
    assert_eq!(&b[0..2], b"BM");
    assert_eq!(&b[2..6], &70u32.to_le_bytes());
    assert_eq!(&b[6..10], &0u32.to_le_bytes());
    assert_eq!(&b[10..14], &54u32.to_le_bytes());
    assert_eq!(&b[14..18], &40u32.to_le_bytes());
    assert_eq!(&b[18..22], &2i32.to_le_bytes());
    assert_eq!(&b[22..26], &2i32.to_le_bytes());
    assert_eq!(&b[26..28], &1u16.to_le_bytes());
    assert_eq!(&b[28..30], &24u16.to_le_bytes());
    assert_eq!(&b[34..38], &16u32.to_le_bytes());
    // Bottom source row first (BMP is bottom-up): blue then white, +2 pad zeros.
    assert_eq!(&b[54..62], &[255, 0, 0, 255, 255, 255, 0, 0]);
    // Then top source row: red then green, +2 pad zeros.
    assert_eq!(&b[62..70], &[0, 0, 255, 0, 255, 0, 0, 0]);

    // BGRA source swaps R/B: bottom row becomes white then blue.
    let bgra = bmp_bytes(&sample_px(ChannelOrder::Bgra, 16), false);
    assert_eq!(&bgra[54..62], &[0, 0, 255, 255, 255, 255, 0, 0]);
    assert_eq!(&bgra[62..70], &[255, 0, 0, 0, 255, 0, 0, 0]);
}

#[test]
fn bmp_bytes_premultiply_and_srgb() {
    // 1x1 premultiplied red at alpha 128: r=128 => unpremultiply to 255.
    let px = PixelRead {
        data: vec![128, 0, 0, 128],
        order: ChannelOrder::Rgba,
        row_pitch: 4,
        width: 1,
        height: 1,
        declared_width: 1,
        declared_height: 1,
    };
    // 1*3=3 => dst_stride 4, so file is 58 bytes.
    let b = bmp_bytes(&px, false);
    assert_eq!(b.len(), 58);
    assert_eq!(&b[54..57], &[0, 0, 255]);

    // Zero alpha yields black (no divide by zero).
    let px = PixelRead {
        data: vec![200, 100, 50, 0],
        order: ChannelOrder::Rgba,
        row_pitch: 4,
        width: 1,
        height: 1,
        declared_width: 1,
        declared_height: 1,
    };
    assert_eq!(&bmp_bytes(&px, false)[54..57], &[0, 0, 0]);

    // sRGB encoding lifts midtones.
    let b = bmp_bytes(&px, false);
    let px = PixelRead {
        data: vec![128, 128, 128, 255],
        order: ChannelOrder::Rgba,
        row_pitch: 4,
        width: 1,
        height: 1,
        declared_width: 1,
        declared_height: 1,
    };
    let enc = bmp_bytes(&px, true);
    assert!(enc[54] > b[54]);
}

#[test]
fn srgb_bytes_exact_endpoints() {
    assert_eq!(srgb_bytes(Color::rgb(0.0, 0.0, 0.0)), [0, 0, 0]);
    assert_eq!(srgb_bytes(Color::rgb(1.0, 1.0, 1.0)), [255, 255, 255]);
    let c = srgb_bytes(Color::rgb(0.5, 0.25, 0.75));
    // x^(1/2.2) approximations: 0.5 -> ~186, 0.25 -> ~136, 0.75 -> ~224.
    assert!((c[0] as i32 - 186).abs() <= 2, "r={}", c[0]);
    assert!((c[1] as i32 - 136).abs() <= 2, "g={}", c[1]);
    assert!((c[2] as i32 - 224).abs() <= 2, "b={}", c[2]);
    assert!(c[0] > c[1] && c[1] < c[2]);
}
