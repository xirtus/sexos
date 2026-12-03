// SPDX-License-Identifier: GPL-3.0-only
//! Collar-gated operation policy, grant table, manifest review, and Bell link events.

#[allow(unused_imports)]
use crate::*;

// ── C2: Collar-Gated Operation Policy ─────────────────────────────────────────
// V2 policy table replaces J5 AllowStub with grant table lookup for
// LinkObjectToBuffer. No real Collar PD, no ABI changes, no persistence.
// See docs/handoff/C2_COLLAR_POLICY_TABLE_V2.md

/// Operation kinds that may require Collar authority.
/// V3: includes system capability operations for the review model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum CollarOperation {
    OpenObject = 0,
    RenameObject = 1,
    ArchiveObject = 2,
    SaveBuffer = 3,
    BuildTarget = 4,
    RunTarget = 5,
    LinkObjectToBuffer = 6,
    /// System capability: may access Bell notification service.
    AccessBell = 7,
    /// System capability: may access SexFiles VFS storage.
    AccessSexFiles = 8,
    /// Raw framebuffer/display-policy authority — always denied.
    AccessDisplay = 9,
    /// Shell policy ownership — always denied.
    AccessShellPolicy = 10,
}

/// Decision from the Collar operation gate.
/// V2: Allow/Deny replaces AllowStub for wired operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum CollarDecision {
    /// V2: Operation permitted — grant table match found.
    Allow = 0,
    /// V2: Operation denied — no matching active grant.
    Deny = 1,
    /// Referenced Linen object not found.
    DenyMissingObject = 2,
    /// Referenced Quil buffer not found.
    DenyMissingBuffer = 3,
    /// Operation would require a real Collar grant (future).
    NeedsGrantLater = 4,
    /// Operation blocked by STOP FIRST policy.
    BlockedStopFirst = 5,
}

/// C2: Collar policy gate. Checks grant table for wired operations.
///
/// Policy:
/// - OpenObject, LinkObjectToBuffer → grant table lookup (Allow/Deny)
/// - SaveBuffer, BuildTarget, RunTarget → BlockedStopFirst (STOP FIRST policy)
/// - RenameObject, ArchiveObject → NeedsGrantLater (requires real Collar)
/// - If object_id != 0 and not found in LINEN_OBJECTS → DenyMissingObject
/// - If buffer_id != 0 and not found in QUIL_BUFFERS → DenyMissingBuffer
/// - Caller identity derived from FOCUSED_SURFACE_ID (single-threaded dispatch)
pub(crate) unsafe fn collar_check_operation(
    op: CollarOperation,
    object_id: u64,
    buffer_id: u64,
) -> CollarDecision {
    let caller_sid = FOCUSED_SURFACE_ID;
    serial_println!("[collar.policy.check] op={} object_id={} buffer_id={} caller_sid={}",
        op as u8, object_id, buffer_id, caller_sid);

    let object_ref_required = matches!(
        op,
        CollarOperation::OpenObject
            | CollarOperation::LinkObjectToBuffer
            | CollarOperation::RenameObject
            | CollarOperation::ArchiveObject
    );
    // Validate object_id only for object-ref operations.
    if object_ref_required && object_id != 0 {
        let mut found = false;
        for slot in LINEN_OBJECTS.iter() {
            if let Some(obj) = slot {
                if obj.object_id == object_id {
                    found = true;
                    break;
                }
            }
        }
        if !found {
            serial_println!("[collar.gate.reject] reason=missing_object op={} object_id={}", op as u8, object_id);
            let d = CollarDecision::DenyMissingObject;
            record_collar_audit(op, object_id, caller_sid, d, 0, 1);
            return d;
        }
    }

    // Validate buffer_id only for link-like operations.
    if matches!(op, CollarOperation::LinkObjectToBuffer) && buffer_id != 0 {
        let buf = quil_buffer_by_id(buffer_id);
        if buf.is_none() {
            serial_println!("[collar.gate.reject] reason=missing_buffer op={} buffer_id={}", op as u8, buffer_id);
            let d = CollarDecision::DenyMissingBuffer;
            record_collar_audit(op, buffer_id, caller_sid, d, 0, 2);
            return d;
        }
    }

    match op {
        CollarOperation::OpenObject | CollarOperation::LinkObjectToBuffer => {
            // V2: Grant table lookup replaces AllowStub.
            let target_id = object_id;
            // A workspace permit must never bypass an explicit object denial.
            let explicit_denial=COLLAR_GRANTS.iter().flatten().any(|g|g.subject_id==caller_sid&&g.object_id==target_id&&(g.operation_mask&(1<<(op as u64)))!=0&&g.state!=CollarGrantState::Active);
            if explicit_denial{record_collar_audit(op,target_id,caller_sid,CollarDecision::Deny,0,9);return CollarDecision::Deny;}
            let mut found_grant = false;
            for slot in COLLAR_GRANTS.iter() {
                if let Some(grant) = slot {
                    if grant.state != CollarGrantState::Active { continue; }
                    if grant.subject_id != caller_sid { continue; }
                    if grant.object_id != target_id {
                        let workspace=grant.object_id==document_policy::WORKSPACE_SCOPE&&LINEN_OBJECTS.iter().flatten().any(|o|document_policy::allows(caller_sid,op as u8,target_id,o.object_id,o.disk_path,LINEN_REMOTE_REAL,grant.state==CollarGrantState::Active,explicit_denial));
                        if !workspace{continue;}
                        sex_pdx::serial_record!("[collar.workspace.allow] subject={} object={} grant={} published=1 kernel_caps_minted=0",caller_sid,target_id,grant.grant_id);
                    }
                    if (grant.operation_mask & (1 << (op as u64))) == 0 { continue; }
                    found_grant = true;
                    serial_println!("[collar.grant.match] grant_id={} subject={} object={} op={}",
                        grant.grant_id, grant.subject_id, grant.object_id, op as u8);
                    serial_println!("[collar.policy.allow] op={} object={} caller={} grant={}",
                        op as u8, target_id, caller_sid, grant.grant_id);
                    record_collar_audit(op, target_id, caller_sid, CollarDecision::Allow, grant.grant_id, 0);
                    return CollarDecision::Allow;
                }
            }
            // No matching active grant found — deny.
            serial_println!("[collar.grant.reject] reason=no_grant op={} object={} caller={}",
                op as u8, target_id, caller_sid);
            serial_println!("[collar.policy.deny] op={} object={} caller={} reason=no_grant",
                op as u8, target_id, caller_sid);
            record_collar_audit(op, target_id, caller_sid, CollarDecision::Deny, 0, 3);
            CollarDecision::Deny
        }
        CollarOperation::SaveBuffer | CollarOperation::BuildTarget | CollarOperation::RunTarget => {
            serial_println!("[collar.gate.reject] reason=stop_first op={}", op as u8);
            let d = CollarDecision::BlockedStopFirst;
            record_collar_audit(op, object_id, caller_sid, d, 0, 4);
            d
        }
        CollarOperation::RenameObject | CollarOperation::ArchiveObject => {
            serial_println!("[collar.gate.needs_grant] op={}", op as u8);
            let d = CollarDecision::NeedsGrantLater;
            record_collar_audit(op, object_id, caller_sid, d, 0, 5);
            d
        }
        // V3: System capability operations — grant table lookup.
        CollarOperation::AccessBell | CollarOperation::AccessSexFiles => {
            // LINEN_QUIL_OPEN_DATA_V1: core registry apps (fixed sids, shell-
            // audited code paths, not runtime-loaded) predate the manifest
            // system whose grants live at sid 300+. Without this allowlist the
            // caller_sid < 300 deny below made AccessSexFiles/AccessBell
            // unreachable for every real app at plain boot (manifest grants
            // exist only behind proof envs), cap-killing the linen→quil open
            // chain and Bell toggle. Still audited.
            if matches!(caller_sid,
                SURFACE_ID_SPINDLE | SURFACE_ID_LINEN | SURFACE_ID_QUIL
                | SURFACE_ID_MESH | SURFACE_ID_COLLAR | SURFACE_ID_BELL_PLACEHOLDER)
            {
                serial_println!("[collar.policy.allow] op={} object={} caller={} grant=0 reason=core_app",
                    op as u8, object_id, caller_sid);
                record_collar_audit(op, object_id, caller_sid, CollarDecision::Allow, 0, 8);
                return CollarDecision::Allow;
            }
            // Deny-by-default: unknown/non-app surfaces cannot request system caps.
            if caller_sid < 300 {
                serial_println!("[collar.gate.reject] reason=unknown_app op={} caller={}", op as u8, caller_sid);
                record_collar_audit(op, object_id, caller_sid, CollarDecision::Deny, 0, 7);
                if COLLAR_ENFORCE_PROOF_ENABLED {
                    serial_println!("[collar.enforce.deny] op={} caller={} target={} reason=unknown_app", op as u8, caller_sid, object_id);
                }
                return CollarDecision::Deny;
            }
            let target_id = object_id;
            for slot in COLLAR_GRANTS.iter() {
                if let Some(grant) = slot {
                    if grant.state != CollarGrantState::Active { continue; }
                    if grant.subject_id != caller_sid { continue; }
                    if grant.object_id != target_id { continue; }
                    if (grant.operation_mask & (1 << (op as u64))) == 0 { continue; }
                    serial_println!("[collar.grant.match] grant_id={} subject={} object={} op={}",
                        grant.grant_id, grant.subject_id, grant.object_id, op as u8);
                    serial_println!("[collar.policy.allow] op={} object={} caller={} grant={}",
                        op as u8, target_id, caller_sid, grant.grant_id);
                    record_collar_audit(op, target_id, caller_sid, CollarDecision::Allow, grant.grant_id, 0);
                    if COLLAR_ENFORCE_PROOF_ENABLED {
                        serial_println!("[collar.enforce.allow] op={} caller={} target={} grant={}",
                            op as u8, caller_sid, target_id, grant.grant_id);
                    }
                    return CollarDecision::Allow;
                }
            }
            serial_println!("[collar.grant.reject] reason=no_grant op={} object={} caller={}",
                op as u8, target_id, caller_sid);
            serial_println!("[collar.policy.deny] op={} object={} caller={} reason=no_grant",
                op as u8, target_id, caller_sid);
            record_collar_audit(op, target_id, caller_sid, CollarDecision::Deny, 0, 3);
            if COLLAR_ENFORCE_PROOF_ENABLED {
                serial_println!("[collar.enforce.deny] op={} caller={} target={} reason=missing_cap",
                    op as u8, caller_sid, target_id);
            }
            CollarDecision::Deny
        }
        // V3: Display/shell-policy authority — always denied.
        CollarOperation::AccessDisplay | CollarOperation::AccessShellPolicy => {
            serial_println!("[collar.gate.reject] reason=always_deny op={}", op as u8);
            let d = CollarDecision::Deny;
            record_collar_audit(op, object_id, caller_sid, d, 0, 6);
            if COLLAR_ENFORCE_PROOF_ENABLED {
                serial_println!("[collar.enforce.deny] op={} caller={} target={} reason=dangerous_cap",
                    op as u8, caller_sid, object_id);
            }
            d
        }
    }
}

// ── C2: Collar Grant Table + Audit Ring ───────────────────────────────────────
// Shell-local V2 policy table. Replaces AllowStub for LinkObjectToBuffer.
// No real Collar PD, no ABI changes, no persistence.
// See docs/handoff/C2_COLLAR_POLICY_TABLE_V2.md

/// State of a Collar grant record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum CollarGrantState {
    Active = 0,
    Revoked = 1,
    Expired = 2,
    Tombstoned = 3,
}

/// A single Collar grant record. Fixed-size, no heap, no strings.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct CollarGrant {
    pub(crate) grant_id: u64,
    pub(crate) subject_id: u64,
    pub(crate) object_id: u64,
    pub(crate) operation_mask: u64,
    pub(crate) generation: u64,
    pub(crate) state: CollarGrantState,
}

/// A single Collar audit event record.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct CollarAuditEvent {
    pub(crate) event_id: u64,
    pub(crate) operation: CollarOperation,
    pub(crate) object_id: u64,
    pub(crate) subject_id: u64,
    pub(crate) decision: CollarDecision,
    pub(crate) grant_ref: u64,
    pub(crate) reason: u64,
}

pub(crate) const COLLAR_GRANT_CAP: usize = 32;
pub(crate) const COLLAR_AUDIT_CAP: usize = 64;

pub(crate) static mut COLLAR_GRANTS: [Option<CollarGrant>; COLLAR_GRANT_CAP] = [None; COLLAR_GRANT_CAP];
pub(crate) static mut COLLAR_GRANT_GENERATION: u64 = 1; // 0 reserved

pub(crate) static mut COLLAR_AUDIT_EVENTS: [Option<CollarAuditEvent>; COLLAR_AUDIT_CAP] = [None; COLLAR_AUDIT_CAP];
pub(crate) static mut COLLAR_AUDIT_WRITE_INDEX: u64 = 0;
pub(crate) static mut COLLAR_SELECTED_GRANT_IDX: u8 = 0;
pub(crate) static mut COLLAR_OVERLAY_ENABLED: bool = false;

/// Record an audit event in the Collar audit ring.
pub(crate) unsafe fn record_collar_audit(
    op: CollarOperation,
    object_id: u64,
    subject_id: u64,
    decision: CollarDecision,
    grant_ref: u64,
    reason: u64,
) {
    let idx = (COLLAR_AUDIT_WRITE_INDEX as usize) % COLLAR_AUDIT_CAP;
    let prev_event_id = COLLAR_AUDIT_WRITE_INDEX;
    COLLAR_AUDIT_EVENTS[idx] = Some(CollarAuditEvent {
        event_id: prev_event_id,
        operation: op,
        object_id,
        subject_id,
        decision,
        grant_ref,
        reason,
    });
    COLLAR_AUDIT_WRITE_INDEX += 1;
    if prev_event_id as usize >= COLLAR_AUDIT_CAP {
        serial_println!("[collar.audit.overwrite] idx={}", idx);
    }
    serial_println!("[collar.audit.write] event_id={} op={} object={} subject={} decision={} grant={} reason={}",
        prev_event_id, op as u8, object_id, subject_id, decision as u8, grant_ref, reason);
    if COLLAR_ENFORCE_PROOF_ENABLED {
        serial_println!("[collar.audit] event_id={} op={} object={} subject={} decision={} grant={} reason={}",
            prev_event_id, op as u8, object_id, subject_id, decision as u8, grant_ref, reason);
    }
}

/// Initialize Collar auto-grants at boot.
/// Creates Active grants for seed objects to known surfaces.
pub(crate) unsafe fn collar_init_grants() {
    let mut count = 0u64;
    for slot in LINEN_OBJECTS.iter() {
        let obj = match slot {
            Some(o) => o,
            None => continue,
        };
        // Auto-grant for Linen surface (SURFACE_ID_LINEN = 200).
        let gen = COLLAR_GRANT_GENERATION;
        COLLAR_GRANT_GENERATION = COLLAR_GRANT_GENERATION.wrapping_add(1);
        let idx = (gen as usize).wrapping_sub(1) % COLLAR_GRANT_CAP;
        COLLAR_GRANTS[idx] = Some(CollarGrant {
            grant_id: gen,
            subject_id: SURFACE_ID_LINEN,
            object_id: obj.object_id,
            operation_mask: 1 << (CollarOperation::LinkObjectToBuffer as u64),
            generation: gen,
            state: CollarGrantState::Active,
        });
        serial_println!("[collar.grant.auto] grant_id={} subject={} object={} op=LinkObjectToBuffer",
            gen, SURFACE_ID_LINEN, obj.object_id);
        count += 1;

        // Auto-grant for Mesh surface (SURFACE_ID_MESH = 202).
        // Mesh can open any linked object's Quil view.
        let gen2 = COLLAR_GRANT_GENERATION;
        COLLAR_GRANT_GENERATION = COLLAR_GRANT_GENERATION.wrapping_add(1);
        let idx2 = (gen2 as usize).wrapping_sub(1) % COLLAR_GRANT_CAP;
        COLLAR_GRANTS[idx2] = Some(CollarGrant {
            grant_id: gen2,
            subject_id: SURFACE_ID_MESH,
            object_id: obj.object_id,
            operation_mask: 1 << (CollarOperation::LinkObjectToBuffer as u64),
            generation: gen2,
            state: CollarGrantState::Active,
        });
        serial_println!("[collar.grant.auto] grant_id={} subject={} object={} op=LinkObjectToBuffer",
            gen2, SURFACE_ID_MESH, obj.object_id);
        count += 1;
    }
    // Static shell restriction for documents already covered by its BOOT
    // storage route. Publication membership and object denials remain checked.
    if let Some(next)=COLLAR_GRANT_GENERATION.checked_add(1){let gen=COLLAR_GRANT_GENERATION;let idx=(gen as usize-1)%COLLAR_GRANT_CAP;assert!(COLLAR_GRANTS[idx].is_none(),"WORKSPACE_POLICY_SLOT_OCCUPIED");COLLAR_GRANT_GENERATION=next;COLLAR_GRANTS[idx]=Some(CollarGrant{grant_id:gen,subject_id:SURFACE_ID_LINEN,object_id:document_policy::WORKSPACE_SCOPE,operation_mask:(1<<CollarOperation::OpenObject as u64)|(1<<CollarOperation::LinkObjectToBuffer as u64),generation:gen,state:CollarGrantState::Active});count+=1;sex_pdx::serial_record!("[collar.workspace.seed] subject=200 grant={} storage_boot_edge=1 kernel_caps_minted=0 revocable=1",gen);}
    serial_println!("[collar.grant.init] count={} generation={}", count, COLLAR_GRANT_GENERATION);
}

pub(crate) unsafe fn collar_grant_count() -> u8 {
    let mut count = 0u8;
    for slot in COLLAR_GRANTS.iter() {
        if let Some(grant) = slot {
            if grant.state == CollarGrantState::Active {
                count = count.saturating_add(1);
            }
        }
    }
    count
}

pub(crate) unsafe fn collar_grant_at_visible_index(idx: u8) -> Option<CollarGrant> {
    let mut cursor = 0u8;
    for slot in COLLAR_GRANTS.iter() {
        if let Some(grant) = slot {
            if grant.state != CollarGrantState::Active { continue; }
            if cursor == idx {
                return Some(*grant);
            }
            cursor = cursor.saturating_add(1);
        }
    }
    None
}

pub(crate) unsafe fn collar_select_next_grant() {
    let count = collar_grant_count();
    let old = COLLAR_SELECTED_GRANT_IDX;
    if count == 0 {
        serial_println!("[collar.grant.nav] old={} new={} count=0", old, old);
        return;
    }
    let new = if old + 1 >= count { 0 } else { old + 1 };
    COLLAR_SELECTED_GRANT_IDX = new;
    serial_println!("[collar.grant.nav] old={} new={} count={}", old, new, count);
    collar_render_grants_text();
}

pub(crate) unsafe fn collar_select_prev_grant() {
    let count = collar_grant_count();
    let old = COLLAR_SELECTED_GRANT_IDX;
    if count == 0 {
        serial_println!("[collar.grant.nav] old={} new={} count=0", old, old);
        return;
    }
    let new = if old == 0 { count - 1 } else { old - 1 };
    COLLAR_SELECTED_GRANT_IDX = new;
    serial_println!("[collar.grant.nav] old={} new={} count={}", old, new, count);
    collar_render_grants_text();
}

/// BIG_APP_SPRINT_V2: visible grants list as real text on the shell-owned
/// Collar surface (sid 203). Header + up to 5 grant rows, 20 chars each
/// (fits sexdisplay's 128-byte text_buf), uppercase only. '>' marks the
/// selected row. Data from the live COLLAR_GRANTS table.
pub(crate) unsafe fn collar_render_grants_text() {
    const ROW_W: usize = 20;
    const ROWS: usize = 6;
    let mut buf = [b' '; ROW_W * ROWS];
    let total = collar_grant_count();

    buf[0..13].copy_from_slice(b"COLLAR GRANTS");
    buf[14] = b'0' + ((total / 10) % 10) as u8;
    buf[15] = b'0' + (total % 10) as u8;

    let mut row = 0usize;
    let mut vis_idx = 0u8;
    for slot in COLLAR_GRANTS.iter() {
        if row >= ROWS - 1 { break; }
        let g = match slot {
            Some(g) if g.state == CollarGrantState::Active => g,
            _ => continue,
        };
        let base = (row + 1) * ROW_W;
        buf[base] = if vis_idx == COLLAR_SELECTED_GRANT_IDX { b'>' } else { b' ' };
        buf[base + 1] = b'G';
        buf[base + 2] = b'0' + ((g.grant_id / 10) % 10) as u8;
        buf[base + 3] = b'0' + (g.grant_id % 10) as u8;
        buf[base + 5] = b'S';
        buf[base + 6] = b'0' + ((g.subject_id / 100) % 10) as u8;
        buf[base + 7] = b'0' + ((g.subject_id / 10) % 10) as u8;
        buf[base + 8] = b'0' + (g.subject_id % 10) as u8;
        buf[base + 10] = b'O';
        buf[base + 11] = b'0' + ((g.object_id / 10) % 10) as u8;
        buf[base + 12] = b'0' + (g.object_id % 10) as u8;
        if g.object_id==document_policy::WORKSPACE_SCOPE{buf[base+10]=b'W';buf[base+11]=b'S';buf[base+12]=b' ';}
        buf[base + 14] = b'A';
        row += 1;
        vis_idx += 1;
    }

    pdx_call(SLOT_DISPLAY, sex_pdx::OP_TEXT_CLEAR, SURFACE_ID_COLLAR, 0, 0);
    let (_drawn, ok) = shell_draw_text(SURFACE_ID_COLLAR, &buf, 0x00E8FFFF);
    static mut COLLAR_GRANTS_TEXT_BUDGET: u32 = 8;
    if COLLAR_GRANTS_TEXT_BUDGET > 0 {
        COLLAR_GRANTS_TEXT_BUDGET -= 1;
        serial_println!("[collar.grants.render.ok] grants={} ok={}", total, ok as u8);
    }
}

pub(crate) unsafe fn collar_emit_selected_grant_detail() -> bool {
    let idx = COLLAR_SELECTED_GRANT_IDX;
    match collar_grant_at_visible_index(idx) {
        Some(grant) => {
            serial_println!(
                "[collar.grant.detail] idx={} grant_id={} ok=1 reason=ok",
                idx, grant.grant_id
            );
            true
        }
        None => {
            serial_println!("[collar.grant.detail] idx={} grant_id=0 ok=0 reason=no_active_grant", idx);
            false
        }
    }
}

// ── V3: Collar Manifest Review Model ──────────────────────────────────────────
// Connects AppManifest capability bits to Collar grants.
// Always denies raw framebuffer, display-policy, and shell-policy authority.
// See docs/handoff/COLLAR_CAPABILITY_REVIEW_MODEL_V1.md

/// Auto-create Collar grants from an accepted AppManifest's capability bits.
/// Called after handle_app_surface_req() accepts a manifest.
pub(crate) unsafe fn collar_auto_grant_from_manifest(manifest: &AppManifest) {
    let mut count = 0u64;
    let caps = manifest.capabilities.bits();

    if caps & AppCapabilityBits::BELL != 0 {
        let gen = COLLAR_GRANT_GENERATION;
        COLLAR_GRANT_GENERATION = COLLAR_GRANT_GENERATION.wrapping_add(1);
        let idx = (gen as usize).wrapping_sub(1) % COLLAR_GRANT_CAP;
        COLLAR_GRANTS[idx] = Some(CollarGrant {
            grant_id: gen,
            subject_id: manifest.surface_id,
            object_id: manifest.surface_id,
            operation_mask: 1 << (CollarOperation::AccessBell as u64),
            generation: gen,
            state: CollarGrantState::Active,
        });
        count += 1;
        serial_println!("[collar.grant.manifest] grant_id={} sid={} cap=BELL op=AccessBell",
            gen, manifest.surface_id);
    }

    if caps & AppCapabilityBits::SEXFILES != 0 {
        let gen = COLLAR_GRANT_GENERATION;
        COLLAR_GRANT_GENERATION = COLLAR_GRANT_GENERATION.wrapping_add(1);
        let idx = (gen as usize).wrapping_sub(1) % COLLAR_GRANT_CAP;
        COLLAR_GRANTS[idx] = Some(CollarGrant {
            grant_id: gen,
            subject_id: manifest.surface_id,
            object_id: manifest.surface_id,
            operation_mask: 1 << (CollarOperation::AccessSexFiles as u64),
            generation: gen,
            state: CollarGrantState::Active,
        });
        count += 1;
        serial_println!("[collar.grant.manifest] grant_id={} sid={} cap=SEXFILES op=AccessSexFiles",
            gen, manifest.surface_id);
    }

    serial_println!("[collar.grant.manifest.done] sid={} grants_created={}", manifest.surface_id, count);
}

/// Result of a Collar manifest capability review.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CollarReview {
    /// Whether all requested capabilities are granted.
    pub(crate) allowed: bool,
    /// Bitmask of granted capabilities.
    pub(crate) granted_caps: u8,
    /// Bitmask of denied capabilities.
    pub(crate) denied_caps: u8,
}

/// Review an AppManifest against Collar policy without creating grants.
/// Returns what would be granted vs denied.
pub(crate) unsafe fn collar_review_manifest(manifest: &AppManifest) -> CollarReview {
    let requested = manifest.capabilities.bits();

    // Only BELL and SEXFILES are known/approvable.
    const KNOWN: u8 = AppCapabilityBits::BELL | AppCapabilityBits::SEXFILES;
    let denied_caps = requested & !KNOWN;
    let granted_caps = requested & KNOWN;
    let allowed = granted_caps == requested;

    serial_println!("[collar.review] sid={} app_id={} requested={:#x} granted={:#x} denied={:#x} allowed={}",
        manifest.surface_id, manifest.app_id, requested, granted_caps, denied_caps, allowed);

    CollarReview {
        allowed,
        granted_caps,
        denied_caps,
    }
}
// Shell-local fact ring for topology/relationship data. Replaces proof-marker-only
// diagnostics with real bounded Mesh fact memory. No Mesh PD, no IPC/ABI changes,
// no rendering.
// See docs/handoff/J6_MESH_OBJECT_LINKS_V1.md
// See docs/handoff/N2_MESH_SHELL_LOCAL_FACT_RING_V1.md

/// Kinds of Mesh facts stored in the shell-local fact ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum MeshFactKind {
    /// A Linen object was linked to a Quil buffer.
    ObjectLinkedToBuffer = 0,
}

/// A single Mesh fact record stored in the shell-local ring buffer.
/// Fixed-size scalars only. No pointers, no strings, no heap.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct MeshFact {
    /// Monotonic fact ID (incremented per stored fact).
    pub(crate) fact_id: u64,
    /// Fact kind (V1: only ObjectLinkedToBuffer).
    pub(crate) kind: MeshFactKind,
    /// Primary subject ID (Linen object_id for ObjectLinkedToBuffer).
    pub(crate) subject_id: u64,
    /// Primary object ID (Quil buffer_id for ObjectLinkedToBuffer).
    pub(crate) object_id: u64,
    /// Secondary reference (linked_surface_id for ObjectLinkedToBuffer).
    pub(crate) ref_id: u64,
    /// Monotonic counter for ordering (MESH_FACT_WRITE_INDEX at write time).
    pub(crate) sequence: u64,
}

/// Capacity of the Mesh fact ring buffer (power of 2 for efficient modulo).
pub(crate) const MESH_FACT_RING_CAP: usize = 32;
/// Ring buffer of Mesh facts. Index = write_index % MESH_FACT_RING_CAP.
pub(crate) static mut MESH_FACTS: [Option<MeshFact>; MESH_FACT_RING_CAP] = [None; MESH_FACT_RING_CAP];
/// Next write index into the ring (monotonic, wraps via modulo).
pub(crate) static mut MESH_FACT_WRITE_INDEX: u64 = 0;
/// Global fact sequence counter (incremented per written fact).
pub(crate) static mut MESH_FACT_SEQUENCE: u64 = 0;

/// Write a Mesh fact into the shell-local fact ring.
/// Overwrites oldest entry when ring is full. Emits proof markers.
pub(crate) unsafe fn mesh_record_fact(kind: MeshFactKind, subject_id: u64, object_id: u64, ref_id: u64) {
    let idx = (MESH_FACT_WRITE_INDEX as usize) % MESH_FACT_RING_CAP;
    let seq = MESH_FACT_SEQUENCE;
    MESH_FACT_SEQUENCE += 1;
    let prev = MESH_FACTS[idx].replace(MeshFact {
        fact_id: seq,
        kind,
        subject_id,
        object_id,
        ref_id,
        sequence: MESH_FACT_WRITE_INDEX,
    });
    MESH_FACT_WRITE_INDEX += 1;
    if prev.is_some() {
        serial_println!("[mesh.fact.overwrite] idx={} prev_fact_id={}",
            idx, prev.unwrap().fact_id);
    }
    serial_println!("[mesh.fact.write] idx={} fact_id={} kind={:?} subject_id={} object_id={} ref_id={}",
        idx, seq, kind, subject_id, object_id, ref_id);
    serial_println!("[mesh.fact.done] count={} fact_id={}",
        core::cmp::min(MESH_FACT_WRITE_INDEX as usize, MESH_FACT_RING_CAP), seq);
    // N4: Live refresh Mesh fact list if Mesh surface is visible.
    if mesh_is_visible_in_active_scene() {
        serial_println!("[mesh.render.refresh] reason=visible_after_fact kind={:?}", kind);
        mesh_render_fact_list();
    }
}

/// Return the number of Mesh facts currently in the ring.
pub(crate) unsafe fn mesh_fact_count() -> usize {
    let total = MESH_FACT_WRITE_INDEX;
    if total == 0 { return 0; }
    core::cmp::min(total as usize, MESH_FACT_RING_CAP)
}

/// Iterate Mesh facts from newest to oldest, calling `f` for each.
/// Read-only. Does not mutate the ring. Bounded by MESH_FACT_RING_CAP.
pub(crate) unsafe fn mesh_for_each_fact<F>(mut f: F) where F: FnMut(&MeshFact) {
    let total = MESH_FACT_WRITE_INDEX;
    let count = mesh_fact_count();
    if count == 0 { return; }
    // Newest-first: iterate backwards from (total-1) % cap.
    let start = (total as usize).wrapping_sub(1) % MESH_FACT_RING_CAP;
    for i in 0..count {
        let idx = (start + MESH_FACT_RING_CAP - i) % MESH_FACT_RING_CAP;
        if let Some(ref fact) = MESH_FACTS[idx] {
            f(fact);
        }
    }
}

/// Scan the Quil buffer table and emit diagnostic link facts for Mesh.
///
/// For each buffer with a non-zero linen_object_ref:
/// - If the referenced LinenObject exists, emit a [mesh.object_link.row] proof
///   marker AND record an ObjectLinkedToBuffer fact in the shell-local ring.
/// - If the referenced LinenObject is missing (stale ref), emit a
///   [mesh.object_link.reject.missing_object] marker. No fact recorded.
///
/// Link facts are IDs and kind names only — no object contents, no file paths,
/// no raw pointers, no authority mutation.
pub(crate) unsafe fn mesh_emit_linen_quil_links() {
    serial_println!("[mesh.object_link.start]");
    let mut link_count: usize = 0;
    let mut stale_count: usize = 0;
    for slot in QUIL_BUFFERS.iter() {
        if let Some(buf) = slot {
            if buf.linen_object_ref != 0 {
                let obj = linen_object_by_id(buf.linen_object_ref);
                match obj {
                    Some(o) => {
                        serial_println!(
                            "[mesh.object_link.row] object_id={} object_kind={} buffer_id={} buffer_kind={} surface_id={}",
                            o.object_id,
                            linen_object_kind_name(o.kind),
                            buf.buffer_id,
                            quil_buffer_kind_name(buf.kind),
                            buf.linked_surface_id,
                        );
                        // Record fact in shell-local ring for valid links only.
                        mesh_record_fact(
                            MeshFactKind::ObjectLinkedToBuffer,
                            o.object_id,
                            buf.buffer_id,
                            buf.linked_surface_id,
                        );
                        link_count += 1;
                    }
                    None => {
                        serial_println!(
                            "[mesh.object_link.reject.missing_object] buffer_id={} linen_object_ref={}",
                            buf.buffer_id,
                            buf.linen_object_ref,
                        );
                        stale_count += 1;
                    }
                }
            }
        }
    }
    serial_println!("[mesh.object_link.done] links={} stale={}", link_count, stale_count);
}

/// Derive a deterministic row color from a Mesh fact.
/// For ObjectLinkedToBuffer, derives color from the linked Linen object's kind.
/// Falls back to Mesh amber diagnostic color if object is not found.
pub(crate) unsafe fn mesh_fact_row_color(fact: &MeshFact) -> u32 {
    match fact.kind {
        MeshFactKind::ObjectLinkedToBuffer => {
            if let Some(obj) = linen_object_by_id(fact.subject_id) {
                linen_kind_color(obj.kind)
            } else {
                0x00383010 // Mesh amber fallback
            }
        }
    }
}

/// Returns true if the Mesh placeholder surface is currently visible
/// in the active scene (frame exists, not minimized, surface alive).
pub(crate) unsafe fn mesh_is_visible_in_active_scene() -> bool {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == MESH_FRAME_ID
                && frame.scene_id == ACTIVE_SCENE_IDX
                && (frame.flags & FRAME_HIDDEN_FLAGS) == 0
            {
                if let Some(sid) = active_surface_for_frame(MESH_FRAME_ID) {
                    if surface_is_alive(sid) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Render the Mesh fact ring as row fill rects inside the Mesh placeholder surface.
/// Uses existing multi-rect pattern (header + fact rows). Read-only over ring.
pub(crate) unsafe fn mesh_render_fact_list() {
    let w = SURFACE_202_W;
    let h = SURFACE_202_H;
    if w == 0 || h == 0 { return; }

    // Clamp selected row to valid range after ring changes.
    let visible = mesh_visible_fact_count();
    if visible == 0 {
        MESH_SELECTED_ROW = 0;
    } else if MESH_SELECTED_ROW >= visible {
        let old = MESH_SELECTED_ROW;
        MESH_SELECTED_ROW = visible.wrapping_sub(1);
        serial_println!("[mesh.selection.repair] old={} new={} count={}", old, MESH_SELECTED_ROW, visible);
    }
    serial_println!("[mesh.selection.current] row={} visible={}", MESH_SELECTED_ROW, visible);

    serial_println!("[mesh.fact_list.render] w={} h={} count={}", w, h, mesh_fact_count());

    // Draw header bar at top of surface (rect_index=0).
    // arg2 format: (rect_index<<56)|(color_rgb<<32)|(sh<<16)|sw
    pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_MESH,
        (0u64 << 32) | 0u64,  // position (0,0)
        ((MESH_PLACEHOLDER_COLOR as u64) << 32)
            | ((MESH_LIST_HEADER_H as u64) << 16)
            | w as u64);

    // Emit row markers and visual fill rects, newest-first.
    let mut rows_emitted: u8 = 0;
    let mut rects_sent: u8 = 0;
    mesh_for_each_fact(|fact| {
        if rows_emitted >= MESH_LIST_ROW_RECTS {
            serial_println!("[mesh.fact_list.skip] fact_id={} reason=max_rows", fact.fact_id);
            return;
        }
        serial_println!("[mesh.fact_list.row] fact_id={} kind={:?} subject_id={} object_id={} ref_id={}",
            fact.fact_id, fact.kind, fact.subject_id, fact.object_id, fact.ref_id);

        // Send visual row rect if within fill-rect slot budget (slots 1-7; slot 0 = header).
        if rows_emitted < MESH_LIST_ROW_RECTS {
            let rect_index = (rows_emitted as u64 + 1) & 0xF;
            let row_y = MESH_LIST_HEADER_H
                + rows_emitted as u32 * (MESH_LIST_ROW_H + MESH_LIST_ROW_GAP);
            let base_color = mesh_fact_row_color(fact);
            let row_color = if rows_emitted == MESH_SELECTED_ROW {
                let highlighted = mesh_selected_row_highlight(base_color);
                serial_println!("[mesh.selection_visual.row] fact_id={} index={} base={:#010x} highlight={:#010x}",
                    fact.fact_id, rows_emitted, base_color, highlighted);
                highlighted
            } else {
                base_color
            };
            pdx_call(SLOT_DISPLAY, 0xEF, SURFACE_ID_MESH,
                (row_y as u64) << 32 | 0u64,
                (rect_index << 56)
                    | ((row_color as u64) << 32)
                    | ((MESH_LIST_ROW_H as u64) << 16)
                    | w as u64);
            serial_println!("[mesh.row_visual.rect] index={} fact_id={} kind={:?} color={:#010x}",
                rect_index, fact.fact_id, fact.kind, row_color);
            rects_sent += 1;
        } else {
            serial_println!("[mesh.row_visual.skip] fact_id={} reason=rect_budget", fact.fact_id);
        }
        rows_emitted += 1;
    });
    serial_println!("[mesh.fact_list.done] count={} rows={} rects={}", mesh_fact_count(), rows_emitted, rects_sent);
}

/// MESH_READONLY_PD_GRAPH_V1: render a read-only PD/app surface list as text
/// on the shell-owned Mesh surface (sid 202). Data comes from the existing
/// shell frame/registry model (frame_for_surface + FRAME_FLAG_MINIMIZED +
/// FOCUSED_SURFACE_ID) — no new IPC, no kernel queries, no writes back.
/// 6 lines x 20 chars = 120 bytes, fits sexdisplay's 128-byte text_buf;
/// uppercase only (5x7 glyph coverage ends at 0x5A).
pub(crate) unsafe fn mesh_render_pd_graph() {
    const ROW_W: usize = 20;
    const ROWS: usize = 6;
    let mut buf = [b' '; ROW_W * ROWS];

    // Row state from the live frame model: V=visible frame, M=minimized,
    // -=no frame in any scene. Focus column: F when sid holds keyboard focus.
    let state_char = |sid: u64| -> u8 {
        match frame_for_surface(sid) {
            Some(fid) => {
                for f in FRAMES.iter() {
                    if let Some(frame) = f {
                        if frame.frame_id == fid {
                            return if (frame.flags & FRAME_FLAG_MINIMIZED) != 0 {
                                b'M'
                            } else {
                                b'V'
                            };
                        }
                    }
                }
                b'-'
            }
            None => b'-',
        }
    };

    buf[0..11].copy_from_slice(b"PD GRAPH RO");
    let rows: [(&[u8], u64); 5] = [
        (b"SPINDLE", SURFACE_ID_SPINDLE),
        (b"QUIL", SURFACE_ID_QUIL),
        (b"LINEN", SURFACE_ID_LINEN),
        (b"MESH", SURFACE_ID_MESH),
        (b"BELL", SURFACE_ID_BELL_PLACEHOLDER),
    ];
    for (i, (name, sid)) in rows.iter().enumerate() {
        let base = (i + 1) * ROW_W;
        let n = name.len().min(8);
        buf[base..base + n].copy_from_slice(&name[..n]);
        // 3-digit sid at col 8.
        buf[base + 8] = b'0' + ((sid / 100) % 10) as u8;
        buf[base + 9] = b'0' + ((sid / 10) % 10) as u8;
        buf[base + 10] = b'0' + (sid % 10) as u8;
        buf[base + 12] = state_char(*sid);
        buf[base + 14] = if FOCUSED_SURFACE_ID == *sid { b'F' } else { b'-' };
    }

    pdx_call(SLOT_DISPLAY, sex_pdx::OP_TEXT_CLEAR, SURFACE_ID_MESH, 0, 0);
    let (drawn, ok) = shell_draw_text(SURFACE_ID_MESH, &buf, 0x00E8FFFF);
    serial_println!("[mesh.pd_graph.render.ok] rows={} bytes={} ok={}",
        ROWS, drawn, ok as u8);
}

/// Count facts visible in the Mesh list (capped at MESH_LIST_ROW_RECTS).
pub(crate) unsafe fn mesh_visible_fact_count() -> u8 {
    let count = mesh_fact_count();
    if count == 0 { return 0; }
    core::cmp::min(count as u8, MESH_LIST_ROW_RECTS)
}

/// Brighten a 0x00RRGGBB color for selected row highlighting.
/// Adds 0x40 (~25%) to each RGB component with per-channel clamping.
pub(crate) fn mesh_selected_row_highlight(color: u32) -> u32 {
    let r = core::cmp::min(((color >> 16) & 0xFF).wrapping_add(0x40), 0xFF);
    let g = core::cmp::min(((color >> 8) & 0xFF).wrapping_add(0x40), 0xFF);
    let b = core::cmp::min((color & 0xFF).wrapping_add(0x40), 0xFF);
    (r << 16) | (g << 8) | b
}

/// Advance Mesh selection to the next visible fact row. Wraps around.
pub(crate) unsafe fn mesh_select_next_row() {
    let count = mesh_visible_fact_count();
    if count <= 1 {
        serial_println!("[mesh.selection.reject] reason=single_or_empty count={}", count);
        return;
    }
    let current = MESH_SELECTED_ROW;
    let next = if current + 1 >= count { 0 } else { current + 1 };
    MESH_SELECTED_ROW = next;
    serial_println!("[mesh.selection.next] prev={} next={}", current, next);
    mesh_render_fact_list();
}

/// Move Mesh selection to the previous visible fact row. Wraps around.
pub(crate) unsafe fn mesh_select_prev_row() {
    let count = mesh_visible_fact_count();
    if count <= 1 {
        serial_println!("[mesh.selection.reject] reason=single_or_empty count={}", count);
        return;
    }
    let current = MESH_SELECTED_ROW;
    let prev = if current == 0 { count - 1 } else { current - 1 };
    MESH_SELECTED_ROW = prev;
    serial_println!("[mesh.selection.prev] prev={} next={}", current, prev);
    mesh_render_fact_list();
}

/// Return a copy of the Mesh fact at the currently selected visible row.
/// Iterates the ring newest-first (same order as mesh_for_each_fact)
/// to map MESH_SELECTED_ROW to the corresponding fact. Returns None if
/// the ring is empty or the selected index has no fact.
pub(crate) unsafe fn mesh_selected_fact_snapshot() -> Option<MeshFact> {
    let total = MESH_FACT_WRITE_INDEX;
    let count = mesh_fact_count();
    if count == 0 { return None; }
    let start = (total as usize).wrapping_sub(1) % MESH_FACT_RING_CAP;
    for i in 0..count {
        let idx = (start + MESH_FACT_RING_CAP - i) % MESH_FACT_RING_CAP;
        if let Some(fact) = MESH_FACTS[idx] {
            if (i as u8) == MESH_SELECTED_ROW {
                return Some(fact);
            }
        }
    }
    None
}

/// Emit proof markers for the currently selected Mesh fact.
/// Returns true if a valid fact was found and proof markers emitted.
/// Returns false if rejected (not focused, no fact).
/// No action, no ack, no delete, no Mesh PD. Proof-marker-only stub.
pub(crate) unsafe fn mesh_emit_selected_fact_detail_proof() -> bool {
    if FOCUSED_SURFACE_ID != SURFACE_ID_MESH {
        serial_println!("[mesh.detail.reject] reason=not_focused");
        return false;
    }
    let fact = match mesh_selected_fact_snapshot() {
        Some(f) => f,
        None => {
            serial_println!("[mesh.detail.reject] reason=no_fact");
            return false;
        }
    };
    serial_println!("[mesh.detail.open] fact_id={} kind={:?}", fact.fact_id, fact.kind);
    match fact.kind {
        MeshFactKind::ObjectLinkedToBuffer => {
            serial_println!("[mesh.detail.fact] fact_id={} kind=ObjectLinkedToBuffer subject_id={} object_id={} ref_id={}",
                fact.fact_id, fact.subject_id, fact.object_id, fact.ref_id);
            serial_println!("[mesh.detail.object_link] subject_id={} object_id={} ref_id={}",
                fact.subject_id, fact.object_id, fact.ref_id);
        }
    }
    serial_println!("[mesh.detail.done] fact_id={}", fact.fact_id);
    true
}

/// N11: Focus Linen surface and select the object referenced by a Mesh fact.
/// Only the subject_id (Linen object_id) from ObjectLinkedToBuffer facts is used.
/// No buffer creation, no linking, no Collar gate.
pub(crate) unsafe fn mesh_focus_linen_at_selected_fact(fact: &MeshFact) {
    serial_println!("[mesh.action.focus_linen] subject_id={}", fact.subject_id);
    open_linen_in_active_scene();
    SELECTED_LINEN_OBJECT_ID = fact.subject_id;
    // Redundant paint removed: open_linen_in_active_scene() already calls
    // linen_paint_surface_fast() which renders the Linen surface.
    serial_println!("[linen.open.nonblocking] path=mesh_detail ok=1 reason=no_redundant_paint");
}

// ── J7: Bell Object Link Event Stub ──────────────────────────────────────────
// Shell-local Bell placeholder event for Linen→Quil buffer links.
// No real queue, no notification UI, no new PDX ops, no renderer changes.
// See docs/handoff/J7_BELL_OBJECT_LINK_EVENT_V1.md

/// Kinds of Bell events that can be emitted as shell-local stubs.
/// Real Bell will have a richer category/priority system (see G1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum BellEventKind {
    ObjectLinkedToBuffer = 0,
    ObjectOpenRequested = 1,
    OperationNeedsGrant = 2,
    DiagnosticOnly = 3,
}

/// A single Bell event record stored in the shell-local ring buffer.
/// V1 supports only ObjectLinkedToBuffer. Fixed-size scalars only.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub(crate) struct BellEvent {
    /// Monotonic event ID (incremented per stored event).
    pub(crate) event_id: u64,
    /// Event kind (V1: only ObjectLinkedToBuffer is actually emitted).
    pub(crate) kind: BellEventKind,
    /// The Linen object_id involved (0 if not applicable).
    pub(crate) object_id: u64,
    /// The Quil buffer_id involved (0 if not applicable).
    pub(crate) buffer_id: u64,
    /// Monotonic counter at time of event (for ordering).
    pub(crate) sequence: u64,
}

/// Shell-local Bell event ring buffer (size = power of 2 for efficient modulo).
/// Overwrites oldest entry when full. Mirrors TOMBSTONE_RING pattern.
pub(crate) const BELL_RING_CAP: usize = 16;
/// Ring buffer of Bell events. Index = write_index % BELL_RING_CAP.
pub(crate) static mut BELL_EVENTS: [Option<BellEvent>; BELL_RING_CAP] = [None; BELL_RING_CAP];
/// Next write index into the ring (monotonic, wraps via modulo).
pub(crate) static mut BELL_RING_WRITE_INDEX: u64 = 0;
/// Global event sequence counter (incremented per written event).
pub(crate) static mut BELL_EVENT_SEQUENCE: u64 = 0;

/// Write an ObjectLinkedToBuffer event into the shell-local Bell ring.
/// Overwrites oldest entry when ring is full. Emits proof markers.
pub(crate) unsafe fn bell_record_event(object_id: u64, buffer_id: u64) {
    let idx = (BELL_RING_WRITE_INDEX as usize) % BELL_RING_CAP;
    let seq = BELL_EVENT_SEQUENCE;
    BELL_EVENT_SEQUENCE += 1;
    let prev = BELL_EVENTS[idx].replace(BellEvent {
        event_id: seq,
        kind: BellEventKind::ObjectLinkedToBuffer,
        object_id,
        buffer_id,
        sequence: BELL_RING_WRITE_INDEX,
    });
    BELL_RING_WRITE_INDEX += 1;
    if prev.is_some() {
        serial_println!("[bell.ring.overwrite] idx={} prev_event_id={}",
            idx, prev.unwrap().event_id);
    }
    serial_println!("[bell.ring.write] idx={} event_id={} object_id={} buffer_id={}",
        idx, seq, object_id, buffer_id);
}

/// Return the number of Bell events currently in the ring.
pub(crate) unsafe fn bell_ring_count() -> usize {
    let total = BELL_RING_WRITE_INDEX;
    if total == 0 { return 0; }
    core::cmp::min(total as usize, BELL_RING_CAP)
}

/// Iterate Bell events from newest to oldest, calling `f` for each.
/// Read-only. Does not mutate the ring. Bounded by BELL_RING_CAP.
pub(crate) unsafe fn bell_for_each_event<F>(mut f: F) where F: FnMut(&BellEvent) {
    let total = BELL_RING_WRITE_INDEX;
    let count = bell_ring_count();
    if count == 0 { return; }
    // Newest-first: iterate backwards from (total-1) % cap.
    let start = (total as usize).wrapping_sub(1) % BELL_RING_CAP;
    for i in 0..count {
        let idx = (start + BELL_RING_CAP - i) % BELL_RING_CAP;
        if let Some(ref ev) = BELL_EVENTS[idx] {
            f(ev);
        }
    }
}

/// Emit a shell-local Bell event for a Linen→Quil object link.
///
/// Validates object_id and buffer_id via existing local helpers, then writes
/// to the shell-local Bell ring and emits proof markers.
pub(crate) unsafe fn bell_emit_object_link_event(object_id: u64, buffer_id: u64) {
    serial_println!("[bell.event.stub] kind=ObjectLinkedToBuffer object_id={} buffer_id={}", object_id, buffer_id);

    // Validate object exists.
    let obj = linen_object_by_id(object_id);
    let obj_valid = obj.is_some();

    // Validate buffer exists and references the expected object.
    let buf = quil_buffer_by_id(buffer_id);
    let buf_valid = buf.is_some();

    if !obj_valid || !buf_valid {
        serial_println!("[bell.event.reject.missing] object_valid={} buffer_valid={}", obj_valid, buf_valid);
        serial_println!("[bell.event.done] reason=rejected");
        return;
    }

    let obj = obj.unwrap();
    let buf = buf.unwrap();

    // Verify the buffer actually references this object (cross-check).
    if buf.linen_object_ref != object_id {
        serial_println!("[bell.event.reject.missing] reason=buffer_ref_mismatch expected={} actual={}", object_id, buf.linen_object_ref);
        serial_println!("[bell.event.done] reason=rejected");
        return;
    }

    serial_println!(
        "[bell.event.object_link] object_id={} object_kind={} buffer_id={} buffer_kind={}",
        object_id,
        linen_object_kind_name(obj.kind),
        buffer_id,
        quil_buffer_kind_name(buf.kind),
    );

    // Write to shell-local ring buffer.
    bell_record_event(object_id, buffer_id);
    serial_println!("[bell.ring.done] count={} event_id={}",
        bell_ring_count(), BELL_EVENT_SEQUENCE - 1);

    // Refresh Bell surface if it is currently visible in the active scene.
    if bell_is_visible_in_active_scene() {
        serial_println!("[bell.render.refresh] reason=visible_after_link object_id={} buffer_id={}", object_id, buffer_id);
        bell_render_event_list();
    }

    serial_println!("[bell.event.done] reason=emitted");
}

// ── Collar Consent Card State Machine Wiring ──────────────────────────────────

/// Shell-owned Collar consent card queue and keyboard/timeout state machine.
pub(crate) static mut COLLAR_CONSENT_CARD: collar_card::ConsentCardState =
    collar_card::ConsentCardState::new();

pub(crate) unsafe fn collar_consent_is_active() -> bool {
    (*core::ptr::addr_of!(COLLAR_CONSENT_CARD)).is_active()
}

pub(crate) unsafe fn collar_consent_enqueue(card: collar_card::PendingConsentCard) -> bool {
    let ok = (*core::ptr::addr_of_mut!(COLLAR_CONSENT_CARD)).enqueue(card);
    if ok {
        serial_println!(
            "[collar.consent.enqueue] id={} actor={} right={} target={} pending={}",
            card.request_id,
            card.actor.as_str(),
            card.right_label.as_str(),
            card.target.as_str(),
            (*core::ptr::addr_of!(COLLAR_CONSENT_CARD)).pending_count()
        );
    }
    ok
}

pub(crate) unsafe fn collar_consent_key(
    scancode: u8,
    pressed: bool,
    now_ms: u64,
) -> Option<collar_card::ConsentCardOutcome> {
    let outcome = (*core::ptr::addr_of_mut!(COLLAR_CONSENT_CARD))
        .handle_scancode(scancode, pressed, now_ms)?;
    match outcome {
        collar_card::ConsentCardOutcome::ApprovedOnce { request_id, ttl_secs, pdx } => {
            serial_println!(
                "[collar.consent.decide] op=0x{:x} id={} decision=approve_once ttl={}",
                pdx.opcode, request_id, ttl_secs
            );
        }
        collar_card::ConsentCardOutcome::ApprovedAndRemembered {
            request_id,
            ttl_secs,
            pdx,
            reload_opcode,
        } => {
            serial_println!(
                "[collar.consent.decide] op=0x{:x} id={} decision=approve_remember ttl={} reload_op=0x{:x}",
                pdx.opcode, request_id, ttl_secs, reload_opcode
            );
        }
        collar_card::ConsentCardOutcome::Denied { request_id, reason, pdx } => {
            serial_println!(
                "[collar.consent.decide] op=0x{:x} id={} decision=deny reason={:?}",
                pdx.opcode, request_id, reason
            );
        }
    }
    Some(outcome)
}

pub(crate) unsafe fn collar_consent_tick(now_ms: u64) -> usize {
    let mut timed_out = [None; collar_card::MAX_PENDING_CARDS];
    let n = (*core::ptr::addr_of_mut!(COLLAR_CONSENT_CARD)).tick(now_ms, &mut timed_out);
    for outcome in timed_out[..n].iter().flatten() {
        if let collar_card::ConsentCardOutcome::Denied { request_id, pdx, .. } = outcome {
            serial_println!(
                "[collar.consent.timeout] op=0x{:x} id={} decision=deny reason=timeout",
                pdx.opcode, request_id
            );
        }
    }
    n
}

