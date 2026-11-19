// SPDX-License-Identifier: GPL-3.0-only
//! Inputs found by libFuzzer (`fuzz_sex_codecs`) that once panicked.
//! Each must now return an error or succeed, never panic.

use sex_codecs::{decode, Error, Limits};

/// Fuzz D-1 #1: a mutated animated WebP whose bytes reached `parse_hvcc`
/// directly. Its `bit_depth_luma_minus8` ue(v) was 248, so the old
/// `bit_depth_minus8 + 8` overflowed u8 (panic in debug builds).
#[test]
fn hostile_hvcc_payload_does_not_panic() {
    let data: &[u8] = include_bytes!("../../../fuzz/repros/round-ds-3/sex-codecs-hvcc-parse-sps-u8-overflow.bin");
    let mut rbsp = Vec::new();
    let _ = sex_codecs::heic::nal::unescape_rbsp(data, &mut rbsp);
    let _ = sex_codecs::heic::nal::parse_sps(&rbsp);
    let _ = sex_codecs::heic::nal::parse_hvcc(data);
    // As a whole file it is a WebP; decoding must not panic either.
    let _ = decode(data, &Limits::PHOTO);
}

/// Fuzz D-1 #2: a mutated AVIF whose AV1 item makes rusty_av1d panic inside
/// `rav1d_submit_frame`. The crate's catch_unwind guard turns that into
/// `Error::Avif`; on the host test runner the default panic hook lets the
/// unwind through, so this must return an error rather than panic.
#[test]
fn rusty_av1d_panic_is_caught_as_error() {
    let data: &[u8] = include_bytes!("../../../fuzz/repros/round-ds-3/sex-codecs-rusty_av1d-submit-frame-panic.avif");
    match decode(data, &Limits::PHOTO) {
        Ok(_) => {}
        Err(e) => assert_eq!(e, Error::Avif),
    }
}

/// Fuzz D-1 #3: an iloc that claims `u32::MAX` items made the parser attempt a
/// 40 * (2^32 - 1) byte reservation (the ItemLocation size times the lying
/// count). The count is now refused as corrupt before any reservation.
#[test]
fn hostile_iloc_item_count_is_refused_before_reserving() {
    let data: &[u8] = include_bytes!("../../../fuzz/repros/round-ds-3/sex-codecs-iloc-item-count-alloc.bin");
    let _ = sex_codecs::probe(data);
    let _ = sex_codecs::isobmff::MiafMeta::parse(data);
    let _ = decode(data, &Limits::PHOTO);
}
