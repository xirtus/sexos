# Wave 25 Lane 2 — USB4 / Thunderbolt 4 Tunneling & DisplayPort MST Dock

- **Date**: 2026-12-02
- **Branch**: `next-wave/w25-l2-thunderbolt-usb4-dp`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope**: `crates/sex-thunderbolt/`

## Summary

Added `#![no_std]` + `alloc` USB4 / Thunderbolt 4 software Connection Manager and DisplayPort 1.4/2.1 MST dock topology & link-bandwidth planner modules to `crates/sex-thunderbolt` and exported them from `crates/sex-thunderbolt/src/lib.rs`:

1. **USB4 / Thunderbolt 4 Connection Manager (`crates/sex-thunderbolt/src/usb4_tunnel.rs`)**:
   - `RouterRouteString`: 64-bit USB4 route-string encoding/validation (up to 6 hops, ports `1..=63`), parent/child traversal, and subtree descendant checks.
   - `Usb4ConnectionManager`, `TunnelKind::{Pcie, Usb3, DisplayPort, HostToHost}`, `SecurityLevel::{UserApproval, SecureConnect, DpOnly}`, `LinkBandwidth::{Gbps40, Gbps80}`:
     - **Collar DMA / Thunderclap protection**: blocks PCIe tunnel creation until explicit Collar user approval while unlocked; `ScreenLocked` blocks both DMA approval and new PCIe tunnels; `SecureConnect` additionally requires constant-time 32-byte key verification; `DpOnly` blocks PCIe and Host-to-Host tunnels outright.
     - **HopID & bandwidth accounting**: dynamically allocates and recycles ingress/egress HopIDs (`8..=2047`) and tracks 40 Gbps / 80 Gbps link budgets in Mbps across concurrent PCIe, USB3, DisplayPort, and Host-to-Host tunnels.
     - **Hot-unplug teardown**: detaches the unplugged router and all downstream descendants deepest-first, tears down all affected tunnels, frees HopIDs, reclaims bandwidth, and revokes DMA approval so re-attached devices never inherit prior trust.
2. **DisplayPort 1.4 / 2.1 MST Dock Topology & Link-Bandwidth Planner (`crates/sex-thunderbolt/src/dp_mst_dock.rs`)**:
   - `DpLinkRate::{Rbr, Hbr, Hbr2, Hbr3, Uhbr10, Uhbr13_5, Uhbr20}` (DP 1.4 8b/10b and DP 2.1 128b/132b effective per-lane bandwidths) and `DscCompression::{None, Ratio2x, Ratio3x, TargetBppX16}`.
   - `MstTopology` & `VcPayloadTable`: allocates 64-slot MTP Virtual Channel payload tables (slot 0 = MTP header, slots `1..=63` = VC payloads) across daisy-chained `MstRelativeAddress` sinks, rejects oversubscription atomically without mutating active allocations, compacts slots on monitor detach, and preserves `MonitorIdentity -> (MonitorId, MonitorLayout)` mappings across dock disconnect/reconnect even when MST ports are swapped.

## Verification

- `cargo check --locked -p sex-thunderbolt`: **0 warnings**
- `cargo test --locked -p sex-thunderbolt`: **22 passed, 0 failed**
  - `src/lib.rs` unit tests: **10 passed, 0 failed** (5 in `usb4_tunnel`, 5 in `dp_mst_dock`)
  - `tests/icm.rs`: **12 passed, 0 failed**
