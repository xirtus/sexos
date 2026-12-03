// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Host-only R535 `COPY_SERVER_RESERVED_PDES` request and reply codec.
//!
//! NVIDIA 535.113.01 `ctrl90f1.h` fixes the parameter block at 184 bytes:
//! 40-byte header and six 24-byte level slots. Nouveau v6.13 sends two or
//! three local-VRAM levels. This module does not allocate a VAS, pin a table,
//! publish a root, or authorize channel promotion.

use core::ops::Range;
use crate::{rd32, wr32, wr64, Error};

pub const COMMAND: u32 = 0x90f1_0106;
pub const PARAM_BYTES: usize = 184;
pub const FRAME_BYTES: usize = 24 + PARAM_BYTES;
pub const PAGE_COVERAGE: u64 = 0x2000_0000;
const LEVEL_OFFSET: usize = 24 + 40;
const LEVEL_BYTES: usize = 24;
const MAX_VRAM_ADDRESS: u64 = 1 << 37;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    /// Physical address of an owned, initialized local-VRAM directory.
    pub physical: u64,
    /// The byte extent to copy from that directory, not its allocation size.
    pub bytes: u64,
    /// R535 local-VRAM aperture is 1 for the Nouveau golden/child VMM path.
    pub aperture: u32,
    pub page_shift: u8,
}

/// A caller-selected, already allocated `FERMI_VASPACE_A` and its reserved
/// virtual interval. The caller must retain the VAS and all physical table
/// pages through a verified teardown/reset. Codec validation cannot prove
/// physical ownership or live PTE contents.
pub struct Plan<'a> {
    pub client: u32,
    pub vas: u32,
    pub reserved: Range<u64>,
    pub levels: &'a [Level],
}

pub struct Frame { bytes: [u8; FRAME_BYTES] }

impl Frame {
    pub fn bytes(&self) -> &[u8; FRAME_BYTES] { &self.bytes }

    /// Parse the full R535 in/out control reply. The accepted v6 raw pairs
    /// echo all 184 input bytes. A changed parameter or short reply is not a
    /// receipt, even if RM reports status zero.
    pub fn parse_reply(&self, reply: &[u8]) -> Result<Receipt, Error> {
        if reply.len() != FRAME_BYTES || reply[..12] != self.bytes[..12]
            || rd32(reply, 16) != Some(PARAM_BYTES as u32) {
            return Err(Error::Gsp("uncorrelated reserved PDE reply"));
        }
        match rd32(reply, 12) {
            Some(0) => {},
            Some(status) => return Err(Error::Rm { what: COMMAND, status }),
            None => return Err(Error::Gsp("missing reserved PDE status")),
        }
        if reply[20..] != self.bytes[20..] {
            return Err(Error::Gsp("reserved PDE reply changed input levels"));
        }
        Ok(Receipt { client: rd32(reply, 0).unwrap(), vas: rd32(reply, 4).unwrap() })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt { client: u32, vas: u32 }

impl Receipt {
    pub fn client(self) -> u32 { self.client }
    pub fn vas(self) -> u32 { self.vas }
}

/// Encode only Nouveau's R535 2/3-level local-VRAM variant. It uses
/// `hSubDevice=0, subDeviceId=0`, an inclusive `virtAddrHi`, and zeroes all
/// unused level slots and ABI padding. This operation performs no RM call.
pub fn encode(plan: Plan<'_>) -> Result<Frame, Error> {
    if plan.client == 0 || plan.vas == 0 || plan.client == plan.vas
        || !(2..=3).contains(&plan.levels.len())
        || plan.reserved.start == 0
        || plan.reserved.start % PAGE_COVERAGE != 0
        || plan.reserved.end <= plan.reserved.start
        || plan.reserved.end > 1 << 40
        || plan.reserved.end % PAGE_COVERAGE != 0
        || plan.reserved.end - plan.reserved.start != PAGE_COVERAGE {
        return Err(Error::Gsp("invalid reserved PDE VAS/range"));
    }
    const SHIFTS: [u8; 3] = [47, 38, 29];
    const SIZES: [u64; 3] = [0x20, 0x1000, 0x1000];
    for (index, level) in plan.levels.iter().enumerate() {
        if level.physical == 0 || level.physical % 4096 != 0
            || level.bytes != SIZES[index] || level.page_shift != SHIFTS[index]
            || level.aperture != 1
            || !level.physical.checked_add(level.bytes)
                .is_some_and(|end| end <= MAX_VRAM_ADDRESS) {
            return Err(Error::Gsp("invalid reserved PDE level"));
        }
    }
    let mut bytes = [0u8; FRAME_BYTES];
    wr32(&mut bytes, 0, plan.client);
    wr32(&mut bytes, 4, plan.vas);
    wr32(&mut bytes, 8, COMMAND);
    wr32(&mut bytes, 16, PARAM_BYTES as u32);
    let params = 24;
    wr64(&mut bytes, params + 8, PAGE_COVERAGE);
    wr64(&mut bytes, params + 16, plan.reserved.start);
    wr64(&mut bytes, params + 24, plan.reserved.end - 1);
    wr32(&mut bytes, params + 32, plan.levels.len() as u32);
    for (index, level) in plan.levels.iter().enumerate() {
        let offset = LEVEL_OFFSET + index * LEVEL_BYTES;
        wr64(&mut bytes, offset, level.physical);
        wr64(&mut bytes, offset + 8, level.bytes);
        wr32(&mut bytes, offset + 16, level.aperture);
        bytes[offset + 20] = level.page_shift;
    }
    Ok(Frame { bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    const V6_CHILD: &[u8; FRAME_BYTES] =
        include_bytes!("../tests/fixtures/r535_reserved_pdes_v6_child_request.bin");
    const V6_CHILD_REPLY: &[u8; FRAME_BYTES] =
        include_bytes!("../tests/fixtures/r535_reserved_pdes_v6_child_reply.bin");

    fn raw_levels() -> [Level; 3] {
        [Level { physical: 0x1f28_c5000, bytes: 0x20, aperture: 1, page_shift: 47 },
         Level { physical: 0x1f28_b1000, bytes: 0x1000, aperture: 1, page_shift: 38 },
         Level { physical: 0x1f28_b4000, bytes: 0x1000, aperture: 1, page_shift: 29 }]
    }

    #[test]
    fn matches_accepted_v6_raw_child_control_exactly() {
        // These are a *child* VAS, never evidence of the missing golden root.
        let levels = raw_levels();
        let frame = encode(Plan { client: 0xc1d0_0002, vas: 0x90f1_0000,
            reserved: 0x1_0000_0000..0x1_2000_0000, levels: &levels }).unwrap();
        assert_eq!(frame.bytes(), V6_CHILD);
        assert_eq!(frame.parse_reply(V6_CHILD_REPLY).unwrap().vas(), 0x90f1_0000);
    }

    #[test]
    fn rejects_wrong_reply_identity_status_or_mutated_level() {
        let levels = raw_levels();
        let frame = encode(Plan { client: 0xc1d0_0002, vas: 0x90f1_0000,
            reserved: 0x1_0000_0000..0x1_2000_0000, levels: &levels }).unwrap();
        let mut reply = *frame.bytes();
        wr32(&mut reply, 4, 0x90f1_0001);
        assert!(frame.parse_reply(&reply).is_err());
        reply = *frame.bytes();
        wr32(&mut reply, 12, 31);
        assert!(matches!(frame.parse_reply(&reply), Err(Error::Rm { status: 31, .. })));
        reply = *frame.bytes();
        reply[LEVEL_OFFSET] ^= 1;
        assert!(frame.parse_reply(&reply).is_err());
        assert!(frame.parse_reply(&reply[..FRAME_BYTES - 1]).is_err());
    }

    #[test]
    fn rejects_nonlocal_aperture_and_non_owned_shape() {
        let mut levels = raw_levels();
        levels[0].aperture = 2;
        assert!(encode(Plan { client: 0xc1d0_0002, vas: 0x90f1_0000,
            reserved: 0x1_0000_0000..0x1_2000_0000, levels: &levels }).is_err());
        levels[0].aperture = 1;
        levels[1].page_shift = 29;
        assert!(encode(Plan { client: 0xc1d0_0002, vas: 0x90f1_0000,
            reserved: 0x1_0000_0000..0x1_2000_0000, levels: &levels }).is_err());
        levels[1].page_shift = 38;
        assert!(encode(Plan { client: 0xc1d0_0002, vas: 0x90f1_0000,
            reserved: 0x1_0000_0001..0x1_2000_0000, levels: &levels }).is_err());
        assert!(encode(Plan { client: 0xc1d0_0002, vas: 0x90f1_0000,
            reserved: 0x1_0000_0000..0x1_4000_0000, levels: &levels }).is_err());
    }

    #[test]
    fn two_level_variant_zeroes_every_unused_slot() {
        let levels = raw_levels();
        let frame = encode(Plan { client: 0xc1d0_0002, vas: 0x90f1_0000,
            reserved: 0x1_0000_0000..0x1_2000_0000, levels: &levels[..2] }).unwrap();
        assert_eq!(rd32(frame.bytes(), 24 + 32), Some(2));
        assert!(frame.bytes()[LEVEL_OFFSET + 2 * LEVEL_BYTES..].iter().all(|&b| b == 0));
    }
}
