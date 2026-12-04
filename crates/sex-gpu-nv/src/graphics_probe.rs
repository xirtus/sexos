// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! First GA104 GR command packet: bind AMPERE_B, no-op, release a fence.
//!
//! This prepares bytes only. The caller must allocate the `0xc797` object on
//! the selected channel, map both VA ranges, retain their backing through a
//! completed fence or verified channel teardown, and publish via GPFIFO/USERD
//! with the same barriers as the proven CE2 path. The x17 v7r3 NVK capture
//! proves the GPFIFO format but did not capture a 3D draw or GR execution.
//!
//! Method offsets and semaphore bitfields: NVIDIA 535.113.01 `clc797.h`
//! (`AMPERE_B`, `SET_OBJECT`, `NO_OPERATION`, and `REPORT_SEMAPHORE_*`).
//! Mesa 25.0.3 NVK uses 3D subchannel zero and binds the class with engine
//! ID zero in `nvk_push_draw_state_init`. Its event code uses the legacy
//! one-word report semaphore release. For the newer semaphore methods
//! below, the offsets and fields come from the C797 header.

use core::ops::Range;
use sex_satin::push::{self, Push};
use crate::Error;

/// AMPERE_B is the GA102/GA104/GA106 3D class (not GA100's AMPERE_A).
pub const AMPERE_B: u32 = 0xc797;
pub const SUBC_3D: u32 = 0;
pub const PACKET_WORDS: usize = 10;
pub const PACKET_BYTES: usize = PACKET_WORDS * 4;
const GPU_VA_LIMIT: u64 = 1 << 40;
const SET_OBJECT: u32 = 0x0000;
const NO_OPERATION: u32 = 0x0100;
const SET_REPORT_SEMAPHORE_PAYLOAD_LOWER: u32 = 0x0158;
const ONE_WORD_RELEASE: u32 = 1 << 13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphicsFencePacket {
    words: [u32; PACKET_WORDS],
    entry: u64,
    push_va: u64,
    fence_va: u64,
    token: u32,
}

impl GraphicsFencePacket {
    /// The caller must have allocated an `AMPERE_B` object on this channel.
    /// `SET_OBJECT` names the class (`0xc797`), while the RM allocation handle
    /// may differ; the existing CE2 path uses a separate RM handle too.
    /// `classes` is the R535 device class list. The ranges
    /// are already-mapped GPU VAs, not CPU pointers.
    pub fn prepare(classes: &[u32], push_va: u64, push_map: Range<u64>,
                   fence_va: u64, fence_map: Range<u64>, token: u32) -> Result<Self, Error> {
        if !classes.contains(&AMPERE_B) {
            return Err(Error::Gsp("GR class unavailable"));
        }
        Self::encode(push_va, push_map, fence_va, fence_map, token)
    }

    pub(crate) fn encode(
        push_va: u64, push_map: Range<u64>, fence_va: u64, fence_map: Range<u64>, token: u32,
    ) -> Result<Self, Error> {
        if token == 0 {
            return Err(Error::Gsp("GR fence token unavailable"));
        }
        if push_va & 3 != 0 || fence_va & 3 != 0
            || !contains(&push_map, push_va, PACKET_BYTES as u64)
            || !contains(&fence_map, fence_va, 4)
            || push_map.start < fence_map.end && fence_map.start < push_map.end
        {
            return Err(Error::Gsp("GR push or fence is outside isolated mapped VA"));
        }
        let entry = push::try_gp_entry(push_va, PACKET_WORDS as u32)
            .ok_or(Error::Gsp("GR GPFIFO entry is not representable"))?;
        let mut words = [0; PACKET_WORDS];
        let mut packet = Push::new(&mut words);
        packet.inc(SUBC_3D, SET_OBJECT, &[AMPERE_B])
            .map_err(|_| Error::Gsp("GR packet overflow"))?;
        packet.inc(SUBC_3D, NO_OPERATION, &[0])
            .map_err(|_| Error::Gsp("GR packet overflow"))?;
        // clc797.h: payload lower/upper, address lower/upper, execute are
        // consecutive methods. Execute: RELEASE, report NONE, one-word
        // structure, both flushes enabled (bits 18 and 19 clear).
        packet.inc(SUBC_3D, SET_REPORT_SEMAPHORE_PAYLOAD_LOWER,
                   &[token, 0, fence_va as u32, (fence_va >> 32) as u32, ONE_WORD_RELEASE])
            .map_err(|_| Error::Gsp("GR packet overflow"))?;
        debug_assert_eq!(packet.len(), PACKET_WORDS);
        Ok(Self { words, entry, push_va, fence_va, token })
    }

    pub fn words(&self) -> &[u32; PACKET_WORDS] { &self.words }
    pub fn ring_entry(&self) -> u64 { self.entry }
    pub fn push_va(&self) -> u64 { self.push_va }
    pub fn fence_va(&self) -> u64 { self.fence_va }
    pub fn token(&self) -> u32 { self.token }
}

fn contains(map: &Range<u64>, start: u64, bytes: u64) -> bool {
    map.start < map.end && map.end <= GPU_VA_LIMIT && start >= map.start
        && start.checked_add(bytes).is_some_and(|end| end <= map.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v7r3_transport_uses_bytes_in_the_second_word() {
        // x17 R535 v7r3 record 10: CHID 24, ring 6, same push VA in the
        // control (36 bytes) and copy (116 bytes) captures. These are CPU
        // readbacks, not a 3D execution reference.
        let va = 274_877_513_728;
        assert_eq!(push::try_gp_entry(va, 36 / 4).unwrap().to_le_bytes(),
                   [0x00, 0x00, 0xfa, 0xff, 0x3f, 0x24, 0x00, 0x00]);
        assert_eq!(push::try_gp_entry(va, 116 / 4).unwrap().to_le_bytes(),
                   [0x00, 0x00, 0xfa, 0xff, 0x3f, 0x74, 0x00, 0x00]);
    }

    #[test]
    fn gr_fence_packet_uses_r535_methods_and_rejects_unowned_ranges() {
        let push = 0x2000_0000;
        let fence = 0x2000_1000;
        let p = GraphicsFencePacket::prepare(&[AMPERE_B], push,
            push..push + 4096, fence, fence..fence + 4096, 7).unwrap();
        assert_eq!(*p.words(), [
            0x2001_0000, AMPERE_B, 0x2001_0040, 0,
            0x2005_0056, 7, 0, fence as u32, 0, 0x2000,
        ]);
        assert_eq!(p.ring_entry(), push::try_gp_entry(push, 10).unwrap());
        assert!(GraphicsFencePacket::prepare(&[], push, push..push + 4096,
            fence, fence..fence + 4096, 7).is_err());
        assert!(GraphicsFencePacket::prepare(&[AMPERE_B], push,
            push..push + 4096, push + 64, push..push + 4096, 7).is_err());
        assert!(GraphicsFencePacket::prepare(&[AMPERE_B], push,
            push..push + 32, fence, fence..fence + 4096, 7).is_err());
    }
}
