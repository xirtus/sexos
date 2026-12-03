// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Offline method values for the first 4x4 GA104 RGBA8 clear control.
//!
//! Offsets and fields follow NVIDIA 535.113.01 clc797.h. The Mesa 25.0.3
//! references are nvk_cmd_draw.c (linear color target and surface clip),
//! nvk_cmd_clear.c (rectangle, clear values, and MME-emitted clear payload),
//! nvk_cmd_buffer.c (render wait), and nil_formats.csv (R8G8B8A8_UNORM
//! to A8B8G8R8).
//!
//! These method/value pairs are a comparison reference for a decoded
//! capture. The last pair describes the method emitted inside NVK's MME
//! macro. It is not a direct push instruction or a full GR state sequence.

use crate::{
    graphics_offscreen::{valid_page_va, PAGE},
    Error,
};

pub const PITCH_LAYOUT: u32 = 1 << 12;
pub const RGBA8_UNORM: u32 = 0xd5;
pub const WIDTH: usize = 4;
pub const HEIGHT: usize = 4;
pub const ROW_BYTES: usize = WIDTH * 4;
pub const PITCH_BYTES: usize = 128;
pub const PIXEL_BYTES: usize = ROW_BYTES * HEIGHT;
pub const FERMI8_GOB_BYTES: usize = 64 * 8;
const CLEAR_TARGET_ZERO_RGBA: (u32, u32) = (0x19d0, 0x3c);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClearState {
    gpu_va: u64,
    rgba: [bool; 4],
}

impl ClearState {
    /// Validate a single page-aligned target in the private offscreen VAS
    /// layout. Test colors use channel endpoints to give exact UNORM bytes.
    /// At least one channel must differ from the CPU-staged zero target.
    pub fn validate(
        gpu_va: u64,
        format: u32,
        memory: u32,
        pitch: u32,
        height: u32,
        rgba: [bool; 4],
    ) -> Result<Self, Error> {
        valid_page_va(gpu_va)?;
        if format != RGBA8_UNORM || memory != PITCH_LAYOUT {
            return Err(Error::Gsp("unsupported offscreen clear format or layout"));
        }
        if pitch != PITCH_BYTES as u32 || height != HEIGHT as u32 {
            return Err(Error::Gsp("unsupported offscreen clear pitch or height"));
        }
        if rgba == [false; 4] {
            return Err(Error::Gsp("offscreen clear color matches zero staging"));
        }
        Ok(Self { gpu_va, rgba })
    }

    /// Known register values for an uncompressed, single-sample target 0,
    /// layer 0. Order groups related registers for capture comparison.
    pub fn methods(&self) -> [(u32, u32); 22] {
        let [r, g, b, a] = self.rgba.map(|on| f32::from(u8::from(on)).to_bits());
        [
            (0x0800, (self.gpu_va >> 32) as u32), // SET_COLOR_TARGET_A
            (0x0804, self.gpu_va as u32),         // SET_COLOR_TARGET_B
            (0x0808, PITCH_BYTES as u32),         // SET_COLOR_TARGET_WIDTH
            (0x080c, HEIGHT as u32),              // SET_COLOR_TARGET_HEIGHT
            (0x0810, RGBA8_UNORM),                // SET_COLOR_TARGET_FORMAT
            (0x0814, PITCH_LAYOUT),               // SET_COLOR_TARGET_MEMORY
            (0x0818, 1),                          // SET_COLOR_TARGET_THIRD_DIMENSION
            (0x081c, 0),                          // SET_COLOR_TARGET_ARRAY_PITCH
            (0x0820, 0),                          // SET_COLOR_TARGET_LAYER
            (0x19e0, 0),                          // SET_COLOR_COMPRESSION
            (0x15d0, 0),                          // SET_ANTI_ALIAS, MODE_1X1
            (0x121c, 1),                          // SET_CT_SELECT
            (0x0ff4, (WIDTH as u32) << 16),       // SET_SURFACE_CLIP_HORIZONTAL
            (0x0ff8, (HEIGHT as u32) << 16),      // SET_SURFACE_CLIP_VERTICAL
            (0x10f8, 1 << 4),                     // SET_CLEAR_SURFACE_CONTROL
            (0x0d80, r),                          // SET_COLOR_CLEAR_VALUE(0)
            (0x0d84, g),                          // SET_COLOR_CLEAR_VALUE(1)
            (0x0d88, b),                          // SET_COLOR_CLEAR_VALUE(2)
            (0x0d8c, a),                          // SET_COLOR_CLEAR_VALUE(3)
            (0x0d6c, (WIDTH as u32) << 16),       // SET_CLEAR_RECT_HORIZONTAL
            (0x0d70, (HEIGHT as u32) << 16),      // SET_CLEAR_RECT_VERTICAL
            CLEAR_TARGET_ZERO_RGBA,               // CLEAR_SURFACE from MME
        ]
    }

    /// Reference tail for a prospective SexOS clear, starting at the effective
    /// MME-emitted clear. NVK uses a render wait for attachment writes. The
    /// following C797 report releases a one-word token with both flush-disable
    /// bits clear. This describes a proposed sequence for comparison against
    /// a decoded capture and does not establish PRAMIN visibility.
    pub fn completion_methods(&self, fence_va: u64, token: u32) -> Result<[(u32, u32); 7], Error> {
        valid_page_va(fence_va)?;
        if token == 0 || fence_va == self.gpu_va {
            return Err(Error::Gsp("invalid offscreen clear fence"));
        }
        Ok([
            CLEAR_TARGET_ZERO_RGBA,            // CLEAR_SURFACE from MME
            (0x0110, 0),                       // WAIT_FOR_IDLE
            (0x0158, token),                   // SET_REPORT_SEMAPHORE_PAYLOAD_LOWER
            (0x015c, 0),                       // SET_REPORT_SEMAPHORE_PAYLOAD_UPPER
            (0x0160, fence_va as u32),         // SET_REPORT_SEMAPHORE_ADDRESS_LOWER
            (0x0164, (fence_va >> 32) as u32), // SET_REPORT_SEMAPHORE_ADDRESS_UPPER
            (0x0168, 1 << 13),                 // REPORT_SEMAPHORE_EXECUTE
        ])
    }

    /// Compare a captured completion tail and the corresponding readback.
    /// The caller supplies the effective C797 methods from a single capture
    /// interval, with fence observations before publication and after ordered
    /// completion, and the physical target bytes from that same interval.
    /// The target must have been staged to zero. Check that its row padding
    /// and page tail are still zero after the clear. This comparison grants
    /// no publication, synchronization or retirement authority.
    pub fn verify_fenced_readback(
        &self,
        fence_va: u64,
        token: u32,
        methods: &[(u32, u32)],
        fence_words: [u32; 2],
        target: &[u8; PAGE as usize],
    ) -> Result<[u8; PIXEL_BYTES], Error> {
        if fence_words[0] == token
            || fence_words[1] != token
            || methods != self.completion_methods(fence_va, token)?
        {
            return Err(Error::Gsp("incomplete offscreen clear capture"));
        }
        let (rows, tail) = target.split_at(HEIGHT * PITCH_BYTES);
        if rows
            .chunks_exact(PITCH_BYTES)
            .any(|row| row[ROW_BYTES..].iter().any(|&byte| byte != 0))
            || tail.iter().any(|&byte| byte != 0)
        {
            return Err(Error::Gsp("offscreen clear changed target guard bytes"));
        }
        self.verify_readback(target)
    }

    /// Check every pixel in the pitch-linear target and pack the four rows
    /// into the 64-byte oracle comparison layout.
    pub fn verify_readback(
        &self,
        target: &[u8; PAGE as usize],
    ) -> Result<[u8; PIXEL_BYTES], Error> {
        let pixel = self.rgba.map(|on| if on { 255 } else { 0 });
        let mut packed = [0; PIXEL_BYTES];
        for (row, output) in packed.chunks_exact_mut(ROW_BYTES).enumerate() {
            let offset = row * PITCH_BYTES;
            let input = &target[offset..offset + ROW_BYTES];
            if input.chunks_exact(4).any(|actual| actual != pixel) {
                return Err(Error::Gsp("offscreen clear pixel mismatch"));
            }
            output.copy_from_slice(input);
        }
        Ok(packed)
    }
}

/// Comparison model for NVK 25.0.3's optimal-tiled 4x4 RGBA8 attachment.
///
/// This is intentionally distinct from `ClearState`'s pitch-linear target.
/// Mesa NIL selects one Fermi8 64x8 GOB for this one-mip image; NVK writes
/// width=16 (dwords), array pitch=128 (dwords), and memory layout=0.
/// It is not a complete C797 initialization or an executable clear packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TiledClearState(ClearState);

impl TiledClearState {
    pub fn validate(gpu_va: u64, format: u32, memory: u32, pitch: u32,
        height: u32, rgba: [bool; 4]) -> Result<Self, Error> {
        valid_page_va(gpu_va)?;
        if format != RGBA8_UNORM || memory != 0 || pitch != 64 || height != HEIGHT as u32 {
            return Err(Error::Gsp("unsupported tiled offscreen clear layout"));
        }
        if rgba == [false; 4] {
            return Err(Error::Gsp("offscreen clear color matches zero staging"));
        }
        Ok(Self(ClearState { gpu_va, rgba }))
    }

    /// Effective C797 state values to compare with a producer/EXEC/ring join.
    /// The clear method remains MME-emitted, not a direct push instruction.
    pub fn methods(&self) -> [(u32, u32); 22] {
        let mut methods = self.0.methods();
        methods[2].1 = 16; // SET_COLOR_TARGET_WIDTH, GOB width in dwords
        methods[5].1 = 0;  // SET_COLOR_TARGET_MEMORY, block-linear
        methods[7].1 = 128; // SET_COLOR_TARGET_ARRAY_PITCH, 512 bytes in dwords
        methods
    }

    /// A raw target page alone is not a completion witness. Require the
    /// source-backed clear/wait/release tail and a distinct before/after
    /// semaphore before interpreting its pixels.
    pub fn verify_fenced_readback(&self, fence_va: u64, token: u32,
        methods: &[(u32, u32)], fence_words: [u32; 2],
        target: &[u8; PAGE as usize]) -> Result<[u8; PIXEL_BYTES], Error> {
        if fence_words[0] == token || fence_words[1] != token
            || methods != self.0.completion_methods(fence_va, token)? {
            return Err(Error::Gsp("incomplete tiled offscreen clear capture"));
        }
        self.verify_readback(target)
    }

    /// Decode a raw PRAMIN page after a separately proven render fence.
    /// The entire 512-byte GOB belongs to the image; only writes beyond it
    /// violate the page guard. Unused texels need an actual GPU reference
    /// before their unchanged state can be required.
    /// Mesa 25.0.3 `src/nouveau/nil/copy.rs` gives the Fermi8 bit interleave
    /// x5 y2 y1 x4 y0 x3 x2 x1 x0 for byte coordinates within one GOB.
    pub fn verify_readback(&self, target: &[u8; PAGE as usize])
        -> Result<[u8; PIXEL_BYTES], Error> {
        let pixel = self.0.rgba.map(|on| if on { 255 } else { 0 });
        let mut packed = [0; PIXEL_BYTES];
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                for component in 0..4 {
                    let xb = x * 4 + component;
                    let at = (xb & 15) | ((y & 1) << 4) | ((xb & 16) << 1)
                        | ((y & 2) << 5) | ((xb & 32) << 3);
                    if target[at] != pixel[component] {
                        return Err(Error::Gsp("tiled offscreen clear pixel mismatch"));
                    }
                    packed[(y * WIDTH + x) * 4 + component] = target[at];
                }
            }
        }
        if target[FERMI8_GOB_BYTES..].iter().any(|byte| *byte != 0) {
            return Err(Error::Gsp("tiled offscreen clear changed guard bytes"));
        }
        Ok(packed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLOR: [bool; 4] = [true, false, false, true];

    fn state(va: u64) -> ClearState {
        ClearState::validate(va, RGBA8_UNORM, PITCH_LAYOUT, 128, 4, COLOR).unwrap()
    }

    #[test]
    fn c797_clear_state_uses_exact_r535_fields() {
        assert_eq!(
            state(0xa5_7856_3000).methods(),
            [
                (0x0800, 0xa5),
                (0x0804, 0x7856_3000),
                (0x0808, 128),
                (0x080c, 4),
                (0x0810, 0xd5),
                (0x0814, 0x1000),
                (0x0818, 1),
                (0x081c, 0),
                (0x0820, 0),
                (0x19e0, 0),
                (0x15d0, 0),
                (0x121c, 1),
                (0x0ff4, 0x0004_0000),
                (0x0ff8, 0x0004_0000),
                (0x10f8, 0x10),
                (0x0d80, 0x3f80_0000),
                (0x0d84, 0),
                (0x0d88, 0),
                (0x0d8c, 0x3f80_0000),
                (0x0d6c, 0x0004_0000),
                (0x0d70, 0x0004_0000),
                (0x19d0, 0x3c),
            ],
        );
        let max = state((1 << 40) - PAGE).methods();
        assert_eq!(&max[..2], &[(0x0800, 0xff), (0x0804, 0xffff_f000)]);
    }

    #[test]
    fn rejects_unaligned_and_unrepresentable_addresses() {
        for va in [0, PAGE - 128, PAGE + 128, 1 << 40, u64::MAX & !(PAGE - 1)] {
            assert!(ClearState::validate(va, RGBA8_UNORM, PITCH_LAYOUT, 128, 4, COLOR).is_err());
        }
    }

    #[test]
    fn rejects_unsupported_formats_layouts_and_dimensions() {
        for (format, layout, pitch, height) in [
            (0xcf, PITCH_LAYOUT, 128, 4),                    // BGRA
            (0x100 | RGBA8_UNORM, PITCH_LAYOUT, 128, 4),     // format overflow
            (RGBA8_UNORM, 0, 128, 4),                        // blocklinear
            (RGBA8_UNORM, PITCH_LAYOUT | (1 << 4), 128, 4),  // non-default GOB
            (RGBA8_UNORM, PITCH_LAYOUT | (1 << 16), 128, 4), // depth
            (RGBA8_UNORM, PITCH_LAYOUT, 16, 4),              // packed width in bytes
            (RGBA8_UNORM, PITCH_LAYOUT, 127, 4),
            (RGBA8_UNORM, PITCH_LAYOUT, 256, 4),
            (RGBA8_UNORM, PITCH_LAYOUT, 128, 0),
            (RGBA8_UNORM, PITCH_LAYOUT, 128, 5),
            (RGBA8_UNORM, PITCH_LAYOUT, 128, 1 << 17),
        ] {
            assert!(ClearState::validate(PAGE, format, layout, pitch, height, COLOR).is_err());
        }
    }

    #[test]
    fn rejects_cpu_zero_staging_as_clear_evidence() {
        assert!(ClearState::validate(PAGE, RGBA8_UNORM, PITCH_LAYOUT, 128, 4, [false; 4]).is_err());
        assert!(state(PAGE).verify_readback(&[0; PAGE as usize]).is_err());
    }

    #[test]
    fn fenced_capture_requires_clear_wait_and_flush_enabled_release() {
        let state = state(PAGE);
        let fence_va = 0xa5_7856_3000;
        let token = 7;
        let methods = state.completion_methods(fence_va, token).unwrap();
        assert_eq!(
            methods,
            [
                (0x19d0, 0x3c),
                (0x0110, 0),
                (0x0158, 7),
                (0x015c, 0),
                (0x0160, 0x7856_3000),
                (0x0164, 0xa5),
                (0x0168, 0x2000),
            ]
        );
        let mut page = [0; PAGE as usize];
        for row in 0..HEIGHT {
            let start = row * PITCH_BYTES;
            for pixel in page[start..start + ROW_BYTES].chunks_exact_mut(4) {
                pixel.copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let compare = |methods: &[(u32, u32)], words| {
            state.verify_fenced_readback(fence_va, token, methods, words, &page)
        };
        for before in [0, 0xfeed] {
            assert_eq!(
                compare(&methods, [before, token]).unwrap(),
                [255, 0, 0, 255].repeat(WIDTH * HEIGHT).as_slice()
            );
        }
        for fence_words in [[0, 0], [token, token], [0xfeed, 0xfeed]] {
            assert!(compare(&methods, fence_words).is_err());
        }
        assert!(compare(&methods[1..], [0xfeed, token]).is_err());
        let mut reordered = methods;
        reordered.swap(0, 1);
        assert!(compare(&reordered, [0xfeed, token]).is_err());
        let mut no_rop_flush = methods;
        no_rop_flush[6].1 |= 1 << 18;
        assert!(compare(&no_rop_flush, [0xfeed, token]).is_err());
        assert!(state.completion_methods(PAGE, token).is_err());
        assert!(state.completion_methods(fence_va, 0).is_err());
        for offset in [
            ROW_BYTES,
            (HEIGHT - 1) * PITCH_BYTES + ROW_BYTES,
            HEIGHT * PITCH_BYTES,
            PAGE as usize - 1,
        ] {
            let mut corrupted = page;
            corrupted[offset] = 1;
            assert!(state.verify_readback(&corrupted).is_ok());
            assert_eq!(
                state.verify_fenced_readback(fence_va, token, &methods, [0, token], &corrupted),
                Err(Error::Gsp("offscreen clear changed target guard bytes"))
            );
        }
    }

    #[test]
    fn compares_all_pitched_pixels_without_treating_padding_as_pixels() {
        let state = state(PAGE);
        let mut page = [0xa5; PAGE as usize];
        for row in 0..HEIGHT {
            let offset = row * PITCH_BYTES;
            for pixel in page[offset..offset + ROW_BYTES].chunks_exact_mut(4) {
                pixel.copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        assert_eq!(
            state.verify_readback(&page).unwrap(),
            [255, 0, 0, 255].repeat(16).as_slice(),
        );
        page[(HEIGHT - 1) * PITCH_BYTES + ROW_BYTES - 1] = 0;
        assert!(state.verify_readback(&page).is_err());
    }

    #[test]
    fn optimal_tiled_state_matches_nvk_target_fields_without_aliasing_linear() {
        let tiled = TiledClearState::validate(PAGE, RGBA8_UNORM, 0, 64, 4,
            [false, false, true, true]).unwrap();
        let methods = tiled.methods();
        assert_eq!(&methods[..10], &[
            (0x0800, 0), (0x0804, PAGE as u32), (0x0808, 16), (0x080c, 4),
            (0x0810, RGBA8_UNORM), (0x0814, 0), (0x0818, 1),
            (0x081c, 128), (0x0820, 0), (0x19e0, 0),
        ]);
        assert_ne!(methods, state(PAGE).methods());
        for (format, layout, pitch, height) in [
            (0xcf, 0, 64, 4), (RGBA8_UNORM, PITCH_LAYOUT, 64, 4),
            (RGBA8_UNORM, 0, 128, 4), (RGBA8_UNORM, 0, 64, 8),
        ] {
            assert!(TiledClearState::validate(PAGE, format, layout, pitch,
                height, [false, false, true, true]).is_err());
        }
    }

    #[test]
    fn fermi8_gob_readback_checks_pixels_and_page_guard() {
        let tiled = TiledClearState::validate(PAGE, RGBA8_UNORM, 0, 64, 4,
            [false, false, true, true]).unwrap();
        let mut page = [0; PAGE as usize];
        // Mesa NIL's 64x8 Fermi8 interleave places each 16-byte row at
        // 0x00, 0x10, 0x40 and 0x50 for this 4x4 RGBA8 image.
        for at in [0, 0x10, 0x40, 0x50] {
            for pixel in page[at..at + ROW_BYTES].chunks_exact_mut(4) {
                pixel.copy_from_slice(&[0, 0, 255, 255]);
            }
        }
        assert_eq!(tiled.verify_readback(&page).unwrap(),
            [0, 0, 255, 255].repeat(16).as_slice());
        let fence_va = 2 * PAGE;
        let token = 7;
        let completion = tiled.0.completion_methods(fence_va, token).unwrap();
        assert_eq!(tiled.verify_fenced_readback(fence_va, token, &completion,
            [0, token], &page).unwrap(), [0, 0, 255, 255].repeat(16).as_slice());
        assert_eq!(tiled.verify_fenced_readback(fence_va, token, &completion,
            [token, token], &page),
            Err(Error::Gsp("incomplete tiled offscreen clear capture")));
        for at in [FERMI8_GOB_BYTES, PAGE as usize - 1] {
            let mut corrupt = page;
            corrupt[at] = 1;
            assert_eq!(tiled.verify_readback(&corrupt),
                Err(Error::Gsp("tiled offscreen clear changed guard bytes")));
        }
        for at in [0x20, 0x60, FERMI8_GOB_BYTES - 1] {
            let mut changed = page;
            changed[at] = 1;
            assert!(tiled.verify_readback(&changed).is_ok());
        }
        page[0x50 + 2] = 0;
        assert_eq!(tiled.verify_readback(&page),
            Err(Error::Gsp("tiled offscreen clear pixel mismatch")));
    }
}
