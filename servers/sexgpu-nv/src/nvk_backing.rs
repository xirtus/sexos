// SPDX-License-Identifier: GPL-3.0-only
//! Carve resource backing from the exclusive runtime DMA tail before GR
//! obtains its own slice. The resource arena starts with both table slots.
use sex_gpu_nv::{copy_vm, Dma, Error};
use sex_pdx::nvidia_gpu::resource as r;

pub(super) const TABLE_BYTES: usize = copy_vm::TABLE_PAGES * copy_vm::PAGE_BYTES;
pub(super) const TABLE_ARENA_BYTES: usize = TABLE_BYTES * r::MAP_SLOTS;

pub(super) fn split_dma(dma: Dma<'_>, sysmem_bytes: usize) -> Result<(Dma<'_>, Dma<'_>), Error> {
    if sysmem_bytes > r::BYTES as usize || sysmem_bytes % copy_vm::PAGE_BYTES != 0 {
        return Err(Error::Gsp("invalid NVK system-memory arena size"));
    }
    let required = TABLE_ARENA_BYTES + sysmem_bytes;
    let end = dma
        .bus
        .checked_add(required as u64)
        .filter(|&end| end <= 1 << 47)
        .ok_or(Error::Gsp("unqualified NVK DMA backing"))?;
    if dma.bus == 0 || dma.bus % r::ALIGN != 0 || dma.len() < required {
        return Err(Error::Gsp("unqualified NVK DMA backing"));
    }
    let (resource, remainder) = dma.cpu.split_at_mut(required);
    Ok((Dma::new(resource, dma.bus), Dma::new(remainder, end)))
}
