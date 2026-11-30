// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The root table: constant buffer 0 of every Satin dispatch, laid out as Bobbin's
//! compiled shaders read it (`sex_bobbin::abi`).

use sex_bobbin::abi;

pub const WORDS: usize = abi::ROOT_SIZE as usize / 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Binding,
    PushTooLarge,
    /// Storage buffers start on 16 bytes (minStorageBufferOffsetAlignment), which
    /// Bobbin's 16-byte loads rely on.
    Align,
}

pub struct Root(pub [u32; WORDS]);

impl Default for Root {
    fn default() -> Self {
        Root([0; WORDS])
    }
}

impl Root {
    pub fn set_groups(&mut self, g: [u32; 3]) {
        let o = abi::NUM_GROUPS as usize / 4;
        self.0[o..o + 3].copy_from_slice(&g);
    }

    /// `vkCmdBindDescriptorSets` for a storage buffer in set 0.
    pub fn set_buffer(&mut self, binding: u32, address: u64, bytes: u32) -> Result<(), Error> {
        if binding >= abi::MAX_BINDINGS {
            return Err(Error::Binding);
        }
        if address % 16 != 0 {
            return Err(Error::Align);
        }
        let o = (abi::BUFFERS as usize + 8 * binding as usize) / 4;
        self.0[o] = address as u32;
        self.0[o + 1] = (address >> 32) as u32;
        self.0[abi::BUFFER_SIZES as usize / 4 + binding as usize] = bytes;
        Ok(())
    }

    /// `vkCmdPushConstants`.
    pub fn set_push(&mut self, offset: u32, data: &[u32]) -> Result<(), Error> {
        if offset % 4 != 0 || offset as usize + data.len() * 4 > abi::PUSH_MAX as usize {
            return Err(Error::PushTooLarge);
        }
        let o = (abi::PUSH as usize + offset as usize) / 4;
        self.0[o..o + data.len()].copy_from_slice(data);
        Ok(())
    }
}
