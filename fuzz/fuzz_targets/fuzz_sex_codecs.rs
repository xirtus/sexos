// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use sex_codecs::{AnimationDecoder, Limits};

/// Structured transform inputs: rotations and mirrors over arbitrary shapes.
#[derive(arbitrary::Arbitrary)]
struct TransformInput<'a> {
    w: u8,
    h: u8,
    angle: u8,
    axis: u8,
    clap: (u32, u32, u32, u32, i32, u32, i32, u32),
    pixels: &'a [u8],
}

fuzz_target!(|data: &[u8]| {
    // libfuzzer-sys installs a panic hook that aborts the process, so a panic
    // inside a third-party decoder (rusty_av1d, heic-rs) never reaches
    // sex-codecs' own `catch_unwind` guards, which are the production
    // contract: a hostile file faults at worst the program that opened it.
    // Run the decoders under a hook that lets the unwind proceed, exactly
    // like the host default; a panic that then escapes our own decoders is a
    // real bug and is still reported as a crash by libfuzzer-sys.
    let prev = std::panic::take_hook();
    // Print like the default hook but do not abort: unwind instead, so the
    // decoders' own catch_unwind guards can absorb panics from third-party
    // codecs the way they do on a host without libfuzzer-sys.
    std::panic::set_hook(Box::new(|info| {
        eprintln!("panic (caught by harness guard): {info}");
    }));
    let escaped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode_everything(data)));
    std::panic::set_hook(prev);
    if let Err(p) = escaped {
        std::panic::resume_unwind(p);
    }
});

fn decode_everything(data: &[u8]) {
    // 1. Sniff and probe every input.
    let _ = sex_codecs::sniff(data);
    let _ = sex_codecs::probe(data);

    // 2. One-shot decode under a viewer surface quota and the photo quota.
    let _ = sex_codecs::decode(data, &Limits::SURFACE);
    let _ = sex_codecs::decode(data, &Limits::PHOTO);

    // 3. Decode into a caller-provided surface.
    let mut surface = vec![0u32; 800 * 600];
    let _ = sex_codecs::decode_into(data, &Limits::SURFACE, &mut surface);

    // 4. Streaming animation: advance several frames so blending, disposal,
    //    looping and reset paths all run.
    if let Ok(mut anim) = AnimationDecoder::open(data, &Limits::SURFACE) {
        let count = anim.width().saturating_mul(anim.height());
        if count > 0 && count <= Limits::SURFACE.max_pixels {
            let mut canvas = vec![0u32; count];
            for _ in 0..8 {
                if anim.next_frame(&mut canvas).is_err() {
                    break;
                }
            }
            let _ = anim.reset();
            let _ = anim.next_frame(&mut canvas);
        }
    }

    // 5. Container and bitstream parsers directly (public API).
    let _ = sex_codecs::webp::riff::demux_webp(data);
    let _ = sex_codecs::isobmff::box_parser::read_box_header(data, 0);
    if let Ok(meta) = sex_codecs::isobmff::MiafMeta::parse(data) {
        let _ = meta.get_properties_for(meta.primary_item_id);
        let mut item = Vec::new();
        let _ = meta.get_item_bytes(data, meta.primary_item_id, &mut item);
        let _ = sex_codecs::avif::decode::find_sequence_header(&item);
    }
    let _ = sex_codecs::heic::nal::parse_hvcc(data);
    let mut rbsp = Vec::new();
    let _ = sex_codecs::heic::nal::unescape_rbsp(data, &mut rbsp);
    let _ = sex_codecs::heic::nal::parse_sps(&rbsp);
    let _ = sex_codecs::avif::obu::parse_sequence_header(data);
    let _ = sex_codecs::avif::decode::find_sequence_header(data);

    // 6. Structured transform state machines over arbitrary buffers.
    let mut u = arbitrary::Unstructured::new(data);
    if let Ok(t) = TransformInput::arbitrary(&mut u) {
        let w = t.w as usize + 1;
        let h = t.h as usize + 1;
        let count = w.saturating_mul(h).min(4096);
        let src: Vec<u32> = t.pixels.chunks_exact(4).take(count).map(|c| {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        }).collect();
        if src.len() == count {
            if let Ok((nw, nh, out)) = sex_codecs::isobmff::apply_irot(&src, w, h, t.angle) {
                let mut mirrored = out;
                sex_codecs::isobmff::apply_imir(&mut mirrored, nw, nh, t.axis);
            }
            let clap = sex_codecs::isobmff::CleanAperture {
                width_n: t.clap.0, width_d: t.clap.1,
                height_n: t.clap.2, height_d: t.clap.3,
                horiz_off_n: t.clap.4, horiz_off_d: t.clap.5,
                vert_off_n: t.clap.6, vert_off_d: t.clap.7,
            };
            let _ = sex_codecs::isobmff::apply_clap(&src, w, h, &clap);
        }
    }
}
