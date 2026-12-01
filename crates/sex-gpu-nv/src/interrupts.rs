// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 INTERNAL_INTR_GET_KERNEL_TABLE, ctrl2080internal.h and engine_idx.h.
//! The firmware's GPU interrupt vector numbers are distinct from host IRQs.
use crate::{rd16, rd32, regs, rm, Clock, Error, Mmio};

const CMD: u32 = 0x20800a5c;
const ROWS: usize = 128;
const ROW_BYTES: usize = 16;
const SUBTREES: usize = 4 + ROWS * ROW_BYTES;
const PARAM_BYTES: usize = SUBTREES + 14 + 2; // seven NvU8 pairs and C tail padding

#[derive(Debug, PartialEq, Eq)]
pub enum Engine {
    Display,
    Copy(u16),
    Encode(u16),
    Gsp,
    Jpeg(u16),
    Decode(u16),
    Ofa,
    Graphics,
    Other(u16),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub engine_idx: u16,
    pub engine: Engine,
    pub pmc_intr_mask: u32,
    pub stall: u32,
    pub nonstall: u32,
}

pub struct Ga104GspRoute {
    stall: u32,
    pub nonstall: u32,
    pub pmc_intr_mask: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ga104GspIrqSnapshot {
    pub falcon_status: u32,
    pub riscv_mask: u32,
    pub vfn_top: u32,
    pub vfn_leaf: Option<u32>,
    pub message_irq: bool,
    pub routed_pending: bool,
}

impl Ga104GspRoute {
    pub fn stall(&self) -> u32 { self.stall }

    /// Observe both sides of the route without clearing pending state or
    /// enabling delivery. Register layout follows Nouveau v6.13's
    /// ga100_vfn, tu102_vfn_intr_pending, and ga102_gsp_flcn.
    pub fn observe(&self, m: &mut impl Mmio) -> Result<Ga104GspIrqSnapshot, Error> {
        const VFN: u32 = 0x00b8_0000;
        const STATUS_TOP: u32 = VFN + 0x1600;
        const STATUS_LEAVES: u32 = VFN + 0x1000;
        const MESSAGE: u32 = 0x40;

        let stall_leaf = self.stall / 32;
        let stall_bit = 1 << (self.stall % 32);
        let vfn_top = m.read(STATUS_TOP);
        let falcon_status = m.read(regs::GSP_BASE + regs::falcon::IRQSTAT);
        let riscv_mask = m.read(regs::GSP_BASE + regs::falcon::ADDR2 + regs::falcon::RISCV_IRQMASK);
        if [vfn_top, falcon_status, riscv_mask].contains(&u32::MAX) {
            return Err(Error::Gsp("unreadable GA104 GSP interrupt registers"));
        }

        let vfn_leaf = if vfn_top & (1 << (stall_leaf / 2)) != 0 {
            let leaf = m.read(STATUS_LEAVES + stall_leaf * 4);
            if leaf == u32::MAX {
                return Err(Error::Gsp("unreadable GA104 GSP interrupt leaf"));
            }
            Some(leaf)
        } else {
            None
        };
        Ok(Ga104GspIrqSnapshot {
            falcon_status,
            riscv_mask,
            vfn_top,
            vfn_leaf,
            message_irq: falcon_status & riscv_mask & MESSAGE != 0,
            routed_pending: vfn_leaf.is_some_and(|leaf| leaf & stall_bit != 0),
        })
    }
}

pub struct Table<'a> {
    rows: &'a [u8],
    subtrees: &'a [u8],
}

impl<'a> Table<'a> {
    fn parse(params: &'a [u8]) -> Result<Self, Error> {
        if params.len() != PARAM_BYTES {
            return Err(Error::Gsp("invalid interrupt table length"));
        }
        let count = rd32(params, 0).unwrap() as usize;
        if count > ROWS {
            return Err(Error::Gsp("invalid interrupt table count"));
        }
        Ok(Self {
            rows: &params[4..4 + count * ROW_BYTES],
            subtrees: &params[SUBTREES..SUBTREES + 14],
        })
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = Entry> + '_ {
        self.rows.chunks_exact(ROW_BYTES).map(|row| {
            let engine_idx = rd16(row, 0).unwrap();
            let engine = match engine_idx {
                2 => Engine::Display,
                15..=24 => Engine::Copy(engine_idx - 15),
                38..=40 => Engine::Encode(engine_idx - 38),
                49 => Engine::Gsp,
                50..=57 => Engine::Jpeg(engine_idx - 50),
                64..=71 => Engine::Decode(engine_idx - 64),
                80 => Engine::Ofa,
                82 => Engine::Graphics,
                i => Engine::Other(i),
            };
            Entry {
                engine_idx,
                engine,
                pmc_intr_mask: rd32(row, 4).unwrap(),
                stall: rd32(row, 8).unwrap(),
                nonstall: rd32(row, 12).unwrap(),
            }
        })
    }

    /// The GA104 VFN has eight 32-bit leaves. Require one routable GSP stall
    /// vector and keep its firmware index distinct from the PCI MSI slot.
    pub fn ga104_gsp_route(&self) -> Result<Ga104GspRoute, Error> {
        let mut rows = self.entries().filter(|row| row.engine == Engine::Gsp);
        let route = rows.next().ok_or(Error::Gsp("missing GSP interrupt table route"))?;
        if route.stall >= 256 || rows.next().is_some() {
            return Err(Error::Gsp("invalid GA104 GSP stall route"));
        }
        Ok(Ga104GspRoute {
            stall: route.stall,
            nonstall: route.nonstall,
            pmc_intr_mask: route.pmc_intr_mask,
        })
    }

    /// Start/end pairs in NV2080_INTR_CATEGORY order. 0xff denotes an invalid subtree.
    pub fn subtree_ranges(&self) -> impl ExactSizeIterator<Item = (u8, u8)> + '_ {
        self.subtrees.chunks_exact(2).map(|s| (s[0], s[1]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wr32;

    #[test]
    fn ga104_route_requires_one_in_range_gsp_stall_vector() {
        let mut bytes = [0; PARAM_BYTES];
        let route = |bytes: &[u8]| Table::parse(bytes).unwrap().ga104_gsp_route();
        assert!(route(&bytes).is_err());
        wr32(&mut bytes, 0, 1);
        wr32(&mut bytes, 4, 49);
        wr32(&mut bytes, 12, 255);
        assert_eq!(route(&bytes).unwrap().stall, 255);
        wr32(&mut bytes, 12, 256);
        assert!(route(&bytes).is_err());
        wr32(&mut bytes, 12, 255);
        wr32(&mut bytes, 0, 2);
        wr32(&mut bytes, 4 + ROW_BYTES, 49);
        assert!(route(&bytes).is_err());
    }

    #[test]
    fn ga104_snapshot_distinguishes_falcon_and_vfn_and_never_writes() {
        struct Registers { top: u32, mask: u32, leaf: Option<u32> }
        impl Mmio for Registers {
            fn read(&mut self, reg: u32) -> u32 {
                match reg {
                    0xb81600 => self.top,
                    0x110008 => 0x40,
                    0x111528 => self.mask,
                    0xb81014 => self.leaf.expect("leaf group was clear"),
                    _ => panic!("unexpected register {reg:#x}"),
                }
            }
            fn write(&mut self, _: u32, _: u32) {
                panic!("snapshot wrote to hardware");
            }
        }
        let route = Ga104GspRoute { stall: 191, nonstall: 0, pmc_intr_mask: 0 };
        let mut regs = Registers { top: 4, mask: 0, leaf: Some(1 << 31) };
        let snapshot = route.observe(&mut regs).unwrap();
        assert!(!snapshot.message_irq && snapshot.routed_pending);
        regs.mask = 0x40;
        regs.top = 8;
        regs.leaf = None;
        let snapshot = route.observe(&mut regs).unwrap();
        assert!(snapshot.message_irq && !snapshot.routed_pending);
        regs.top = 4;
        regs.leaf = Some(u32::MAX);
        assert!(route.observe(&mut regs).is_err());
    }
}

impl rm::Session<'_, '_> {
    /// Query the GSP internal subdevice after static_info. The returned table
    /// borrows the receive buffer until the caller finishes enumerating it.
    pub fn interrupt_table(
        &mut self,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        info: &rm::StaticInfo,
    ) -> Result<Table<'_>, Error> {
        let mut req = [0; rm::CONTROL_HDR + PARAM_BYTES];
        rm::control_header(
            &mut req,
            info.internal_client,
            info.internal_subdevice,
            CMD,
            PARAM_BYTES,
        );
        let r = self.call(m, c, rm::FN_GSP_RM_CONTROL, &req)?;
        if r.len() < rm::CONTROL_HDR || r[..12] != req[..12] {
            return Err(Error::Gsp("unexpected interrupt table reply"));
        }
        let status = rd32(r, 12).unwrap();
        if status != 0 {
            return Err(Error::Rm { what: CMD, status });
        }
        if rd32(r, 16) != Some(PARAM_BYTES as u32) {
            return Err(Error::Gsp("invalid interrupt table parameter size"));
        }
        Table::parse(&r[rm::CONTROL_HDR..])
    }
}
