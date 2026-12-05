# 2026-12-05 Remove the BOOT Linen service (stage 1 of 3)

Thread "Remove the old boot apps". Follows #1075 (quiet boot: Linen, Quil and
the browser reader stayed dormant on real hardware) and #1119 (Shell split).
Stages: Linen (this change), then BOOT Quil, then the browser reader (dom 15).
Each stage is proven on the x17 before the next.

## What went

- `servers/linen` (the old text file list, domain 7, Shell surface 200) and
  its build entries (workspace member, Cargo.lock, sexos_build_spec.toml,
  limine.cfg module, sexbuild/entrypoint marker checks).
- Kernel: module slot 7 is an empty name; it is skipped but its PD id is
  burned (`pd::create::retire_boot_pd_id`), so later BOOT domain ids AND PD ids
  (Quil 9, Spindle 12, browser 15 in the app catalog) do not move. No Linen service id, observer grants or successor route.
- sex-pdx: `Svc::Linen` and its 4 routes; `SLOT_LINEN` (slot 13 stays unused);
  Linen native label/indicator in desktop_style.
- Whorl: `linen-*` and `object-*` commands, Linen bridge/workflow proofs.
- Shell: surface 200 frame, list panel (linen_panel.rs), async client
  (linen_async.rs), document_policy.rs, J/K list keys, workspace refresh
  queue. Files actions (palette, launcher, menus, Super panel, OPEN_LINEN from
  document apps) open Loom. Shell still admits WORKSPACE_CHANGED only from a
  catalog member's stamped task and absorbs it (`[shell.workspace.changed]`).
- Seed workspace objects (shell/objects.rs) are only seeded on the VM reference
  desktop now (x17 v353 still logged `[linen.object.seed]`); the code goes with
  the BOOT Quil panel in stage 2.
- Quil program: `quil @/file` keeps the `@` when opening, so Files resolves
  the granted file instead of a same-named file in /data/quil (x17 v353 opened
  an empty tab and saved to /data/quil/; the strip dated from 2026-11-14).
- Files mounts the disk workspace at start (`vfs::mount_workspace`, record
  `[sexfiles.workspace.mount]`): Linen's boot listing used to load/bootstrap
  the V4 manifest, and the input-payload proof seeds from that formatted disk.
- Display: chrome/title/indicator entries for 200.

## Gates

- Desktop ready is no longer `[linen.disk.publish.done]`; QEMU gates wait for
  Spindle/Shell markers (boot_time_gate uses `[spindle.ready]`).
- Deleted Linen-only gates/tests (linen_* host gates, desktop_content host
  gate, document_policy, workspace_refresh). linen_text_delivery_gate now
  covers palette/desktop-state delivery only.
- Shell lifecycle capacity: 16 BOOT surfaces (was 17).
- QEMU gates that drove the Linen list now use other routes: desktop_close
  proves surviving input via the palette (Linen refresh/minimize checks gone);
  disk_persistence waits for `[sexfiles.workspace.mount]` and does a second
  Quil menu Load instead of a Linen open; connected_desktop reopens the saved
  document through Quil's menu Load (no linen-selected frame).
- ABI pins: desktop_style.rs and sex-pdx lib.rs re-pinned. Self-wait pins
  added for sex-pdx lib.rs and kernel init.rs.

## Owed

x17 proof: boot reaches Spindle with no Linen domain, Files opens Loom, no
`[linen.` records. Then stage 2 (Quil).

## Quil menu Load erases the menu

The connected-desktop gate now reopens the saved document through Quil's menu
Load. Load already closed the menu but left its picture on screen under the
loaded text; Quil now erases the panel the way Esc does.
