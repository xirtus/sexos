// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Offline R535 GA104 display DMA channel setup for a fresh coherent 4 KiB
//! pushbuffer. The memory owner must keep each DMA page pinned and mapped to
//! this GPU for the entire channel lifetime, including failed setup recovery.
use crate::{rd32, rm, wr32, wr64, Error};

pub const PUSHBUFFER_CONTROL: u32 = 0x2080_0a58;
pub const DISPLAY_ROOT_CLASS: u32 = 0xc670;

#[derive(Clone, Copy)]
pub enum Channel {
    Core,
    Window(u8),
}

/// Send the control to the firmware's internal subdevice first. Allocate the
/// channel under the caller's GA102_DISP root only after the control succeeds.
pub struct Setup {
    pub pushbuffer: [u8; 40],
    pub alloc: [u8; rm::ALLOC_HDR + 32],
}

pub fn fresh_coherent_channel(
    channel: Channel,
    windows: u32,
    client: u32,
    display_root: u32,
    dma_page: u64,
) -> Result<Setup, Error> {
    let (class, instance) = match channel {
        Channel::Core => (0xc67d, 0),
        Channel::Window(w) if w < 8 && windows & (1 << w) != 0 => (0xc67e, u32::from(w)),
        Channel::Window(_) => return Err(Error::Gsp("unavailable GA104 display window")),
    };
    // Use only a low contiguous page from the GPU DMA mapping.
    if client == 0
        || display_root == 0
        || dma_page == 0
        || dma_page & 0xfff != 0
        || dma_page >= 1 << 40
    {
        return Err(Error::Gsp("invalid display DMA channel inputs"));
    }
    let mut pushbuffer = [0; 40];
    wr32(&mut pushbuffer, 0, 1); // ADDR_SYSMEM
    wr64(&mut pushbuffer, 8, dma_page);
    wr64(&mut pushbuffer, 16, 4095); // inclusive limit relative to base
    wr32(&mut pushbuffer, 24, 1); // cache snoop
    wr32(&mut pushbuffer, 28, class);
    wr32(&mut pushbuffer, 32, instance);
    pushbuffer[36] = 1;
    let mut params = [0; 32]; // fresh PUT/GET offset = 0
    wr32(&mut params, 0, instance);
    let mut alloc = [0; rm::ALLOC_HDR + 32];
    rm::alloc_request(
        &mut alloc,
        client,
        display_root,
        (class << 16) | instance,
        class,
        &params,
    );
    Ok(Setup { pushbuffer, alloc })
}

impl Setup {
    /// After the RPC layer verifies the RM_ALLOC function and transport status,
    /// check the correlated allocation header. No returned class params needed.
    pub fn check_alloc_reply(&self, reply: &[u8]) -> Result<(), Error> {
        if reply.len() < rm::ALLOC_HDR || reply[..16] != self.alloc[..16] {
            return Err(Error::Gsp("mismatched display DMA allocation reply"));
        }
        let status = rd32(reply, 16).unwrap();
        if status != 0 {
            return Err(Error::Rm {
                what: rd32(&self.alloc, 12).unwrap(),
                status,
            });
        }
        Ok(())
    }
}
