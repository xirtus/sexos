# x17 GA104 v120 CE2 group-0 route receipt

The **corrected** signed v120 image (`7cda1b9ada992e2816cc26cef67bf94dbb9e841380d1d9ac93d759bc8f813610`) was accepted in slot B. After a Dell SupportAssist diagnostic detour reported no error, Tether confirmed the normal desktop at `[files.update.healthy] slot=B trial=None version=120 default_entry=1 ok=1` and RTX D3cold. A one-time NVIDIA boot then ran the opt-in CE2 group-0-only probe. The first v120 bundle (`e7819e...`) was retired before x17 deployment because its cleanup unarmed all top groups; only the corrected bundle was installed.

The [filtered hardware receipts](data/x17_v120_ce2_group0/) have a [SHA-256 manifest](data/x17_v120_ce2_group0/SHA256SUMS). The local full NVIDIA Tether session is `/Users/xmacbookm5/Projects/Sex/sexwork/tether/logs/session-20261202-033114.log`; it was not committed because it includes unrelated desktop activity.

After a later restart, Dell Assist appeared again; the user exited it and manually selected the NVIDIA entry, producing a second full GPU boot in `session-20261202-033222.log`. Its filtered `repeat.txt` shows the same routed CE2 bit, verified 64-byte copy, group-0 quiesce log, and zero sampled RTX VT-d faults. A subsequent remote restart reached the normal v120 profile: `[files.update.healthy] slot=B trial=None version=120 unchanged=1`, and RTX power reached D3cold with PCI configuration gone (`update.txt`, `power.txt`).

## Result

- Same-boot R535 routes: GSP stall vector 155, CE2 nonstall vector 7. The known raw off-group baseline was stable over 250 ms: leaves 4–7 `0x08000000,0x000001ee,0x00000004,0`, Falcon enabled message cause `0x40`, VFN top `0`, PCI pending `0`.
- The probe allowed CE2 leaf 0 bit 7 and wrote only VFN top subtree enable `0x1`. Immediate readback remained top `0` with off-group state stable. PCI MSI stayed masked.
- After CE2 submission, VFN top became `0x1`, leaf 0 was `0x80`, and routed pending was true. The same values persisted after the verified fence; PCI pending remained `0`. The result gate confirmed off-group raw/Falcon state unchanged.
- CE2 completed one 64-byte sysmem → VRAM → sysmem pass. `GP_GET=GP_PUT=1`, copy fence `1`, terminal system fence `2`, data and guards verified, CHRAM idle, STOP and object FREE acknowledged, PCI transactions pending clear. The pool and VAS remained retained.
- The GA104 flush page held its BAR0 value through GSP init. All sampled RTX VT-d phases and copy preflight reported zero faults, page-zero reads, and overflows. GSP-RM reported `other_events=0`.

This establishes **CE2 raw and routed VFN pending on the physical x17 while PCI MSI is masked**. The log records group-0 cleanup with no leaf reset, but this image did not take a post-cleanup MMIO readback. It does not establish CPU MSI delivery, IRQ-driven completion, ownership/acknowledgment of unknown leaf 5/6 sources, or same-boot driver replacement. The next experiment should verify post-cleanup top/allow state read-only if possible, then qualify exclusive PF ownership and a delivered MSI tied to a fresh CE2 fence.
