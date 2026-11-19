// SPDX-License-Identifier: GPL-3.0-only
//! Edge cases for the WebP RIFF demuxer and the ISOBMFF/MIAF box parser.

use sex_codecs::isobmff::box_parser::read_box_header;
use sex_codecs::isobmff::{BoxIter, MiafMeta};
use sex_codecs::webp::riff::demux_webp;
use sex_codecs::Error;

/// A RIFF/WEBP container with a 32x16 canvas, one animation frame and an
/// over-sized trailing chunk, for walking the chunk parser.
fn webp_container(frame: Option<(u32, u32, u32, u32)>) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&0u32.to_le_bytes()); // size patched below
    b.extend_from_slice(b"WEBP");
    // VP8X: flags (animation), reserved, canvas 32x16 (width-1, height-1).
    b.extend_from_slice(b"VP8X");
    b.extend_from_slice(&10u32.to_le_bytes());
    b.extend_from_slice(&[0x02, 0, 0, 0]);
    b.extend_from_slice(&31u32.to_le_bytes()[..3]);
    b.extend_from_slice(&15u32.to_le_bytes()[..3]);
    // ANIM: background colour + loop count 3.
    b.extend_from_slice(b"ANIM");
    b.extend_from_slice(&6u32.to_le_bytes());
    b.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x03, 0x00]);
    if let Some((x, y, w, h)) = frame {
        // ANMF: frame at (x, y), w x h, 50 ms, no dispose, blend, empty payload.
        b.extend_from_slice(b"ANMF");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&(x / 2).to_le_bytes()[..3]);
        b.extend_from_slice(&(y / 2).to_le_bytes()[..3]);
        b.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
        b.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
        b.extend_from_slice(&50u32.to_le_bytes()[..3]);
        b.push(0x00); // no dispose, blend
    }
    // A chunk that claims more bytes than the file holds.
    b.extend_from_slice(b"VP8 ");
    b.extend_from_slice(&0xFFFFu32.to_le_bytes());
    let len = (b.len() - 8) as u32;
    b[4..8].copy_from_slice(&len.to_le_bytes());
    b
}

#[test]
fn demux_webp_reads_animation_structure() {
    let b = webp_container(Some((0, 0, 8, 4)));
    let f = demux_webp(&b).unwrap();
    let vp8x = f.vp8x.unwrap();
    assert!(vp8x.has_animation && !vp8x.has_alpha);
    assert_eq!((vp8x.canvas_width, vp8x.canvas_height), (32, 16));
    assert_eq!(f.loop_count, Some(3));
    assert_eq!(f.frames.len(), 1);
    let frame = &f.frames[0];
    assert_eq!((frame.frame_x, frame.frame_y, frame.frame_width, frame.frame_height), (0, 0, 8, 4));
    assert_eq!(frame.duration_ms, 50);
    assert!(frame.blend && !frame.dispose_background);
}

#[test]
fn demux_webp_refuses_a_frame_beyond_the_canvas() {
    // 24x16 frame at x=16 exceeds the 32x16 canvas.
    assert_eq!(demux_webp(&webp_container(Some((16, 0, 24, 16)))), Err(Error::TooLarge));
    assert_eq!(demux_webp(&webp_container(Some((0, 8, 8, 16)))), Err(Error::TooLarge));
}

#[test]
fn demux_webp_survives_truncation_and_odd_chunks() {
    let b = webp_container(Some((0, 0, 8, 4)));
    for cut in [0, 1, 11, 12, 30, b.len() / 2, b.len() - 1] {
        let _ = demux_webp(&b[..cut.min(b.len())]);
    }
    assert_eq!(demux_webp(b"not a webp"), Err(Error::UnknownFormat));
}

fn boxed(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&((payload.len() + 8) as u32).to_be_bytes());
    b.extend_from_slice(fourcc);
    b.extend_from_slice(payload);
    b
}

#[test]
fn read_box_header_handles_every_size_encoding() {
    // 32-bit size.
    let b = boxed(b"abcd", &[1, 2, 3]);
    let h = read_box_header(&b, 0).unwrap();
    assert_eq!(h.total_size, 11);
    assert_eq!(h.payload(&b).unwrap(), &[1, 2, 3]);
    // 64-bit size (size == 1).
    let mut big = vec![0u8; 20];
    big[0..4].copy_from_slice(&1u32.to_be_bytes());
    big[4..8].copy_from_slice(b"abcd");
    big[8..16].copy_from_slice(&20u64.to_be_bytes());
    let h = read_box_header(&big, 0).unwrap();
    assert_eq!(h.header_size, 16);
    assert_eq!(h.total_size, 20);
    // Size 0 extends to the container end.
    let mut zero = vec![0u8; 24];
    zero[4..8].copy_from_slice(b"abcd");
    assert_eq!(read_box_header(&zero, 0).unwrap().total_size, 24);
    // Size smaller than the header, or claiming more than the file: refused.
    let mut tiny = vec![0u8; 8];
    tiny[0..4].copy_from_slice(&4u32.to_be_bytes());
    tiny[4..8].copy_from_slice(b"abcd");
    assert_eq!(read_box_header(&tiny, 0), Err(Error::CorruptData));
    let mut liar = vec![0u8; 8];
    liar[0..4].copy_from_slice(&100u32.to_be_bytes());
    liar[4..8].copy_from_slice(b"abcd");
    assert_eq!(read_box_header(&liar, 0), Err(Error::CorruptData));
    // Truncated before the header ends.
    assert_eq!(read_box_header(&[0, 0, 0, 16, b'a', b'b'], 0), Err(Error::CorruptData));
}

#[test]
fn box_iter_walks_children_and_stops_at_the_boundary() {
    let child1 = boxed(b"one1", &[1]);
    let child2 = boxed(b"two2", &[2, 2]);
    let mut parent = boxed(b"par1", &[]);
    parent.extend_from_slice(&child1);
    parent.extend_from_slice(&child2);
    let inner = parent.len() - 8;
    parent[0..4].copy_from_slice(&((inner + 8) as u32).to_be_bytes());

    let iter = BoxIter::new(&parent, 8, parent.len());
    let fourccs: Vec<[u8; 4]> = iter.map(|h| h.fourcc).collect();
    assert_eq!(fourccs, vec![*b"one1", *b"two2"]);
}

/// A minimal AVIF file: ftyp + meta with pitm, iinf/infe, iloc, iprp (ispe)
/// and ipma, plus the item's mdat-sized payload.
fn minimal_avif() -> Vec<u8> {
    let mut f = Vec::new();
    // ftyp: major brand avif.
    let mut ftyp = Vec::new();
    ftyp.extend_from_slice(b"avif");
    ftyp.extend_from_slice(&0u32.to_be_bytes());
    ftyp.extend_from_slice(b"avifmif1miaf");
    f.extend_from_slice(&boxed(b"ftyp", &ftyp));

    let pitm = boxed(b"pitm", &[0, 0, 0, 0, 0, 1]);
    let infe = boxed(b"infe", &[2, 0, 0, 0, 0, 1, 0, 0, b'a', b'v', b'0', b'1']);
    let mut iinf = boxed(b"iinf", &[0, 0, 0, 0, 0, 1]);
    iinf.extend_from_slice(&infe);
    let iinf_len = iinf.len() as u32;
    iinf[0..4].copy_from_slice(&iinf_len.to_be_bytes());
    let iloc = boxed(
        b"iloc",
        &[0, 0, 0, 0, 0x44, 0x40, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 4],
    );
    let ispe = boxed(b"ispe", &[0, 0, 0, 0, 0, 0, 0, 32, 0, 0, 0, 24]);
    let mut ipco = boxed(b"ipco", &[]);
    ipco.extend_from_slice(&ispe);
    let ipco_len = ipco.len() as u32;
    ipco[0..4].copy_from_slice(&ipco_len.to_be_bytes());
    let ipma = boxed(b"ipma", &[0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1]);
    let mut iprp = boxed(b"iprp", &[]);
    iprp.extend_from_slice(&ipco);
    iprp.extend_from_slice(&ipma);
    let iprp_len = iprp.len() as u32;
    iprp[0..4].copy_from_slice(&iprp_len.to_be_bytes());
    let mut meta = boxed(b"meta", &[0, 0, 0, 0]);
    meta.extend_from_slice(&pitm);
    meta.extend_from_slice(&iinf);
    meta.extend_from_slice(&iloc);
    meta.extend_from_slice(&iprp);
    let meta_len = meta.len() as u32;
    meta[0..4].copy_from_slice(&meta_len.to_be_bytes());
    let meta_at = f.len();
    f.extend_from_slice(&meta);
    // The item payload itself (four bytes), placed after meta.
    f.extend_from_slice(&boxed(b"mdat", &[0xAA, 0xBB, 0xCC, 0xDD]));
    // Patch the iloc extent's absolute offset to point at the mdat payload.
    let payload_at = meta_at + meta.len() + 8;
    let iloc_at = meta_at + 8 + 4 + pitm.len() + iinf.len();
    let off = iloc_at + 8 + 18;
    f[off..off + 4].copy_from_slice(&(payload_at as u32).to_be_bytes());
    f
}

#[test]
fn miaf_meta_resolves_items_properties_and_extents() {
    let f = minimal_avif();
    let meta = MiafMeta::parse(&f).unwrap();
    assert_eq!(meta.primary_item_id, 1);
    let item = meta.items.iter().find(|i| i.item_id == 1).unwrap();
    assert_eq!(&item.item_type, b"av01");
    let props = meta.get_properties_for(1);
    assert_eq!((props.width, props.height), (Some(32), Some(24)));
    let mut bytes = Vec::new();
    meta.get_item_bytes(&f, 1, &mut bytes).unwrap();
    assert_eq!(bytes, [0xAA, 0xBB, 0xCC, 0xDD]);
}

#[test]
fn miaf_meta_never_panics_on_garbage() {
    let mut prng = 0xfeed_beef_u64;
    for len in 0..256usize {
        for _ in 0..4 {
            let bytes: Vec<u8> = (0..len).map(|_| {
                prng ^= prng << 13;
                prng ^= prng >> 7;
                prng ^= prng << 17;
                prng as u8
            }).collect();
            let _ = MiafMeta::parse(&bytes);
            let _ = read_box_header(&bytes, 0);
            for child in BoxIter::new(&bytes, 0, len) {
                let _ = child.payload(&bytes);
            }
        }
    }
}
