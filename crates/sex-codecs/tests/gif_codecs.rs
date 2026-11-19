// SPDX-License-Identifier: GPL-3.0-only
//! Tests for GIF decoding.

use sex_codecs::{decode, decode_into, AnimationDecoder, Limits};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Builds a 4x4 GIF with a 1x1 red frame at (0,0) using `disposal_a`, then a
/// 1x1 red frame at (2,2) with no disposal. The LZW stream is the literal
/// codes clear(4), 1, end(5) at min code size 2, so each frame paints exactly
/// one pixel.
fn two_frame_gif(disposal_a: u8) -> Vec<u8> {
    let mut g = Vec::new();
    g.extend_from_slice(b"GIF89a");
    g.extend_from_slice(&4u16.to_le_bytes()); // width
    g.extend_from_slice(&4u16.to_le_bytes()); // height
    g.push(0x80); // global colour table, 2 colours
    g.push(0); // background index
    g.push(0); // aspect
    g.extend_from_slice(&[0, 0, 0, 0xFF, 0, 0]); // palette: black, red
    // Frame A: 1x1 at (0,0), colour 1.
    g.extend_from_slice(&[0x21, 0xF9, 0x04, (disposal_a & 7) << 2, 0x00, 0x00, 0x00, 0x00]);
    g.push(0x2C);
    g.extend_from_slice(&0u16.to_le_bytes());
    g.extend_from_slice(&0u16.to_le_bytes());
    g.extend_from_slice(&1u16.to_le_bytes());
    g.extend_from_slice(&1u16.to_le_bytes());
    g.push(0x00); // no local table
    g.extend_from_slice(&[0x02, 0x02, 0x4C, 0x01, 0x00]); // LZW: clear, 1, end
    // Frame B: 1x1 at (2,2), colour 1, no disposal.
    g.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00]);
    g.push(0x2C);
    g.extend_from_slice(&2u16.to_le_bytes());
    g.extend_from_slice(&2u16.to_le_bytes());
    g.extend_from_slice(&1u16.to_le_bytes());
    g.extend_from_slice(&1u16.to_le_bytes());
    g.push(0x00);
    g.extend_from_slice(&[0x02, 0x02, 0x4C, 0x01, 0x00]);
    g.push(0x3B); // trailer
    g
}

#[test]
fn gif_still_decode() {
    let bytes = fixture("still.gif");
    let img = decode(&bytes, &Limits::PHOTO).unwrap();
    assert_eq!((img.width, img.height), (16, 16));
    assert_eq!(img.pixels.len(), 256);

    // Alpha is opaque
    for &p in &img.pixels {
        assert_eq!(p >> 24, 0xFF);
    }
}

#[test]
fn gif_interlaced_decode() {
    let bytes = fixture("interlaced.gif");
    let img = decode(&bytes, &Limits::PHOTO).unwrap();
    assert_eq!((img.width, img.height), (16, 16));
    assert_eq!(img.pixels.len(), 256);
}

#[test]
fn gif_noise_lzw_expansion() {
    let bytes = fixture("noise.gif");
    let img = decode(&bytes, &Limits::PHOTO).unwrap();
    assert_eq!((img.width, img.height), (120, 90));
    assert_eq!(img.pixels.len(), 120 * 90);
}

#[test]
fn gif_decode_into_slice() {
    let bytes = fixture("still.gif");
    let mut canvas = vec![0u32; 16 * 16];
    let (w, h) = decode_into(&bytes, &Limits::PHOTO, &mut canvas).unwrap();
    assert_eq!((w, h), (16, 16));
    assert_ne!(canvas[0], 0);
}

#[test]
fn gif_disposal_2_clears_the_previous_frame_region() {
    let bytes = two_frame_gif(2);
    let mut anim = AnimationDecoder::open(&bytes, &Limits::PHOTO).unwrap();
    assert_eq!((anim.width(), anim.height()), (4, 4));
    let mut canvas = vec![0u32; 16];
    anim.next_frame(&mut canvas).unwrap();
    assert_eq!(canvas[0], 0xFFFF_0000, "frame A paints (0,0) red");
    anim.next_frame(&mut canvas).unwrap();
    assert_eq!(canvas[0], 0, "disposal 2 clears A's region before B");
    assert_eq!(canvas[2 * 4 + 2], 0xFFFF_0000, "frame B paints (2,2) red");
}

#[test]
fn gif_disposal_3_restores_the_saved_canvas() {
    let bytes = two_frame_gif(3);
    let mut anim = AnimationDecoder::open(&bytes, &Limits::PHOTO).unwrap();
    let mut canvas = vec![0u32; 16];
    anim.next_frame(&mut canvas).unwrap();
    assert_eq!(canvas[0], 0xFFFF_0000, "frame A paints (0,0) red");
    anim.next_frame(&mut canvas).unwrap();
    assert_eq!(canvas[0], 0, "disposal 3 restores the pre-A canvas before B");
    assert_eq!(canvas[2 * 4 + 2], 0xFFFF_0000, "frame B paints (2,2) red");
}
