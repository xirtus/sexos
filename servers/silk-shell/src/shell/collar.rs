// SPDX-License-Identifier: GPL-3.0-only
//! Collar grants, checks and audit.
use crate::*;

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

const COLLAR_AUDIT_CAP: usize = 64;

static mut COLLAR_GRANT_GENERATION: u64 = 1; // 0 reserved

static mut COLLAR_AUDIT_EVENTS: [Option<CollarAuditEvent>; COLLAR_AUDIT_CAP] = [None; COLLAR_AUDIT_CAP];
static mut COLLAR_AUDIT_WRITE_INDEX: u64 = 0;

/// Record an audit event in the Collar audit ring.
unsafe fn record_collar_audit(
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

unsafe fn collar_grant_count() -> u8 {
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
