// SPDX-License-Identifier: GPL-3.0-only
//! The Shell's seed workspace objects, still read by the old Quil buffer, Bell,
//! Collar and Mesh demo panels. The Linen app that listed them is gone; these go
//! with the BOOT Quil panel.
use crate::*;

/// Initialize the Linen object table with seed objects.
/// Called once during boot. Emits proof markers for each seed object.
pub(crate) unsafe fn linen_object_table_init() {
    for (i, obj) in LINEN_SEED_OBJECTS.iter().enumerate() {
        if i < LINEN_MAX_OBJECTS {
            LINEN_OBJECTS[i] = Some(*obj);
            serial_println!("[linen.object.seed] id={} kind={} name={}", obj.object_id, obj.kind as u8, obj.display_name);
        }
    }
    serial_println!("[linen.object_table.init] count={}", LINEN_SEED_OBJECTS.len());
}

/// Return the number of Linen objects currently in the table.
pub(crate) unsafe fn linen_object_count() -> usize {
    let mut count = 0;
    for slot in LINEN_OBJECTS.iter() {
        if slot.is_some() {
            count += 1;
        }
    }
    count
}

/// Find a Linen object by its object_id. Returns None if not found.
pub(crate) unsafe fn linen_object_by_id(id: u64) -> Option<LinenObject> {
    for slot in LINEN_OBJECTS.iter() {
        if let Some(obj) = slot {
            if obj.object_id == id {
                return Some(*obj);
            }
        }
    }
    None
}

/// Return a human-readable name for a LinenObjectKind.
pub(crate) fn linen_object_kind_name(kind: LinenObjectKind) -> &'static str {
    match kind {
        LinenObjectKind::Project => "Project",
        LinenObjectKind::Document => "Document",
        LinenObjectKind::CodeFile => "CodeFile",
        LinenObjectKind::MediaAsset => "MediaAsset",
        LinenObjectKind::BuildArtifact => "BuildArtifact",
        LinenObjectKind::Folder => "Folder",
        LinenObjectKind::Reference => "Reference",
        LinenObjectKind::ImportPlaceholder => "ImportPlaceholder",
        LinenObjectKind::BellEventReference => "BellEventRef",
        LinenObjectKind::QuilWorkspaceReference => "QuilWorkspaceRef",
        LinenObjectKind::MeshDiagnosticReference => "MeshDiagRef",
    }
}

/// Return a human-readable name for a LinenObjectState.
pub(crate) fn linen_object_state_name(state: LinenObjectState) -> &'static str {
    match state {
        LinenObjectState::Allocated => "Allocated",
        LinenObjectState::Loaded => "Loaded",
        LinenObjectState::Modified => "Modified",
        LinenObjectState::Saved => "Saved",
        LinenObjectState::Archived => "Archived",
    }
}

/// Kind-to-visual-color mapping for object list rows.
/// Each LinenObjectKind gets a distinctive accent color for its row indicator.
pub(crate) fn linen_kind_color(kind: LinenObjectKind) -> u32 {
    match kind {
        LinenObjectKind::Project => 0x004080C0,           // blue
        LinenObjectKind::Document => 0x0040C080,          // green
        LinenObjectKind::CodeFile => 0x00C0A040,          // amber
        LinenObjectKind::MediaAsset => 0x00C04080,        // magenta
        LinenObjectKind::BuildArtifact => 0x00806040,     // brown
        LinenObjectKind::Folder => 0x00808080,            // grey
        LinenObjectKind::Reference => 0x006060C0,         // indigo
        LinenObjectKind::ImportPlaceholder => 0x00C06040, // orange
        LinenObjectKind::BellEventReference => 0x00C04040,// red
        LinenObjectKind::QuilWorkspaceReference => 0x0040C0C0, // cyan
        LinenObjectKind::MeshDiagnosticReference => 0x00A060C0, // violet
    }
}
