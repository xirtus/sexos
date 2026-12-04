// SPDX-License-Identifier: GPL-3.0-only
//! Diagnostic placement for one read-only page from the retained copy batch.

use sex_gpu_nv::{
    copy_vm::{PAGE_BYTES, WINDOW_BYTES},
    display_vram::CopyVramReservation,
    gr_vm::{ExecutionResource, R535LocalImage},
    pte::{self, Access, Aperture},
    Error,
};

// The normal NVK resource window starts at the same address as the privileged
// GR context. This preflight uses a separate VA in the fixture's first region.
pub(super) const VA: u64 = 0x01c0_0000;
const PAGE: u64 = PAGE_BYTES as u64;
const LEAF_OFFSET: usize = (VA / WINDOW_BYTES * PAGE + (VA % WINDOW_BYTES) / PAGE * 8) as usize;

pub(super) fn resource(lease: &CopyVramReservation) -> Result<ExecutionResource<'_>, Error> {
    ExecutionResource::copy_vram(lease, 0..PAGE, VA, Access::ReadOnly)
}

/// Compare the exact RO local-memory leaf in the candidate image against
/// the typed allocation, then rely on full physical readback of that image
/// to verify publication into VRAM. Also verify the following page is absent.
pub(super) fn verify_leaf(
    image: &R535LocalImage<'_>,
    lease: &CopyVramReservation,
) -> Result<u64, Error> {
    let invalid = Error::Gsp("unexpected NVK execution preflight leaf");
    let start = lease.extent().addr;
    let expected = pte::copy_leaf(
        Aperture::LocalVideo,
        start..start + PAGE,
        start,
        Access::ReadOnly,
    )
    .ok_or(invalid)?;
    let words = image
        .bytes()
        .get(LEAF_OFFSET..LEAF_OFFSET + 16)
        .ok_or(invalid)?;
    if words[..8] != expected.to_le_bytes() || words[8..] != [0; 8] {
        return Err(invalid);
    }
    Ok(expected)
}

#[cfg(test)]
#[path = "nvk_execution_preflight_tests.rs"]
mod tests;
