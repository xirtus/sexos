// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 kceGetDeviceCaps_IMPL reads physical LCE capabilities from the
//! internal subdevice. These bits describe an engine, not channel ownership.

use crate::{fifo::CopyRoute, rd32, rm, Clock, Error, Mmio};

#[derive(Debug, PartialEq, Eq)]
pub struct PhysicalCaps {
    pub engine_type: u32,
    pub table: [u8; 2],
}

impl PhysicalCaps {
    /// GRCE is synchronous with graphics. SYSMEM denotes actual transaction
    /// support; the separate READ/WRITE bits describe performance preferences.
    pub fn supports_async_sysmem_copy(&self) -> bool {
        self.table[0] & 0x21 == 0x20
    }
}

impl rm::Session<'_, '_> {
    pub fn physical_copy_caps(
        &mut self,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        info: &rm::StaticInfo,
        route: &CopyRoute,
    ) -> Result<PhysicalCaps, Error> {
        const CMD: u32 = 0x2080_2a07;
        if route.index >= 10 {
            return Err(Error::Gsp("invalid copy engine index"));
        }
        let engine = 9 + route.index;
        let mut params = [0; 8];
        params[..4].copy_from_slice(&engine.to_le_bytes());
        let mut req = [0; rm::CONTROL_HDR + 8];
        rm::control_request(
            &mut req,
            info.internal_client,
            info.internal_subdevice,
            CMD,
            &params,
        );
        let r = self.call(m, c, rm::FN_GSP_RM_CONTROL, &req)?;
        if r.len() < rm::CONTROL_HDR || r[..12] != req[..12] {
            return Err(Error::Gsp("unexpected physical CE caps reply"));
        }
        let status = rd32(r, 12).unwrap();
        if status != 0 {
            return Err(Error::Rm { what: CMD, status });
        }
        if r.len() != req.len()
            || rd32(r, 16) != Some(8)
            || rd32(r, rm::CONTROL_HDR) != Some(engine)
        {
            return Err(Error::Gsp("invalid physical CE capabilities"));
        }
        Ok(PhysicalCaps {
            engine_type: engine,
            table: [r[rm::CONTROL_HDR + 4], r[rm::CONTROL_HDR + 5]],
        })
    }
}
