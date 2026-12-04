// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 GR context requirements, decoded before any GR channel submission.
//!
//! The KGR query has 8 GR engines and 25 `(size, alignment)` pairs per engine.
//! Nouveau v6.13 `nvkm/engine/gr/r535.c` maps eight entries and duplicates
//! PRIV_ACCESS_MAP for the unrestricted context, then calls PROMOTE_CTX.
//! This module parses requirements only; it grants no VRAM or DMA ownership.

use crate::Error;

pub const KGR_GET_CONTEXT_BUFFERS_INFO: u32 = 0x2080_0a32;
pub const PROMOTE_CTX: u32 = 0x2080_012b;
pub const ENGINES: usize = 8;
pub const ENGINE_IDS: usize = 25;
pub const QUERY_BYTES: usize = ENGINES * ENGINE_IDS * 8;
pub const CONTEXT_COUNT: usize = 9;
pub const PROMOTE_MAX_ENTRIES: usize = 16;
pub const PROMOTE_BYTES: usize = 48 + PROMOTE_MAX_ENTRIES * 32;
const MAIN_EXTRA: u64 = 64 * 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextBuffer {
    pub source_engine_id: u8,
    pub promote_id: u16,
    pub bytes: u64,
    pub reported_alignment: u32,
    pub page_shift: u8,
    pub align_shift: u8,
    pub global: bool,
    pub initialize: bool,
    pub read_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextRequirements {
    pub engine: u8,
    pub buffers: [ContextBuffer; CONTEXT_COUNT],
    pub total_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromotionKind { Golden, Channel }

impl ContextRequirements {
    /// Check the exact Nouveau R535 GR context set before encoding the RM
    /// control. Physical and GPU-VA ownership still belongs to the caller.
    pub fn validate_promotion(&self, kind: PromotionKind,
        entries: &[PromoteEntry]) -> Result<(), Error>
    {
        let count = match kind { PromotionKind::Golden => CONTEXT_COUNT,
            PromotionKind::Channel => CONTEXT_COUNT - 1 };
        if entries.len() != count {
            return Err(Error::Gsp("incomplete R535 GR context promotion set"));
        }
        for (index, (required, supplied)) in self.buffers[..count].iter().zip(entries).enumerate() {
            let allocate = kind == PromotionKind::Golden || !required.global;
            let initialize = allocate && required.initialize;
            let nonmapped = kind == PromotionKind::Golden && required.promote_id == 10;
            let va_align = 1u64 << required.align_shift;
            let pa_align = 1u64 << required.page_shift;
            if supplied.id != required.promote_id || supplied.initialize != initialize
                || supplied.nonmapped != nonmapped
                || !nonmapped && supplied.gpu_virtual % va_align != 0
                || initialize && (supplied.gpu_physical % pa_align != 0
                    || supplied.bytes != required.bytes)
                || !initialize && (supplied.gpu_physical != 0 || supplied.bytes != 0)
            {
                return Err(Error::Gsp("R535 GR context promotion differs from KGR plan"));
            }
            if !nonmapped {
                let end = supplied.gpu_virtual.checked_add(required.bytes)
                    .filter(|end| *end <= 1 << 40)
                    .ok_or(Error::Gsp("GR context GPU VA outside address space"))?;
                for (prior_required, prior) in self.buffers[..index].iter().zip(&entries[..index]) {
                    if !prior.nonmapped && prior.gpu_virtual < end
                        && supplied.gpu_virtual < prior.gpu_virtual + prior_required.bytes
                    {
                        return Err(Error::Gsp("overlapping GR context GPU VAs"));
                    }
                }
            }
        }
        Ok(())
    }
}

/// One caller-owned buffer described to R535 `GPU_PROMOTE_CTX`. The caller
/// must keep its physical allocation and GPU VA mapping pinned through a
/// verified channel teardown/reset; this codec does not confer ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromoteEntry {
    pub gpu_physical: u64,
    pub gpu_virtual: u64,
    pub bytes: u64,
    pub physical_attr: u32,
    pub id: u16,
    pub initialize: bool,
    pub nonmapped: bool,
}

/// Encode the exact R535 `NV2080_CTRL_GPU_PROMOTE_CTX_PARAMS` layout. Nouveau
/// sets engineType=GR, hChanClient and hObject; all other header fields are
/// zero. A successful encoding is not an RM or GPU completion receipt.
pub fn encode_promotion(client: u32, channel: u32, entries: &[PromoteEntry])
    -> Result<[u8; PROMOTE_BYTES], Error>
{
    if client == 0 || channel == 0 || entries.is_empty() || entries.len() > PROMOTE_MAX_ENTRIES {
        return Err(Error::Gsp("invalid GR context promotion identity/count"));
    }
    let mut out = [0u8; PROMOTE_BYTES];
    out[0..4].copy_from_slice(&1u32.to_le_bytes()); // engineType=GR0
    out[12..16].copy_from_slice(&client.to_le_bytes()); // hChanClient
    out[16..20].copy_from_slice(&channel.to_le_bytes()); // hObject
    out[40..44].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    let mut seen = 0u16;
    for (index, entry) in entries.iter().enumerate() {
        if entry.id > 12 || seen & (1 << entry.id) != 0
            || entry.nonmapped && entry.gpu_virtual != 0
            || !entry.nonmapped && (entry.gpu_virtual == 0 || entry.gpu_virtual & 4095 != 0)
            || entry.initialize && (entry.gpu_physical == 0 || entry.bytes == 0
                || entry.physical_attr != 4)
            || !entry.initialize && (entry.gpu_physical != 0 || entry.bytes != 0
                || entry.physical_attr != 0)
        {
            return Err(Error::Gsp("invalid R535 GR context promotion entry"));
        }
        seen |= 1 << entry.id;
        let at = 48 + index * 32;
        out[at..at + 8].copy_from_slice(&entry.gpu_physical.to_le_bytes());
        out[at + 8..at + 16].copy_from_slice(&entry.gpu_virtual.to_le_bytes());
        out[at + 16..at + 24].copy_from_slice(&entry.bytes.to_le_bytes());
        out[at + 24..at + 28].copy_from_slice(&entry.physical_attr.to_le_bytes());
        out[at + 28..at + 30].copy_from_slice(&entry.id.to_le_bytes());
        out[at + 30] = entry.initialize as u8;
        out[at + 31] = entry.nonmapped as u8;
    }
    Ok(out)
}

/// Match Nouveau's ordinary child wire image. It writes the unrestricted
/// privilege-map ID before skipping that row in the ordinary case, so the
/// ID remains on the wire beyond entryCount. The row has no backing fields.
pub(crate) fn encode_fresh_child_promotion(
    client: u32, channel: u32, entries: &[PromoteEntry; CONTEXT_COUNT - 1],
) -> Result<[u8; PROMOTE_BYTES], Error> {
    const INACTIVE_ID_OFFSET: usize = 48 + (CONTEXT_COUNT - 1) * 32 + 28;
    let mut params = encode_promotion(client, channel, entries)?;
    params[INACTIVE_ID_OFFSET..INACTIVE_ID_OFFSET + 2].copy_from_slice(&11u16.to_le_bytes());
    Ok(params)
}

// Source indices are NV0080_CTRL_FIFO_GET_ENGINE_CONTEXT_PROPERTIES_ENGINE_ID_*.
// Promote IDs are NV2080_CTRL_GPU_PROMOTE_CTX_BUFFER_ID_*.
const SELECTED: [(u8, u16, bool, bool, bool); 8] = [
    (0x00, 0, false, true, false), // MAIN
    (0x0d, 4, true, false, false), // PAGEPOOL (not PAGEPOOL_GLOBAL at 0x12)
    (0x10, 2, false, true, false), // PATCH
    (0x11, 3, true, false, false), // BUFFER_BUNDLE_CB
    (0x13, 5, true, false, false), // ATTRIBUTE_CB
    (0x14, 6, true, false, false), // RTV_CB_GLOBAL
    (0x17, 9, true, true, false), // FECS_EVENT
    (0x18, 10, true, true, true), // PRIV_ACCESS_MAP
];

/// Parse one GR engine's context requirements. A successful parse is not a
/// golden-context receipt and cannot authorize `0xc797` publication.
pub fn parse(reply: &[u8], engine: u8) -> Result<ContextRequirements, Error> {
    if reply.len() != QUERY_BYTES || usize::from(engine) >= ENGINES {
        return Err(Error::Gsp("invalid R535 GR context info reply"));
    }
    let mut buffers = [ContextBuffer { source_engine_id: 0, promote_id: 0,
        bytes: 0, reported_alignment: 0, page_shift: 0, align_shift: 0,
        global: false, initialize: false, read_only: false }; CONTEXT_COUNT];
    let mut total_bytes = 0u64;
    for (position, &(source, promote, global, initialize, read_only)) in SELECTED.iter().enumerate() {
        let at = (usize::from(engine) * ENGINE_IDS + usize::from(source)) * 8;
        let size = u32::from_le_bytes(reply[at..at + 4].try_into().unwrap());
        let reported_alignment = u32::from_le_bytes(reply[at + 4..at + 8].try_into().unwrap());
        if size == 0 || size > 1 << 30 {
            return Err(Error::Gsp("R535 GR context buffer size unavailable or excessive"));
        }
        let bytes = if promote == 0 {
            // Nouveau r535_gr_oneinit adds per-subcontext headers before
            // choosing the page size and alignment for MAIN.
            ((u64::from(size) + 4095) & !4095) + MAIN_EXTRA
        } else { u64::from(size) };
        let page_shift = if bytes >= 1 << 21 { 21 } else if bytes >= 1 << 16 { 16 } else { 12 };
        let align_shift = if promote == 5 {
            // Nouveau uses order_base_2(size) for ATTRIBUTE_CB.
            64 - (bytes - 1).leading_zeros() as u8
        } else { page_shift };
        total_bytes = total_bytes.checked_add(bytes)
            .ok_or(Error::Gsp("GR context total size overflow"))?;
        buffers[position] = ContextBuffer { source_engine_id: source, promote_id: promote,
            bytes, reported_alignment, page_shift, align_shift,
            global, initialize, read_only };
    }
    // Nouveau duplicates PRIV_ACCESS_MAP for UNRESTRICTED_PRIV_ACCESS_MAP.
    buffers[8] = ContextBuffer { promote_id: 11, ..buffers[7] };
    total_bytes = total_bytes.checked_add(buffers[8].bytes)
        .ok_or(Error::Gsp("GR context total size overflow"))?;
    Ok(ContextRequirements { engine, buffers, total_bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply() -> [u8; QUERY_BYTES] {
        let mut bytes = [0; QUERY_BYTES];
        for &(source, _, _, _, _) in &SELECTED {
            let at = usize::from(source) * 8;
            bytes[at..at + 4].copy_from_slice(&0x1100u32.to_le_bytes());
            bytes[at + 4..at + 8].copy_from_slice(&0x1000u32.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn decodes_r535_gr0_layout_and_nouveau_context_set() {
        let mut raw = reply();
        // PAGEPOOL_GLOBAL (0x12) is a different KGR source and must not
        // replace PAGEPOOL (0x0d), even if both report nonzero sizes.
        raw[0x12 * 8..0x12 * 8 + 4].copy_from_slice(&0x4000u32.to_le_bytes());
        let requirements = parse(&raw, 0).unwrap();
        assert_eq!(QUERY_BYTES, 1600);
        assert_eq!(requirements.buffers[0].bytes, 0x42000);
        assert_eq!(requirements.buffers[1].promote_id, 4);
        assert_eq!(requirements.buffers[1].source_engine_id, 0x0d);
        assert_eq!(requirements.buffers[1].bytes, 0x1100);
        assert_eq!(requirements.buffers[2].promote_id, 2);
        assert_eq!(requirements.buffers.map(|buffer| buffer.promote_id),
            [0, 4, 2, 3, 5, 6, 9, 10, 11]);
        assert_eq!(requirements.buffers[7].promote_id, 10);
        assert_eq!(requirements.buffers[8].promote_id, 11);
        assert_eq!(requirements.buffers[8].source_engine_id, 0x18);
        assert_eq!(requirements.buffers[4].align_shift, 13);
        assert!(requirements.buffers[7].read_only);
        assert_eq!(requirements.total_bytes, 0x42000 + 8 * 0x1100);
    }

    #[test]
    fn main_page_size_uses_size_after_subcontext_headers() {
        let mut raw = reply();
        for (reported, bytes, shift) in [
            (0x1100u32, 0x42000, 16),
            (0x1bf000, 0x1ff000, 16),
            (0x1bf001, 0x200000, 21),
        ] {
            raw[..4].copy_from_slice(&reported.to_le_bytes());
            let main = parse(&raw, 0).unwrap().buffers[0];
            assert_eq!((main.bytes, main.page_shift, main.align_shift),
                (bytes, shift, shift));
        }
    }

    #[test]
    fn rejects_missing_or_oversized_contexts() {
        assert!(parse(&reply()[..QUERY_BYTES - 1], 0).is_err());
        assert!(parse(&reply(), 8).is_err());
        let mut empty = reply();
        empty[0..4].fill(0);
        assert!(parse(&empty, 0).is_err());
        let mut huge = reply();
        huge[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse(&huge, 0).is_err());
    }

    #[test]
    fn promotion_codec_matches_r535_c_offsets_and_rejects_aliases() {
        let mapped = PromoteEntry { gpu_physical: 0x5000_0000,
            gpu_virtual: 0x0040_0000, bytes: 4096, physical_attr: 4,
            id: 0, initialize: true, nonmapped: false };
        let p = encode_promotion(0xcaf0_0001, 0xf1f0_0000, &[mapped]).unwrap();
        assert_eq!(PROMOTE_BYTES, 560);
        assert_eq!(u32::from_le_bytes(p[0..4].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(p[12..16].try_into().unwrap()), 0xcaf0_0001);
        assert_eq!(u32::from_le_bytes(p[16..20].try_into().unwrap()), 0xf1f0_0000);
        assert_eq!(u32::from_le_bytes(p[40..44].try_into().unwrap()), 1);
        assert_eq!(u64::from_le_bytes(p[48..56].try_into().unwrap()), 0x5000_0000);
        assert_eq!(u64::from_le_bytes(p[56..64].try_into().unwrap()), 0x0040_0000);
        assert_eq!(u16::from_le_bytes(p[76..78].try_into().unwrap()), 0);
        assert_eq!(p[78..80], [1, 0]);
        assert!(encode_promotion(1, 2, &[mapped, mapped]).is_err());
        assert!(encode_promotion(1, 2, &[PromoteEntry { gpu_virtual: 0, ..mapped }]).is_err());
    }

    #[test]
    fn promotion_gate_requires_exact_golden_and_channel_sets() {
        let req = parse(&reply(), 0).unwrap();
        let mut golden = [PromoteEntry { gpu_physical: 0, gpu_virtual: 0,
            bytes: 0, physical_attr: 0, id: 0, initialize: false,
            nonmapped: false }; CONTEXT_COUNT];
        for (i, r) in req.buffers.iter().enumerate() {
            let init = r.initialize;
            let nonmapped = r.promote_id == 10;
            golden[i] = PromoteEntry { gpu_physical: init.then_some(0x5000_0000 + i as u64 * 0x100000).unwrap_or(0),
                gpu_virtual: if nonmapped { 0 } else { 0x0040_0000 + i as u64 * 0x100000 },
                bytes: if init { r.bytes } else { 0 },
                physical_attr: if init { 4 } else { 0 }, id: r.promote_id,
                initialize: init, nonmapped };
        }
        assert!(req.validate_promotion(PromotionKind::Golden, &golden).is_ok());
        assert!(req.validate_promotion(PromotionKind::Channel, &golden).is_err());
        let mut channel: [PromoteEntry; 8] = golden[..8].try_into().unwrap();
        for (entry, required) in channel.iter_mut().zip(&req.buffers) {
            if required.global {
                entry.gpu_physical = 0;
                entry.bytes = 0;
                entry.physical_attr = 0;
                entry.initialize = false;
                entry.nonmapped = false;
                entry.gpu_virtual = 0x0040_0000 + required.promote_id as u64 * 0x100000;
            }
        }
        assert!(req.validate_promotion(PromotionKind::Channel, &channel).is_ok());
        channel[0].bytes -= 1;
        assert!(req.validate_promotion(PromotionKind::Channel, &channel).is_err());
    }
}
