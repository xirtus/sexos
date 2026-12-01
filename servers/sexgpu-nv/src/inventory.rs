// SPDX-License-Identifier: GPL-3.0-only
use core::fmt::Arguments;
use sex_gpu_nv::{layout::FbLayout, rm::StaticInfo};

/// One summary followed by the validated R535 descriptors in firmware order.
pub fn emit(info: &StaticInfo, layout: &FbLayout, mut line: impl FnMut(Arguments<'_>)) {
    line(format_args!("[nvidia.rm.vram] regions={} firmware_start={:#x} fb_bytes={:#x}",
        info.regions().len(), layout.non_wpr_heap.addr, layout.fb_size));
    for (index, region) in info.regions().iter().enumerate() {
        line(format_args!("[nvidia.rm.vram.region] index={} base={:#x} limit_inclusive={:#x} reserved_bytes={:#x} protected={} iso={} compressed={}",
            index, region.base, region.limit, region.reserved, region.protected as u8,
            region.supports_iso as u8, region.supports_compressed as u8));
    }
}
